//! Merge PPTX presentations by appending slides from later presentations.
//!
//! The first presentation is the base package: its masters, layouts, theme,
//! existing slides and media are kept byte for byte. Later presentations
//! contribute slides in presentation order; an appended slide reuses a base
//! layout with the same name when one exists, otherwise its source layout is
//! copied together with a deduplicated slide master and theme. Slide images,
//! speaker notes and charts are copied under fresh part names with
//! relationships re-bound; a chart brings its embedded workbook package and
//! optional chart style/color parts. Media that would require parts not copied
//! into the base (SmartArt, audio/video, OLE, custom XML) is refused with
//! `office_unsupported` before any output is written.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::ops::{read_package, MergeSummary};
use super::{
    format_from_path, package_path, read, rels_path_for, self_closing_tags, tag_attrs,
    unescape_xml, write_zip_bytes, OfficeError, OfficeResult, CODE_OFFICE_FORMAT,
    CODE_OFFICE_MALFORMED, CODE_OFFICE_SPEC, CODE_OFFICE_UNSUPPORTED,
};

const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const REL_SLIDE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";
const REL_LAYOUT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout";
const REL_MASTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster";
const REL_NOTES_SLIDE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide";
const REL_NOTES_MASTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesMaster";
const REL_THEME: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme";
const REL_IMAGE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const CT_CHART: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
const CT_CHART_STYLE: &str = "application/vnd.ms-office.chartstyle+xml";
const CT_CHART_COLOR_STYLE: &str = "application/vnd.ms-office.chartcolorstyle+xml";
const CT_SLIDE: &str = "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
const CT_NOTES_SLIDE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml";
const CT_NOTES_MASTER: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml";
const CT_SLIDE_LAYOUT: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml";
const CT_SLIDE_MASTER: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml";
const CT_THEME: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
const MAX_SLIDES: usize = 512;
const MAX_IMPORTED_LAYOUTS: usize = 64;

fn malformed(message: impl Into<String>) -> OfficeError {
    OfficeError::new(CODE_OFFICE_MALFORMED, message)
}

fn unsupported(message: impl Into<String>) -> OfficeError {
    OfficeError::new(CODE_OFFICE_UNSUPPORTED, message)
}

fn part<'a>(parts: &'a [(String, Vec<u8>)], name: &str) -> Option<&'a [u8]> {
    parts
        .iter()
        .find(|(entry, _)| entry == name)
        .map(|(_, bytes)| bytes.as_slice())
}

fn text_part<'a>(parts: &'a [(String, Vec<u8>)], name: &str) -> OfficeResult<&'a str> {
    let bytes =
        part(parts, name).ok_or_else(|| malformed(format!("presentation is missing {name}")))?;
    std::str::from_utf8(bytes).map_err(|err| malformed(format!("{name} is not UTF-8: {err}")))
}

fn set_part(parts: &mut Vec<(String, Vec<u8>)>, name: &str, bytes: Vec<u8>) {
    if let Some(entry) = parts.iter_mut().find(|(entry, _)| entry == name) {
        entry.1 = bytes;
    } else {
        parts.push((name.to_string(), bytes));
    }
}

#[derive(Clone)]
struct Rel {
    id: String,
    typ: String,
    target: String,
    external: bool,
}

fn kind(typ: &str) -> &str {
    typ.rsplit('/').next().unwrap_or(typ)
}

fn parse_rels(xml: &str, base: &str, label: &str) -> OfficeResult<Vec<Rel>> {
    if !xml.contains("<Relationships") {
        return Err(malformed(format!(
            "{label}: relationships have no root element"
        )));
    }
    let mut out = Vec::new();
    for tag in self_closing_tags(xml, "<Relationship") {
        let attrs = tag_attrs(tag, "<Relationship");
        let id = attrs
            .get("Id")
            .cloned()
            .ok_or_else(|| malformed(format!("{label}: relationship has no Id")))?;
        let typ = attrs
            .get("Type")
            .cloned()
            .ok_or_else(|| malformed(format!("{label}: relationship {id} has no Type")))?;
        let target = attrs
            .get("Target")
            .map(|value| unescape_xml(value))
            .ok_or_else(|| malformed(format!("{label}: relationship {id} has no Target")))?;
        let external = attrs
            .get("TargetMode")
            .is_some_and(|mode| mode == "External");
        let normalized = if external {
            target
        } else {
            package_path(&target, base)
        };
        out.push(Rel {
            id,
            typ,
            target: normalized,
            external,
        });
    }
    Ok(out)
}

fn rel_of_kind<'a>(rels: &'a [Rel], wanted: &str) -> Option<&'a Rel> {
    rels.iter().find(|rel| rel.typ == wanted)
}

