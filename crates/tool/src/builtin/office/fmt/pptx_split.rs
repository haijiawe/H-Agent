//! Split a PPTX into smaller decks by presentation slide order.
//!
//! Every output keeps a full copy of the input package with only
//! `ppt/presentation.xml` (the `p:sldIdLst` subset) and the slide count in
//! `docProps/app.xml` rewritten. This mirrors `split_docx`: package parts stay
//! byte-for-byte, so slide layouts, media, notes and themes remain readable.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::ops::{read_package, SplitPart, SplitSummary};
use super::{
    format_from_path, package_path, self_closing_tags, tag_attrs, OfficeError, OfficeResult,
    CODE_OFFICE_EXISTS, CODE_OFFICE_FORMAT, CODE_OFFICE_IO, CODE_OFFICE_MALFORMED,
    CODE_OFFICE_SPEC,
};

const MAX_SPLIT_PARTS: usize = 200;

struct SlideRef {
    tag: String,
}

fn parse_slide_refs(parts: &[(String, Vec<u8>)]) -> OfficeResult<Vec<SlideRef>> {
    let part_bytes = |name: &str| -> OfficeResult<&[u8]> {
        parts
            .iter()
            .find(|(part, _)| part == name)
            .map(|(_, bytes)| bytes.as_slice())
            .ok_or_else(|| {
                OfficeError::new(CODE_OFFICE_MALFORMED, format!("package is missing {name}"))
            })
    };
    let rels =
        std::str::from_utf8(part_bytes("ppt/_rels/presentation.xml.rels")?).map_err(|err| {
            OfficeError::new(CODE_OFFICE_MALFORMED, format!("presentation rels: {err}"))
        })?;
    let mut targets = BTreeMap::new();
    for tag in self_closing_tags(rels, "<Relationship") {
        let attrs = tag_attrs(tag, "<Relationship");
        let is_slide = attrs
            .get("Type")
            .is_none_or(|kind| kind.ends_with("/slide"));
        if !is_slide {
            continue;
        }
        if let (Some(id), Some(target)) = (attrs.get("Id"), attrs.get("Target")) {
            targets.insert(id.clone(), package_path(target, "ppt"));
        }
    }
    let presentation = std::str::from_utf8(part_bytes("ppt/presentation.xml")?)
        .map_err(|err| OfficeError::new(CODE_OFFICE_MALFORMED, format!("presentation: {err}")))?;
    let start_tag = "<p:sldIdLst>";
    let end_tag = "</p:sldIdLst>";
    let Some(start) = presentation.find(start_tag) else {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            "ppt/presentation.xml has no p:sldIdLst".to_string(),
        ));
    };
    let body_start = start + start_tag.len();
    let Some(end) = presentation[body_start..].find(end_tag) else {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            "ppt/presentation.xml has an unterminated p:sldIdLst".to_string(),
        ));
    };
    let mut slides = Vec::new();
    for tag in self_closing_tags(&presentation[body_start..body_start + end], "<p:sldId") {
        let attrs = tag_attrs(tag, "<p:sldId");
        let Some(rid) = attrs.get("r:id") else {
            return Err(OfficeError::new(
                CODE_OFFICE_MALFORMED,
                "p:sldId has no r:id".to_string(),
            ));
        };
        if !targets.contains_key(rid) {
            return Err(OfficeError::new(
                CODE_OFFICE_MALFORMED,
                format!("p:sldId {rid} has no slide relationship"),
            ));
        }
        slides.push(SlideRef {
            tag: tag.to_string(),
        });
    }
    if slides.is_empty() {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            "ppt/presentation.xml lists no slides".to_string(),
        ));
    }
    Ok(slides)
}

fn replace_slide_list(presentation: &str, tags: &[String]) -> String {
    let start_tag = "<p:sldIdLst>";
    let end_tag = "</p:sldIdLst>";
    let Some(start) = presentation.find(start_tag) else {
        return presentation.to_string();
    };
    let body_start = start + start_tag.len();
    let Some(end_offset) = presentation[body_start..].find(end_tag) else {
        return presentation.to_string();
    };
    let end = body_start + end_offset;
    format!(
        "{}{}{}",
        &presentation[..body_start],
        tags.join(""),
        &presentation[end..]
    )
}

fn with_slide_count(app: &str, count: usize) -> String {
    let open = "<Slides>";
    let close = "</Slides>";
    let Some(start) = app.find(open) else {
        return app.to_string();
    };
    let value_start = start + open.len();
    let Some(end_offset) = app[value_start..].find(close) else {
        return app.to_string();
    };
    format!(
        "{}{count}{}",
        &app[..value_start],
        &app[value_start + end_offset..]
    )
}

/// Split a PPTX into `stem-01.pptx`, `stem-02.pptx`, ... in `into`, each
/// holding `slides_per_part` slides in presentation order.
pub fn split_pptx(
    input: &Path,
    into: &Path,
    slides_per_part: usize,
    overwrite: bool,
) -> OfficeResult<SplitSummary> {
    if format_from_path(input)? != "pptx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!("split only supports .pptx input, got {}", input.display()),
        ));
    }
    if slides_per_part == 0 {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "split slide count must be at least 1".to_string(),
        ));
    }
    let parts = read_package(input)?;
    let slides = parse_slide_refs(&parts)?;
    if slides.len() <= slides_per_part {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!(
                "presentation has {} slide(s); blocks {slides_per_part} leaves a single part",
                slides.len()
            ),
        ));
    }
    let groups: Vec<&[SlideRef]> = slides.chunks(slides_per_part).collect();
    if groups.len() > MAX_SPLIT_PARTS {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!(
                "split would create {} parts; the limit is {MAX_SPLIT_PARTS}",
                groups.len()
            ),
        ));
    }
    if into.exists() && !into.is_dir() {
        return Err(OfficeError::new(
            CODE_OFFICE_IO,
            format!("split destination {} is not a directory", into.display()),
        ));
    }
    let stem = input
        .file_stem()
        .and_then(|value| value.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("presentation");
    let width = groups.len().to_string().len().max(2);
    let targets: Vec<PathBuf> = (0..groups.len())
        .map(|index| into.join(format!("{stem}-{:0width$}.pptx", index + 1, width = width)))
        .collect();
    if !overwrite {
        if let Some(existing) = targets.iter().find(|target| target.exists()) {
            return Err(OfficeError::new(
                CODE_OFFICE_EXISTS,
                format!(
                    "{} already exists; pass overwrite/--overwrite to replace it",
                    existing.display()
                ),
            ));
        }
    }
    fs::create_dir_all(into).map_err(|err| {
        OfficeError::new(CODE_OFFICE_IO, format!("create {}: {err}", into.display()))
    })?;

    let presentation = parts
        .iter()
        .find(|(name, _)| name == "ppt/presentation.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .unwrap_or_default();
    let mut split_parts = Vec::with_capacity(groups.len());
    for (index, group) in groups.iter().enumerate() {
        let tags: Vec<String> = group.iter().map(|slide| slide.tag.clone()).collect();
        let presentation = replace_slide_list(&presentation, &tags);
        let files: Vec<(String, Vec<u8>)> = parts
            .iter()
            .map(|(name, bytes)| {
                if name == "ppt/presentation.xml" {
                    (name.clone(), presentation.as_bytes().to_vec())
                } else if name == "docProps/app.xml" {
                    let app = String::from_utf8_lossy(bytes);
                    (
                        name.clone(),
                        with_slide_count(&app, group.len()).into_bytes(),
                    )
                } else {
                    (name.clone(), bytes.clone())
                }
            })
            .collect();
        let target = &targets[index];
        super::write_zip_bytes(target, files)?;
        let summary = super::read(target)?;
        let bytes = fs::metadata(target)
            .map_err(|err| {
                OfficeError::new(
                    CODE_OFFICE_IO,
                    format!("metadata {}: {err}", target.display()),
                )
            })?
            .len();
        split_parts.push(SplitPart {
            path: target.display().to_string(),
            bytes,
            paragraphs: 0,
            tables: 0,
            slides: summary.slides.len(),
            sheets: 0,
        });
    }
    Ok(SplitSummary {
        path: input.display().to_string(),
        format: "pptx".to_string(),
        by: "slides".to_string(),
        parts: split_parts,
    })
}