fn add_relationship(xml: &str, id: &str, typ: &str, target: &str) -> OfficeResult<String> {
    let end = xml
        .rfind("</Relationships>")
        .ok_or_else(|| malformed("relationships are missing </Relationships>"))?;
    let entry = format!(r#"<Relationship Id="{id}" Type="{typ}" Target="{target}"/>"#);
    Ok(format!("{}{}{}", &xml[..end], entry, &xml[end..]))
}

fn replace_attribute(tag: &str, name: &str, value: &str) -> String {
    let needle = format!("{name}=");
    let Some(start) = tag.find(&needle) else {
        return tag.to_string();
    };
    let value_start = start + needle.len();
    let Some(quote) = tag[value_start..].chars().next() else {
        return tag.to_string();
    };
    if quote != '"' && quote != '\'' {
        return tag.to_string();
    }
    let Some(end_rel) = tag[value_start + 1..].find(quote) else {
        return tag.to_string();
    };
    let end = value_start + 1 + end_rel;
    format!("{}{}{}", &tag[..value_start + 1], value, &tag[end..])
}

fn max_rel_id(ids: &BTreeSet<String>) -> u64 {
    ids.iter()
        .filter_map(|id| {
            id.strip_prefix("rId")
                .and_then(|rest| rest.parse::<u64>().ok())
        })
        .max()
        .unwrap_or(0)
}

fn next_rel_id(taken: &mut BTreeSet<String>, next: &mut u64) -> String {
    loop {
        let candidate = format!("rId{next}");
        *next += 1;
        if taken.insert(candidate.clone()) {
            return candidate;
        }
    }
}

fn next_part_number(parts: &[(String, Vec<u8>)], prefix: &str, start: &mut u64) -> u64 {
    loop {
        let number = *start;
        *start += 1;
        let name = format!("{prefix}{number}.xml");
        if part(parts, &name).is_none() {
            return number;
        }
    }
}

fn relative_target(from_dir: &str, to_part: &str) -> String {
    let from: Vec<&str> = from_dir.split('/').filter(|p| !p.is_empty()).collect();
    let to: Vec<&str> = to_part.split('/').filter(|p| !p.is_empty()).collect();
    let common = from
        .iter()
        .zip(to.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: Vec<&str> = vec![".."; from.len() - common];
    out.extend_from_slice(&to[common..]);
    out.join("/")
}

fn content_types_defaults(xml: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for tag in self_closing_tags(xml, "<Default") {
        let attrs = tag_attrs(tag, "<Default");
        if let (Some(ext), Some(ct)) = (attrs.get("Extension"), attrs.get("ContentType")) {
            out.insert(ext.to_ascii_lowercase(), ct.clone());
        }
    }
    out
}

fn ensure_content_default(xml: &mut String, ext: &str, content_type: &str) -> OfficeResult<()> {
    let ext_lower = ext.to_ascii_lowercase();
    for tag in self_closing_tags(xml, "<Default") {
        let attrs = tag_attrs(tag, "<Default");
        if attrs
            .get("Extension")
            .is_some_and(|value| value.eq_ignore_ascii_case(&ext_lower))
        {
            return Ok(());
        }
    }
    let entry = format!(r#"<Default Extension="{ext_lower}" ContentType="{content_type}"/>"#);
    if let Some(start) = xml.find("<Override") {
        xml.insert_str(start, &entry);
        Ok(())
    } else if let Some(end) = xml.rfind("</Types>") {
        xml.insert_str(end, &entry);
        Ok(())
    } else {
        Err(malformed("[Content_Types].xml is missing </Types>"))
    }
}

fn ensure_content_override(
    xml: &mut String,
    part_name: &str,
    content_type: &str,
) -> OfficeResult<()> {
    let needle = format!(r#"PartName="/{part_name}""#);
    if xml.contains(&needle) {
        return Ok(());
    }
    let end = xml
        .rfind("</Types>")
        .ok_or_else(|| malformed("[Content_Types].xml is missing </Types>"))?;
    let entry = format!(
        r#"<Override PartName="/{}" ContentType="{}"/>"#,
        part_name.trim_start_matches('/'),
        content_type
    );
    xml.insert_str(end, &entry);
    Ok(())
}

fn media_content_type(ext: &str, source_defaults: &BTreeMap<String, String>) -> Option<String> {
    if let Some(ct) = source_defaults.get(ext) {
        return Some(ct.clone());
    }
    match ext {
        "png" => Some("image/png".to_string()),
        "jpeg" | "jpg" => Some("image/jpeg".to_string()),
        "gif" => Some("image/gif".to_string()),
        "svg" => Some("image/svg+xml".to_string()),
        "webp" => Some("image/webp".to_string()),
        "emf" => Some("image/x-emf".to_string()),
        "wmf" => Some("image/x-wmf".to_string()),
        _ => None,
    }
}

fn embedding_content_type(ext: &str, source_defaults: &BTreeMap<String, String>) -> Option<String> {
    if let Some(ct) = source_defaults.get(ext) {
        return Some(ct.clone());
    }
    match ext {
        "xlsx" => {
            Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string())
        }
        "xlsm" => Some("application/vnd.ms-excel.sheet.macroEnabled.12".to_string()),
        "xls" => Some("application/vnd.ms-excel".to_string()),
        "xlsb" => Some("application/vnd.ms-excel.sheet.binary.macroEnabled.12".to_string()),
        _ => None,
    }
}

fn layout_name(xml: &str) -> Option<String> {
    let tag = self_closing_tags(xml, "<p:cSld").into_iter().next()?;
    let attrs = tag_attrs(tag, "<p:cSld");
    attrs.get("name").map(|name| unescape_xml(name))
}

fn presentation_slide_parts(parts: &[(String, Vec<u8>)], label: &str) -> OfficeResult<Vec<String>> {
    let presentation = text_part(parts, "ppt/presentation.xml")?;
    let rels_path = "ppt/_rels/presentation.xml.rels";
    let rels = parse_rels(
        text_part(parts, rels_path)?,
        "ppt",
        &format!("{label}: presentation"),
    )?;
    let Some(start) = presentation.find("<p:sldIdLst") else {
        return Err(malformed(format!(
            "{label}: presentation has no <p:sldIdLst>"
        )));
    };
    let Some(gt) = presentation[start..].find('>') else {
        return Err(malformed(format!(
            "{label}: presentation has an unterminated <p:sldIdLst>"
        )));
    };
    let open_end = start + gt + 1;
    if presentation.as_bytes().get(open_end - 2) == Some(&b'/') {
        return Ok(Vec::new());
    }
    let Some(close_rel) = presentation[open_end..].find("</p:sldIdLst>") else {
        return Err(malformed(format!(
            "{label}: presentation has an unterminated <p:sldIdLst>"
        )));
    };
    let body = &presentation[open_end..open_end + close_rel];
    let mut out = Vec::new();
    for tag in self_closing_tags(body, "<p:sldId") {
        let attrs = tag_attrs(tag, "<p:sldId");
        let r_id = attrs
            .get("r:id")
            .ok_or_else(|| malformed(format!("{label}: slide id entry has no r:id")))?;
        let rel = rels
            .iter()
            .find(|rel| &rel.id == r_id)
            .ok_or_else(|| malformed(format!("{label}: slide relationship {r_id} is missing")))?;
        if rel.typ != REL_SLIDE || rel.external {
            return Err(malformed(format!(
                "{label}: relationship {r_id} is not a slide relationship"
            )));
        }
        if !rel.target.starts_with("ppt/slides/") || !rel.target.ends_with(".xml") {
            return Err(unsupported(format!(
                "{label}: slide target {:?} is outside ppt/slides/",
                rel.target
            )));
        }
        out.push(rel.target.clone());
    }
    Ok(out)
}

fn insert_slide_tags(presentation: &str, tags: &str) -> OfficeResult<String> {
    let Some(start) = presentation.find("<p:sldIdLst") else {
        return Err(malformed("presentation has no <p:sldIdLst>"));
    };
    let Some(gt) = presentation[start..].find('>') else {
        return Err(malformed("presentation has an unterminated <p:sldIdLst>"));
    };
    let open_end = start + gt + 1;
    if presentation.as_bytes().get(open_end - 2) == Some(&b'/') {
        let replacement = format!("<p:sldIdLst>{tags}</p:sldIdLst>");
        return Ok(format!(
            "{}{}{}",
            &presentation[..start],
            replacement,
            &presentation[open_end..]
        ));
    }
    let Some(close_rel) = presentation[open_end..].find("</p:sldIdLst>") else {
        return Err(malformed("presentation has an unterminated <p:sldIdLst>"));
    };
    let end = open_end + close_rel;
    Ok(format!(
        "{}{}{}",
        &presentation[..end],
        tags,
        &presentation[end..]
    ))
}

fn set_notes_master_id(presentation: &str, rel_id: &str) -> OfficeResult<String> {
    let element =
        format!(r#"<p:notesMasterIdLst><p:notesMasterId r:id="{rel_id}"/></p:notesMasterIdLst>"#);
    if let Some(start) = presentation.find("<p:notesMasterIdLst") {
        let Some(gt) = presentation[start..].find('>') else {
            return Err(malformed(
                "presentation has an unterminated <p:notesMasterIdLst>",
            ));
        };
        let open_end = start + gt + 1;
        if presentation.as_bytes().get(open_end - 2) == Some(&b'/') {
            return Ok(format!(
                "{}{}{}",
                &presentation[..start],
                element,
                &presentation[open_end..]
            ));
        }
        let Some(close_rel) = presentation[open_end..].find("</p:notesMasterIdLst>") else {
            return Err(malformed(
                "presentation has an unterminated <p:notesMasterIdLst>",
            ));
        };
        let end = open_end + close_rel + "</p:notesMasterIdLst>".len();
        return Ok(format!(
            "{}{}{}",
            &presentation[..start],
            element,
            &presentation[end..]
        ));
    }
    let Some(slides) = presentation.find("<p:sldIdLst") else {
        return Err(malformed("presentation has no <p:sldIdLst>"));
    };
    Ok(format!(
        "{}{}{}",
        &presentation[..slides],
        element,
        &presentation[slides..]
    ))
}

fn set_slide_layout_list(master: &str, rel_id: &str, layout_id: u64) -> OfficeResult<String> {
    let element = format!(
        r#"<p:sldLayoutIdLst><p:sldLayoutId id="{layout_id}" r:id="{rel_id}"/></p:sldLayoutIdLst>"#
    );
    if let Some(start) = master.find("<p:sldLayoutIdLst") {
        let Some(gt) = master[start..].find('>') else {
            return Err(malformed(
                "slide master has an unterminated <p:sldLayoutIdLst>",
            ));
        };
        let open_end = start + gt + 1;
        if master.as_bytes().get(open_end - 2) == Some(&b'/') {
            return Ok(format!(
                "{}{}{}",
                &master[..start],
                element,
                &master[open_end..]
            ));
        }
        let Some(close_rel) = master[open_end..].find("</p:sldLayoutIdLst>") else {
            return Err(malformed(
                "slide master has an unterminated <p:sldLayoutIdLst>",
            ));
        };
        let end = open_end + close_rel + "</p:sldLayoutIdLst>".len();
        return Ok(format!("{}{}{}", &master[..start], element, &master[end..]));
    }
    let Some(anchor) = master
        .find("<p:clrMap")
        .or_else(|| master.find("</p:sldMaster>"))
    else {
        return Err(malformed("slide master has no insertion point"));
    };
    Ok(format!(
        "{}{}{}",
        &master[..anchor],
        element,
        &master[anchor..]
    ))
}

fn append_slide_master_id(
    presentation: &str,
    master_id: u64,
    rel_id: &str,
) -> OfficeResult<String> {
    let element = format!(r#"<p:sldMasterId id="{master_id}" r:id="{rel_id}"/>"#);
    if let Some(start) = presentation.find("<p:sldMasterIdLst") {
        let Some(gt) = presentation[start..].find('>') else {
            return Err(malformed(
                "presentation has an unterminated <p:sldMasterIdLst>",
            ));
        };
        let open_end = start + gt + 1;
        if presentation.as_bytes().get(open_end - 2) == Some(&b'/') {
            let replacement = format!("<p:sldMasterIdLst>{element}</p:sldMasterIdLst>");
            return Ok(format!(
                "{}{}{}",
                &presentation[..start],
                replacement,
                &presentation[open_end..]
            ));
        }
        let Some(close_rel) = presentation[open_end..].find("</p:sldMasterIdLst>") else {
            return Err(malformed(
                "presentation has an unterminated <p:sldMasterIdLst>",
            ));
        };
        let end = open_end + close_rel;
        return Ok(format!(
            "{}{}{}",
            &presentation[..end],
            element,
            &presentation[end..]
        ));
    }
    let anchor = presentation
        .find("<p:notesMasterIdLst")
        .or_else(|| presentation.find("<p:sldIdLst"))
        .ok_or_else(|| malformed("presentation has no <p:sldIdLst>"))?;
    let list = format!("<p:sldMasterIdLst>{element}</p:sldMasterIdLst>");
    Ok(format!(
        "{}{}{}",
        &presentation[..anchor],
        list,
        &presentation[anchor..]
    ))
}

struct MergeState {
    parts: Vec<(String, Vec<u8>)>,
    content_types: String,
    presentation: String,
    presentation_rels: String,
    pres_rel_ids: BTreeSet<String>,
    next_pres_rel: u64,
    next_slide_id: u64,
    next_slide_part: u64,
    next_notes_part: u64,
    next_media: u64,
    next_embedding: u64,
    next_layout_part: u64,
    next_master_part: u64,
    next_theme_part: u64,
    next_master_id: u64,
    next_layout_id: u64,
    imported_layouts: BTreeMap<String, String>,
    slide_tags: String,
    notes_master: Option<String>,
    base_theme: Option<String>,
    base_layouts: BTreeMap<String, String>,
    added_slides: usize,
}

impl MergeState {
    fn add_media(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_target: &str,
        source_defaults: &BTreeMap<String, String>,
        label: &str,
    ) -> OfficeResult<String> {
        let bytes = part(source, source_target)
            .ok_or_else(|| {
                malformed(format!(
                    "{label}: image target {source_target:?} is missing from the package"
                ))
            })?
            .to_vec();
        let ext = source_target
            .rsplit('.')
            .next()
            .map(str::to_ascii_lowercase)
            .filter(|ext| !ext.is_empty() && !ext.contains('/'))
            .ok_or_else(|| {
                unsupported(format!(
                    "{label}: image target {source_target:?} has no file extension"
                ))
            })?;
        let ct = media_content_type(&ext, source_defaults).ok_or_else(|| {
            unsupported(format!(
                "{label}: image {source_target:?} uses extension .{ext} with no content type"
            ))
        })?;
        ensure_content_default(&mut self.content_types, &ext, &ct)?;
        let number = self.next_media;
        self.next_media += 1;
        let new_part = format!("ppt/media/merged-{number}.{ext}");
        self.parts.push((new_part.clone(), bytes));
        Ok(new_part)
    }

    fn add_embedding(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_target: &str,
        source_defaults: &BTreeMap<String, String>,
        label: &str,
    ) -> OfficeResult<String> {
        let bytes = part(source, source_target)
            .ok_or_else(|| {
                malformed(format!(
                    "{label}: embedded part {source_target:?} is missing from the package"
                ))
            })?
            .to_vec();
        let ext = source_target
            .rsplit('.')
            .next()
            .map(str::to_ascii_lowercase)
            .filter(|ext| !ext.is_empty() && !ext.contains('/'))
            .ok_or_else(|| {
                unsupported(format!(
                    "{label}: embedded part {source_target:?} has no file extension"
                ))
            })?;
        let ct = embedding_content_type(&ext, source_defaults).ok_or_else(|| {
            unsupported(format!(
                "{label}: embedded part {source_target:?} uses extension .{ext} with no content type"
            ))
        })?;
        ensure_content_default(&mut self.content_types, &ext, &ct)?;
        loop {
            let number = self.next_embedding;
            self.next_embedding += 1;
            let new_part = format!("ppt/embeddings/merged-{number}.{ext}");
            if part(&self.parts, &new_part).is_none() {
                self.parts.push((new_part.clone(), bytes));
                return Ok(new_part);
            }
        }
    }

    fn copy_chart_aux_part(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_target: &str,
        prefix: &str,
        content_type: &str,
        label: &str,
    ) -> OfficeResult<String> {
        let bytes = part(source, source_target)
            .ok_or_else(|| {
                malformed(format!(
                    "{label}: chart part {source_target:?} is missing from the package"
                ))
            })?
            .to_vec();
        let mut start = 1u64;
        let number = next_part_number(&self.parts, prefix, &mut start);
        let new_part = format!("{prefix}{number}.xml");
        ensure_content_override(&mut self.content_types, &new_part, content_type)?;
        self.parts.push((new_part.clone(), bytes));
        Ok(new_part)
    }

    fn import_chart(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_chart: &str,
        source_defaults: &BTreeMap<String, String>,
        label: &str,
    ) -> OfficeResult<String> {
        if self.parts.len() + 4 >= 512 {
            return Err(unsupported(format!(
                "{label}: merged presentation would exceed 512 package parts"
            )));
        }
        let chart_bytes = part(source, source_chart)
            .ok_or_else(|| {
                malformed(format!(
                    "{label}: chart target {source_chart:?} is missing from the package"
                ))
            })?
            .to_vec();
        let chart_dir = source_chart
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or("ppt/charts");
        let source_rels = match rels_path_for(source_chart) {
            Some(path) => match part(source, &path) {
                Some(bytes) => {
                    let xml = std::str::from_utf8(bytes)
                        .map_err(|err| malformed(format!("{label}: {path} is not UTF-8: {err}")))?;
                    Some((
                        xml.to_string(),
                        parse_rels(xml, chart_dir, &format!("{label}: chart"))?,
                    ))
                }
                None => None,
            },
            None => None,
        };
        let mut start = 1u64;
        let number = next_part_number(&self.parts, "ppt/charts/chart", &mut start);
        let new_chart = format!("ppt/charts/chart{number}.xml");
        let new_rels = match source_rels {
            Some((mut rels_xml, rels)) => {
                for rel in &rels {
                    match kind(&rel.typ) {
                        "package" => {
                            if rel.external {
                                return Err(unsupported(format!(
                                    "{label}: external chart workbooks are not supported when merging PPTX"
                                )));
                            }
                            let embedded =
                                self.add_embedding(source, &rel.target, source_defaults, label)?;
                            let target = relative_target("ppt/charts", &embedded);
                            rels_xml = rewrite_rel_target(&rels_xml, &rel.id, &target);
                        }
                        "chartStyle" => {
                            if rel.external {
                                return Err(unsupported(format!(
                                    "{label}: external chart styles are not supported when merging PPTX"
                                )));
                            }
                            let style = self.copy_chart_aux_part(
                                source,
                                &rel.target,
                                "ppt/charts/style",
                                CT_CHART_STYLE,
                                label,
                            )?;
                            let target = relative_target("ppt/charts", &style);
                            rels_xml = rewrite_rel_target(&rels_xml, &rel.id, &target);
                        }
                        "chartColorStyle" => {
                            if rel.external {
                                return Err(unsupported(format!(
                                    "{label}: external chart color styles are not supported when merging PPTX"
                                )));
                            }
                            let colors = self.copy_chart_aux_part(
                                source,
                                &rel.target,
                                "ppt/charts/colors",
                                CT_CHART_COLOR_STYLE,
                                label,
                            )?;
                            let target = relative_target("ppt/charts", &colors);
                            rels_xml = rewrite_rel_target(&rels_xml, &rel.id, &target);
                        }
                        "image" => {
                            if rel.external {
                                return Err(unsupported(format!(
                                    "{label}: external chart images are not supported when merging PPTX"
                                )));
                            }
                            let media =
                                self.add_media(source, &rel.target, source_defaults, label)?;
                            let target = relative_target("ppt/charts", &media);
                            rels_xml = rewrite_rel_target(&rels_xml, &rel.id, &target);
                        }
                        "hyperlink" if rel.external => {}
                        "chartUserShapes" => {
                            return Err(unsupported(format!(
                                "{label}: chart user shapes are not copied when merging PPTX"
                            )));
                        }
                        other => {
                            return Err(unsupported(format!(
                                "{label}: chart relationship type {other} is not copied when merging PPTX"
                            )));
                        }
                    }
                }
                Some(rels_xml)
            }
            None => None,
        };
        ensure_content_override(&mut self.content_types, &new_chart, CT_CHART)?;
        self.parts.push((new_chart.clone(), chart_bytes));
        if let Some(rels_xml) = new_rels {
            let new_rels_path = rels_path_for(&new_chart)
                .ok_or_else(|| malformed("chart part has no relationships path"))?;
            self.parts.push((new_rels_path, rels_xml.into_bytes()));
        }
        Ok(new_chart)
    }

    fn import_layout(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_layout: &str,
        source_defaults: &BTreeMap<String, String>,
        label: &str,
    ) -> OfficeResult<String> {
        let key = format!("{label}\u{1f}{source_layout}");
        if let Some(existing) = self.imported_layouts.get(&key) {
            return Ok(existing.clone());
        }
        if self.imported_layouts.len() >= MAX_IMPORTED_LAYOUTS {
            return Err(unsupported(format!(
                "{label}: merged presentation would import more than {MAX_IMPORTED_LAYOUTS} foreign layouts"
            )));
        }
        if self.parts.len() + 5 >= 512 {
            return Err(unsupported(format!(
                "{label}: merged presentation would exceed 512 package parts"
            )));
        }
        let layout_xml = text_part(source, source_layout)?.to_string();
        let rels_path = rels_path_for(source_layout).ok_or_else(|| {
            malformed(format!(
                "{label}: slide layout {source_layout} has no rels path"
            ))
        })?;
        let rels_xml = text_part(source, &rels_path)?;
        let rels = parse_rels(
            rels_xml,
            "ppt/slideLayouts",
            &format!("{label}: slide layout"),
        )?;
        let master_rel = rel_of_kind(&rels, REL_MASTER).ok_or_else(|| {
            unsupported(format!(
                "{label}: slide layout {source_layout} has no slide master relationship"
            ))
        })?;
        if master_rel.external {
            return Err(unsupported(format!(
                "{label}: external slide masters are not supported when merging PPTX"
            )));
        }
        let layout_number = next_part_number(
            &self.parts,
            "ppt/slideLayouts/slideLayout",
            &mut self.next_layout_part,
        );
        let new_layout = format!("ppt/slideLayouts/slideLayout{layout_number}.xml");
        let new_master = self.import_master(
            source,
            &master_rel.target,
            source_layout,
            &new_layout,
            source_defaults,
            label,
        )?;
        let mut new_rels_xml = rels_xml.to_string();
        for rel in &rels {
            match kind(&rel.typ) {
                "slideMaster" => {
                    let target = relative_target("ppt/slideLayouts", &new_master);
                    new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                }
                "image" => {
                    if rel.external {
                        return Err(unsupported(format!(
                            "{label}: external layout images are not supported when merging PPTX"
                        )));
                    }
                    let media = self.add_media(source, &rel.target, source_defaults, label)?;
                    let target = relative_target("ppt/slideLayouts", &media);
                    new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                }
                "hyperlink" if rel.external => {}
                other => {
                    return Err(unsupported(format!(
                        "{label}: layout relationship type {other} is not copied when merging PPTX"
                    )));
                }
            }
        }
        ensure_content_override(&mut self.content_types, &new_layout, CT_SLIDE_LAYOUT)?;
        self.parts
            .push((new_layout.clone(), layout_xml.into_bytes()));
        let new_rels_path = rels_path_for(&new_layout)
            .ok_or_else(|| malformed("slide layout part has no relationships path"))?;
        self.parts.push((new_rels_path, new_rels_xml.into_bytes()));
        self.imported_layouts.insert(key, new_layout.clone());
        Ok(new_layout)
    }

    fn import_master(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_master: &str,
        source_layout: &str,
        new_layout: &str,
        source_defaults: &BTreeMap<String, String>,
        label: &str,
    ) -> OfficeResult<String> {
        let master_xml = text_part(source, source_master)?.to_string();
        let master_rels_path = rels_path_for(source_master).ok_or_else(|| {
            malformed(format!(
                "{label}: slide master {source_master} has no rels path"
            ))
        })?;
        let master_rels = parse_rels(
            text_part(source, &master_rels_path)?,
            "ppt/slideMasters",
            &format!("{label}: slide master"),
        )?;
        let master_number = next_part_number(
            &self.parts,
            "ppt/slideMasters/slideMaster",
            &mut self.next_master_part,
        );
        let new_master = format!("ppt/slideMasters/slideMaster{master_number}.xml");
        let taken: BTreeSet<String> = master_rels.iter().map(|rel| rel.id.clone()).collect();
        let new_layout_rel = format!("rId{}", max_rel_id(&taken) + 1);
        let mut rels_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="{REL_NS}">"#
        );
        rels_xml.push_str(&format!(
            r#"<Relationship Id="{new_layout_rel}" Type="{REL_LAYOUT}" Target="{}"/>"#,
            relative_target("ppt/slideMasters", new_layout)
        ));
        let mut found_layout = false;
        for rel in &master_rels {
            match kind(&rel.typ) {
                "slideLayout" => {
                    if !rel.external && rel.target == source_layout {
                        found_layout = true;
                    }
                }
                "theme" => {
                    if rel.external {
                        return Err(unsupported(format!(
                            "{label}: external slide master themes are not supported"
                        )));
                    }
                    let bytes = part(source, &rel.target)
                        .ok_or_else(|| {
                            malformed(format!(
                                "{label}: theme {} is missing from the package",
                                rel.target
                            ))
                        })?
                        .to_vec();
                    let theme_number =
                        next_part_number(&self.parts, "ppt/theme/theme", &mut self.next_theme_part);
                    let new_theme = format!("ppt/theme/theme{theme_number}.xml");
                    ensure_content_override(&mut self.content_types, &new_theme, CT_THEME)?;
                    self.parts.push((new_theme.clone(), bytes));
                    rels_xml.push_str(&format!(
                        r#"<Relationship Id="{}" Type="{REL_THEME}" Target="{}"/>"#,
                        rel.id,
                        relative_target("ppt/slideMasters", &new_theme)
                    ));
                }
                "image" => {
                    if rel.external {
                        return Err(unsupported(format!(
                            "{label}: external slide master images are not supported"
                        )));
                    }
                    let media = self.add_media(source, &rel.target, source_defaults, label)?;
                    rels_xml.push_str(&format!(
                        r#"<Relationship Id="{}" Type="{REL_IMAGE}" Target="{}"/>"#,
                        rel.id,
                        relative_target("ppt/slideMasters", &media)
                    ));
                }
                other => {
                    return Err(unsupported(format!(
                        "{label}: slide master relationship type {other} is not copied when merging PPTX"
                    )));
                }
            }
        }
        if !found_layout {
            return Err(unsupported(format!(
                "{label}: slide master {source_master} does not reference layout {source_layout}"
            )));
        }
        rels_xml.push_str("</Relationships>");
        let layout_id = self.next_layout_id;
        self.next_layout_id += 1;
        let master_xml = set_slide_layout_list(&master_xml, &new_layout_rel, layout_id)?;
        ensure_content_override(&mut self.content_types, &new_master, CT_SLIDE_MASTER)?;
        self.parts
            .push((new_master.clone(), master_xml.into_bytes()));
        let new_master_rels_path = rels_path_for(&new_master)
            .ok_or_else(|| malformed("slide master part has no relationships path"))?;
        self.parts
            .push((new_master_rels_path, rels_xml.into_bytes()));
        let rel_id = next_rel_id(&mut self.pres_rel_ids, &mut self.next_pres_rel);
        let target = relative_target("ppt", &new_master);
        self.presentation_rels =
            add_relationship(&self.presentation_rels, &rel_id, REL_MASTER, &target)?;
        let master_id = self.next_master_id;
        self.next_master_id += 1;
        self.presentation = append_slide_master_id(&self.presentation, master_id, &rel_id)?;
        Ok(new_master)
    }

    fn ensure_notes_master(
        &mut self,
        source: &[(String, Vec<u8>)],
        label: &str,
    ) -> OfficeResult<()> {
        if self.notes_master.is_some() {
            return Ok(());
        }
        let pres_rels = parse_rels(
            text_part(source, "ppt/_rels/presentation.xml.rels")?,
            "ppt",
            &format!("{label}: presentation"),
        )?;
        let master_rel = rel_of_kind(&pres_rels, REL_NOTES_MASTER).ok_or_else(|| {
            unsupported(format!(
                "{label}: presentation has speaker notes but no notes master to copy"
            ))
        })?;
        if master_rel.external {
            return Err(unsupported(format!(
                "{label}: external notes master is not supported when merging PPTX"
            )));
        }
        let master_xml = text_part(source, &master_rel.target)?.to_string();
        let master_rels_path = rels_path_for(&master_rel.target);
        let source_master_rels = match master_rels_path.as_deref() {
            Some(path) => match part(source, path) {
                Some(bytes) => {
                    let xml = std::str::from_utf8(bytes)
                        .map_err(|err| malformed(format!("{label}: {path} is not UTF-8: {err}")))?;
                    parse_rels(xml, "ppt/notesMasters", &format!("{label}: notes master"))?
                }
                None => Vec::new(),
            },
            None => Vec::new(),
        };
        let base_theme = self.base_theme.clone().ok_or_else(|| {
            unsupported(format!(
                "{label}: base presentation has no theme for copied notes master"
            ))
        })?;
        let mut start = 1u64;
        let number = next_part_number(&self.parts, "ppt/notesMasters/notesMaster", &mut start);
        let new_master = format!("ppt/notesMasters/notesMaster{number}.xml");
        let mut rels_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="{REL_NS}">"#
        );
        for rel in &source_master_rels {
            match kind(&rel.typ) {
                "theme" => {
                    if rel.external {
                        return Err(unsupported(format!(
                            "{label}: external notes master theme is not supported"
                        )));
                    }
                    let target = relative_target("ppt/notesMasters", &base_theme);
                    rels_xml.push_str(&format!(
                        r#"<Relationship Id="{}" Type="{REL_THEME}" Target="{target}"/>"#,
                        rel.id
                    ));
                }
                other => {
                    return Err(unsupported(format!(
                        "{label}: notes master relationship type {other} is not copied when merging PPTX"
                    )));
                }
            }
        }
        rels_xml.push_str("</Relationships>");
        ensure_content_override(&mut self.content_types, &new_master, CT_NOTES_MASTER)?;
        let master_rels_path = rels_path_for(&new_master)
            .ok_or_else(|| malformed("notes master part has no relationships path"))?;
        self.parts
            .push((new_master.clone(), master_xml.into_bytes()));
        self.parts.push((master_rels_path, rels_xml.into_bytes()));
        let rel_id = next_rel_id(&mut self.pres_rel_ids, &mut self.next_pres_rel);
        let target = relative_target("ppt", &new_master);
        self.presentation_rels =
            add_relationship(&self.presentation_rels, &rel_id, REL_NOTES_MASTER, &target)?;
        self.presentation = set_notes_master_id(&self.presentation, &rel_id)?;
        self.notes_master = Some(new_master);
        Ok(())
    }

    fn copy_notes_slide(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_defaults: &BTreeMap<String, String>,
        source_notes: &str,
        new_slide: &str,
        label: &str,
    ) -> OfficeResult<String> {
        let notes_xml = text_part(source, source_notes)?.to_string();
        let rels_path = rels_path_for(source_notes).ok_or_else(|| {
            malformed(format!(
                "{label}: notes slide {source_notes} has no rels path"
            ))
        })?;
        let source_rels_xml = text_part(source, &rels_path)?;
        let source_rels = parse_rels(
            source_rels_xml,
            "ppt/notesSlides",
            &format!("{label}: notes slide"),
        )?;
        let number = next_part_number(
            &self.parts,
            "ppt/notesSlides/notesSlide",
            &mut self.next_notes_part,
        );
        let new_notes = format!("ppt/notesSlides/notesSlide{number}.xml");
        let notes_master = self
            .notes_master
            .clone()
            .ok_or_else(|| malformed("notes master was not prepared before copying notes"))?;
        let mut new_rels_xml = source_rels_xml.to_string();
        for rel in &source_rels {
            match kind(&rel.typ) {
                "slide" => {
                    let target = relative_target("ppt/notesSlides", new_slide);
                    new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                }
                "notesMaster" => {
                    let target = relative_target("ppt/notesSlides", &notes_master);
                    new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                }
                "image" => {
                    if rel.external {
                        return Err(unsupported(format!(
                            "{label}: external notes images are not supported when merging PPTX"
                        )));
                    }
                    let media = self.add_media(source, &rel.target, source_defaults, label)?;
                    let target = relative_target("ppt/notesSlides", &media);
                    new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                }
                "hyperlink" if rel.external => {}
                other => {
                    return Err(unsupported(format!(
                        "{label}: notes slide relationship type {other} is not copied when merging PPTX"
                    )));
                }
            }
        }
        ensure_content_override(&mut self.content_types, &new_notes, CT_NOTES_SLIDE)?;
        self.parts.push((new_notes.clone(), notes_xml.into_bytes()));
        let new_rels_path = rels_path_for(&new_notes)
            .ok_or_else(|| malformed("notes slide part has no relationships path"))?;
        self.parts.push((new_rels_path, new_rels_xml.into_bytes()));
        Ok(new_notes)
    }

    fn append_slide(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_slides: &[String],
        source_defaults: &BTreeMap<String, String>,
        label: &str,
    ) -> OfficeResult<usize> {
        for source_slide in source_slides {
            let slide_xml = text_part(source, source_slide)?.to_string();
            let rels_path = rels_path_for(source_slide).ok_or_else(|| {
                malformed(format!(
                    "{label}: slide {source_slide} has no relationships path"
                ))
            })?;
            let source_rels_xml = text_part(source, &rels_path)?;
            let source_rels =
                parse_rels(source_rels_xml, "ppt/slides", &format!("{label}: slide"))?;
            let layout_rel = rel_of_kind(&source_rels, REL_LAYOUT).ok_or_else(|| {
                unsupported(format!(
                    "{label}: slide {source_slide} has no slide layout relationship"
                ))
            })?;
            if layout_rel.external {
                return Err(unsupported(format!(
                    "{label}: external slide layouts are not supported when merging PPTX"
                )));
            }
            let source_layout = text_part(source, &layout_rel.target)?;
            let base_layout = layout_name(source_layout)
                .filter(|name| !name.trim().is_empty())
                .and_then(|name| self.base_layouts.get(&name.to_ascii_lowercase()).cloned());
            let target_layout = match base_layout {
                Some(layout) => layout,
                None => self.import_layout(source, &layout_rel.target, source_defaults, label)?,
            };
            let number =
                next_part_number(&self.parts, "ppt/slides/slide", &mut self.next_slide_part);
            let new_slide = format!("ppt/slides/slide{number}.xml");
            if self.parts.len() >= 512 {
                return Err(unsupported(format!(
                    "{label}: merged presentation would exceed 512 package parts"
                )));
            }
            let mut new_rels_xml = source_rels_xml.to_string();
            for rel in &source_rels {
                match kind(&rel.typ) {
                    "slideLayout" => {
                        let target = relative_target("ppt/slides", &target_layout);
                        new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                    }
                    "image" => {
                        if rel.external {
                            return Err(unsupported(format!(
                                "{label}: external slide images are not supported when merging PPTX"
                            )));
                        }
                        let media = self.add_media(source, &rel.target, source_defaults, label)?;
                        let target = relative_target("ppt/slides", &media);
                        new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                    }
                    "notesSlide" => {
                        if rel.external {
                            return Err(unsupported(format!(
                                "{label}: external notes slides are not supported when merging PPTX"
                            )));
                        }
                        let new_notes = self.copy_notes_slide(
                            source,
                            source_defaults,
                            &rel.target,
                            &new_slide,
                            label,
                        )?;
                        let target = relative_target("ppt/slides", &new_notes);
                        new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                    }
                    "chart" => {
                        if rel.external {
                            return Err(unsupported(format!(
                                "{label}: external charts are not supported when merging PPTX"
                            )));
                        }
                        let chart =
                            self.import_chart(source, &rel.target, source_defaults, label)?;
                        let target = relative_target("ppt/slides", &chart);
                        new_rels_xml = rewrite_rel_target(&new_rels_xml, &rel.id, &target);
                    }
                    "hyperlink" if rel.external => {}
                    other => {
                        return Err(unsupported(format!(
                            "{label}: slide relationship type {other} (SmartArt, media, OLE, custom XML) is not copied when merging PPTX"
                        )));
                    }
                }
            }
            ensure_content_override(&mut self.content_types, &new_slide, CT_SLIDE)?;
            self.parts.push((new_slide.clone(), slide_xml.into_bytes()));
            let new_rels_path = rels_path_for(&new_slide)
                .ok_or_else(|| malformed("slide part has no relationships path"))?;
            self.parts.push((new_rels_path, new_rels_xml.into_bytes()));
            let rel_id = next_rel_id(&mut self.pres_rel_ids, &mut self.next_pres_rel);
            let target = relative_target("ppt", &new_slide);
            self.presentation_rels =
                add_relationship(&self.presentation_rels, &rel_id, REL_SLIDE, &target)?;
            let slide_id = self.next_slide_id;
            self.next_slide_id += 1;
            self.slide_tags
                .push_str(&format!(r#"<p:sldId id="{slide_id}" r:id="{rel_id}"/>"#));
            self.added_slides += 1;
        }
        Ok(source_slides.len())
    }
}

fn rewrite_rel_target(rels_xml: &str, rel_id: &str, new_target: &str) -> String {
    let needle_id = format!(r#"Id="{rel_id}""#);
    let Some(id_pos) = rels_xml.find(&needle_id) else {
        return rels_xml.to_string();
    };
    let tag_start = rels_xml[..id_pos].rfind("<Relationship").unwrap_or(0);
    let Some(tag_end_rel) = rels_xml[id_pos..].find("/>") else {
        return rels_xml.to_string();
    };
    let tag_end = id_pos + tag_end_rel + 2;
    let tag = &rels_xml[tag_start..tag_end];
    let replaced = replace_attribute(tag, "Target", new_target);
    format!(
        "{}{}{}",
        &rels_xml[..tag_start],
        replaced,
        &rels_xml[tag_end..]
    )
}

fn update_app_props(xml: &str, slides: usize, notes: usize) -> String {
    let mut out = xml.to_string();
    for (tag, value) in [("Slides", slides), ("Notes", notes)] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if let (Some(start), Some(end_rel)) = (out.find(&open), out.find(&close)) {
            if end_rel >= start + open.len() {
                out.replace_range(start + open.len()..end_rel, &value.to_string());
            }
        }
    }
    out
}

/// Merge two or more PPTX presentations into `output`.
///
/// The first input is the base package. Each later presentation contributes
/// its slides in presentation order. Appended slides reuse a base layout with
/// the same name when possible; a foreign layout is copied with its slide
/// master and theme under fresh part names. Images, speaker notes and charts
/// are copied and re-bound (a chart brings its embedded workbook and optional
/// style/color parts), while richer relationship types are refused.
pub fn merge_pptx(output: &Path, inputs: &[PathBuf]) -> OfficeResult<MergeSummary> {
    if inputs.len() < 2 {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "merge needs at least two input presentations".to_string(),
        ));
    }
    if format_from_path(output)? != "pptx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!(
                "merge_pptx only writes .pptx output, got {}",
                output.display()
            ),
        ));
    }
    let mut parts = read_package(&inputs[0])?;
    let base_label = inputs[0].display().to_string();
    if format_from_path(&inputs[0])? != "pptx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!(
                "merge_pptx only accepts .pptx inputs, got {}",
                inputs[0].display()
            ),
        ));
    }
    let base_slides = presentation_slide_parts(&parts, &base_label)?;
    let content_types = text_part(&parts, "[Content_Types].xml")?.to_string();
    if !content_types.contains("<Types") {
        return Err(malformed("[Content_Types].xml is missing <Types>"));
    }
    let presentation = text_part(&parts, "ppt/presentation.xml")?.to_string();
    let presentation_rels = text_part(&parts, "ppt/_rels/presentation.xml.rels")?.to_string();
    let pres_rels = parse_rels(
        &presentation_rels,
        "ppt",
        &format!("{base_label}: presentation"),
    )?;
    let pres_rel_ids: BTreeSet<String> = pres_rels.iter().map(|rel| rel.id.clone()).collect();
    let next_pres_rel = max_rel_id(&pres_rel_ids) + 1;
    let mut next_slide_id = 256u64;
    for tag in self_closing_tags(&presentation, "<p:sldId") {
        let attrs = tag_attrs(tag, "<p:sldId");
        if let Some(id) = attrs.get("id").and_then(|value| value.parse::<u64>().ok()) {
            next_slide_id = next_slide_id.max(id + 1);
        }
    }
    let mut base_layouts = BTreeMap::new();
    for (name, bytes) in &parts {
        if name.starts_with("ppt/slideLayouts/")
            && name.ends_with(".xml")
            && !name.contains("/_rels/")
        {
            if let Ok(xml) = std::str::from_utf8(bytes) {
                if let Some(layout) = layout_name(xml) {
                    base_layouts
                        .entry(layout.to_ascii_lowercase())
                        .or_insert_with(|| name.clone());
                }
            }
        }
    }
    if base_layouts.is_empty() {
        return Err(malformed(format!(
            "{base_label}: base presentation has no named slide layouts"
        )));
    }
    let notes_master = rel_of_kind(&pres_rels, REL_NOTES_MASTER)
        .filter(|rel| !rel.external)
        .map(|rel| rel.target.clone());
    let base_theme = parts
        .iter()
        .find(|(name, _)| name.starts_with("ppt/theme/") && name.ends_with(".xml"))
        .map(|(name, _)| name.clone());
    let mut next_master_id = 2147483648u64;
    for tag in self_closing_tags(&presentation, "<p:sldMasterId") {
        let attrs = tag_attrs(tag, "<p:sldMasterId");
        if let Some(id) = attrs.get("id").and_then(|value| value.parse::<u64>().ok()) {
            next_master_id = next_master_id.max(id + 1);
        }
    }
    let mut next_layout_id = 2147483649u64;
    for (name, bytes) in &parts {
        if name.starts_with("ppt/slideLayouts/")
            && name.ends_with(".xml")
            && !name.contains("/_rels/")
        {
            if let Ok(xml) = std::str::from_utf8(bytes) {
                for tag in self_closing_tags(xml, "<p:sldLayoutId") {
                    let attrs = tag_attrs(tag, "<p:sldLayoutId");
                    if let Some(id) = attrs.get("id").and_then(|value| value.parse::<u64>().ok()) {
                        next_layout_id = next_layout_id.max(id + 1);
                    }
                }
            }
        }
    }
    let mut state = MergeState {
        parts: std::mem::take(&mut parts),
        content_types,
        presentation,
        presentation_rels,
        pres_rel_ids,
        next_pres_rel,
        next_slide_id,
        next_slide_part: 1,
        next_notes_part: 1,
        next_media: 1,
        next_embedding: 1,
        next_layout_part: 1,
        next_master_part: 1,
        next_theme_part: 1,
        next_master_id,
        next_layout_id,
        imported_layouts: BTreeMap::new(),
        slide_tags: String::new(),
        notes_master,
        base_theme,
        base_layouts,
        added_slides: 0,
    };
    for input in &inputs[1..] {
        let label = input.display().to_string();
        if format_from_path(input)? != "pptx" {
            return Err(OfficeError::new(
                CODE_OFFICE_FORMAT,
                format!("merge_pptx only accepts .pptx inputs, got {label}"),
            ));
        }
        let source = read_package(input)?;
        let slides = presentation_slide_parts(&source, &label)?;
        if slides.is_empty() {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!("{label}: presentation has no slides to merge"),
            ));
        }
        if base_slides.len() + state.added_slides + slides.len() > MAX_SLIDES {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!("merged presentation would exceed {MAX_SLIDES} slides"),
            ));
        }
        let source_defaults = content_types_defaults(text_part(&source, "[Content_Types].xml")?);
        let needs_notes = slides.iter().any(|slide| {
            rels_path_for(slide)
                .and_then(|path| part(&source, &path))
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .and_then(|xml| parse_rels(xml, "ppt/slides", &label).ok())
                .is_some_and(|rels| rel_of_kind(&rels, REL_NOTES_SLIDE).is_some())
        });
        if needs_notes {
            state.ensure_notes_master(&source, &label)?;
        }
        state.append_slide(&source, &slides, &source_defaults, &label)?;
    }
    state.presentation = insert_slide_tags(&state.presentation, &state.slide_tags)?;
    let total_slides = base_slides.len() + state.added_slides;
    let total_notes = state
        .parts
        .iter()
        .filter(|(name, _)| {
            name.starts_with("ppt/notesSlides/")
                && name.ends_with(".xml")
                && !name.contains("/_rels/")
        })
        .count();
    if let Some(bytes) = part(&state.parts, "docProps/app.xml") {
        if let Ok(xml) = std::str::from_utf8(bytes) {
            let updated = update_app_props(xml, total_slides, total_notes);
            set_part(&mut state.parts, "docProps/app.xml", updated.into_bytes());
        }
    }
    set_part(
        &mut state.parts,
        "[Content_Types].xml",
        state.content_types.into_bytes(),
    );
    set_part(
        &mut state.parts,
        "ppt/presentation.xml",
        state.presentation.into_bytes(),
    );
    set_part(
        &mut state.parts,
        "ppt/_rels/presentation.xml.rels",
        state.presentation_rels.into_bytes(),
    );
    write_zip_bytes(output, state.parts)?;
    let summary = read(output)?;
    let paragraphs: usize = summary.slides.iter().map(|slide| slide.text.len()).sum();
    let bytes = fs::metadata(output)
        .map_err(|err| {
            OfficeError::new("office_io", format!("metadata {}: {err}", output.display()))
        })?
        .len();
    Ok(MergeSummary {
        path: output.display().to_string(),
        format: "pptx".to_string(),
        bytes,
        inputs: inputs.len(),
        paragraphs,
        tables: 0,
        sheets: None,
        slides: Some(summary.slides.len()),
    })
}
