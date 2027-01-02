//! Merge XLSX workbooks by appending sheets from later workbooks.
//!
//! The first workbook is the base package: every part it carries (styles,
//! themes, drawings, existing sheets) is kept byte for byte. Later workbooks
//! contribute their worksheet parts in workbook order. Their cells are copied
//! as-is except that shared-string indices are appended to the base shared
//! string table and remapped, and sheet names/IDs/relationship IDs are made
//! unique. Cell, row and column styles from later workbooks are imported into
//! the base `xl/styles.xml`: referenced fonts, fills, borders, number formats
//! and cell style XFs are appended and remapped, and conflicting themes or
//! custom indexed palettes are refused. External hyperlinks and tables on
//! appended worksheets are copied together with their sheet relationship
//! part (tables get fresh ids and de-duplicated names and a new
//! `xl/tables/tableN.xml` part); worksheets that depend on parts not copied
//! into the base (drawings, comments, other validations, external links) and
//! cross-sheet hyperlink locations are refused with `office_unsupported`
//! before any output is written.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::ops::{read_package, MergeSummary};
use super::{
    escape_xml, format_from_path, package_path, self_closing_tags, tag_attrs, unescape_xml,
    OfficeError, OfficeResult, CODE_OFFICE_FORMAT, CODE_OFFICE_MALFORMED, CODE_OFFICE_SPEC,
    CODE_OFFICE_UNSUPPORTED, MAX_SHEETS,
};

const SST_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL_WORKSHEET: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
const REL_SHARED_STRINGS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";
const REL_STYLES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const CT_WORKSHEET: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
const CT_SHARED_STRINGS: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml";
const CT_STYLES: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml";
const CT_TABLE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml";
const DEFAULT_STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#;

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
    let bytes = part(parts, name)
        .ok_or_else(|| malformed(format!("workbook package is missing {name}")))?;
    std::str::from_utf8(bytes).map_err(|err| malformed(format!("{name} is not UTF-8: {err}")))
}

struct SheetEntry {
    name: String,
    sheet_id: u64,
    target: String,
}

fn sheet_body(workbook: &str) -> OfficeResult<&str> {
    let start = workbook
        .find("<sheets")
        .ok_or_else(|| malformed("xl/workbook.xml has no <sheets>"))?;
    let open_end = workbook[start..]
        .find('>')
        .map(|offset| start + offset + 1)
        .ok_or_else(|| malformed("xl/workbook.xml has an unterminated <sheets>"))?;
    let end = workbook[open_end..]
        .find("</sheets>")
        .map(|offset| open_end + offset)
        .ok_or_else(|| malformed("xl/workbook.xml has an unterminated <sheets>"))?;
    Ok(&workbook[open_end..end])
}

fn relationship_targets(rels: &str, label: &str) -> OfficeResult<BTreeMap<String, String>> {
    let mut targets = BTreeMap::new();
    for tag in self_closing_tags(rels, "<Relationship") {
        let attrs = tag_attrs(tag, "<Relationship");
        if let (Some(id), Some(target)) = (attrs.get("Id"), attrs.get("Target")) {
            targets.insert(id.clone(), package_path(target, "xl"));
        }
    }
    if !rels.contains("<Relationships") {
        return Err(malformed(format!(
            "{label}: workbook relationships have no root"
        )));
    }
    Ok(targets)
}

fn workbook_sheets(parts: &[(String, Vec<u8>)], label: &str) -> OfficeResult<Vec<SheetEntry>> {
    let workbook = text_part(parts, "xl/workbook.xml")?;
    let rels = text_part(parts, "xl/_rels/workbook.xml.rels")?;
    let targets = relationship_targets(rels, label)?;
    let mut sheets = Vec::new();
    for tag in self_closing_tags(sheet_body(workbook)?, "<sheet") {
        let attrs = tag_attrs(tag, "<sheet");
        let name = attrs
            .get("name")
            .map(|name| unescape_xml(name))
            .ok_or_else(|| malformed(format!("{label}: sheet entry has no name")))?;
        let r_id = attrs
            .get("r:id")
            .cloned()
            .ok_or_else(|| malformed(format!("{label}: sheet {name:?} has no r:id")))?;
        let target = targets.get(&r_id).cloned().ok_or_else(|| {
            malformed(format!(
                "{label}: sheet {name:?} has no worksheet relationship"
            ))
        })?;
        let sheet_id = attrs
            .get("sheetId")
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(|| malformed(format!("{label}: sheet {name:?} has no numeric sheetId")))?;
        if !target.starts_with("xl/worksheets/") || !target.ends_with(".xml") {
            return Err(unsupported(format!(
                "{label}: worksheet {name:?} target {target:?} is outside xl/worksheets/"
            )));
        }
        sheets.push(SheetEntry {
            name,
            sheet_id,
            target,
        });
    }
    if sheets.is_empty() {
        return Err(malformed(format!("{label}: workbook lists no sheets")));
    }
    Ok(sheets)
}

fn max_numeric_suffix(values: impl Iterator<Item = String>, prefix: &str) -> u64 {
    values
        .filter_map(|value| {
            value
                .strip_prefix(prefix)
                .and_then(|rest| rest.parse::<u64>().ok())
        })
        .max()
        .unwrap_or(0)
}

fn next_relationship_id(taken: &mut BTreeSet<String>, next: &mut u64) -> String {
    loop {
        let candidate = format!("rId{next}");
        *next += 1;
        if taken.insert(candidate.clone()) {
            return candidate;
        }
    }
}

fn unique_sheet_name(raw: &str, taken: &mut BTreeSet<String>) -> String {
    let clean = raw.trim();
    let base: String = clean.chars().take(31).collect();
    let base = base.trim_end_matches('\'').to_string();
    let base = if base.is_empty() {
        "Sheet".to_string()
    } else {
        base
    };
    if taken.insert(base.to_ascii_lowercase()) {
        return base;
    }
    for number in 2..=9999u32 {
        let suffix = format!(" ({number})");
        let keep = 31usize.saturating_sub(suffix.chars().count());
        let head: String = base.chars().take(keep).collect();
        let candidate = format!("{head}{suffix}");
        if taken.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    base
}

fn scan_elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = xml[cursor..].find(&open) {
        let start = cursor + rel;
        let after = xml.as_bytes().get(start + open.len()).copied();
        if !matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/')
        ) {
            cursor = start + open.len();
            continue;
        }
        let Some(gt) = xml[start..].find('>') else {
            break;
        };
        let open_end = start + gt + 1;
        if xml.as_bytes().get(open_end - 2) == Some(&b'/') {
            out.push(&xml[start..open_end]);
            cursor = open_end;
            continue;
        }
        let Some(close_rel) = xml[open_end..].find(&close) else {
            break;
        };
        let end = open_end + close_rel + close.len();
        out.push(&xml[start..end]);
        cursor = end;
    }
    out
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

struct SharedStrings {
    had_part: bool,
    entries: Vec<String>,
    occurrences: u64,
    added_entries: u64,
    added_occurrences: u64,
    original_xml: String,
}

impl SharedStrings {
    fn from_package(parts: &[(String, Vec<u8>)]) -> OfficeResult<Self> {
        if let Some(bytes) = part(parts, "xl/sharedStrings.xml") {
            let xml = std::str::from_utf8(bytes)
                .map_err(|err| malformed(format!("xl/sharedStrings.xml is not UTF-8: {err}")))?
                .to_string();
            let entries = scan_elements(&xml, "si")
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>();
            let attrs = self_closing_tags(&xml, "<sst")
                .first()
                .map(|tag| tag_attrs(tag, "<sst"))
                .unwrap_or_default();
            let occurrences = attrs
                .get("count")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(entries.len() as u64);
            Ok(Self {
                had_part: true,
                entries,
                occurrences,
                added_entries: 0,
                added_occurrences: 0,
                original_xml: xml,
            })
        } else {
            Ok(Self {
                had_part: false,
                entries: Vec::new(),
                occurrences: 0,
                added_entries: 0,
                added_occurrences: 0,
                original_xml: String::new(),
            })
        }
    }

    fn append_source(&mut self, source: Vec<String>, used_occurrences: u64) {
        if used_occurrences == 0 {
            return;
        }
        self.added_entries += source.len() as u64;
        self.added_occurrences += used_occurrences;
        self.occurrences += used_occurrences;
        self.entries.extend(source);
    }

    fn render(&self) -> Option<String> {
        if self.added_entries == 0 && self.added_occurrences == 0 {
            return None;
        }
        let unique = self.entries.len();
        if !self.had_part {
            return Some(format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="{SST_NS}" count="{}" uniqueCount="{unique}">{}</sst>"#,
                self.occurrences,
                self.entries.join("")
            ));
        }
        let xml = &self.original_xml;
        let end = xml.rfind("</sst>")?;
        let open_start = xml.find("<sst")?;
        let gt = xml[open_start..].find('>')?;
        let open_end = open_start + gt + 1;
        let mut tag = xml[open_start..open_end].to_string();
        tag = replace_attribute(&tag, "count", &self.occurrences.to_string());
        tag = replace_attribute(&tag, "uniqueCount", &unique.to_string());
        Some(format!(
            "{}{}{}{}{}",
            &xml[..open_start],
            tag,
            &xml[open_end..end],
            self.entries[self.entries.len() - self.added_entries as usize..].join(""),
            &xml[end..]
        ))
    }
}

fn tag_open_range(xml: &str, tag: &str, from: usize) -> Option<(usize, usize)> {
    let open = format!("<{tag}");
    let mut cursor = from;
    while let Some(rel) = xml[cursor..].find(&open) {
        let start = cursor + rel;
        let after = xml.as_bytes().get(start + open.len()).copied();
        if matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/')
        ) {
            let gt = xml[start..].find('>')?;
            return Some((start, start + gt + 1));
        }
        cursor = start + open.len();
    }
    None
}

fn container_bounds(
    xml: &str,
    tag: &str,
    label: &str,
) -> OfficeResult<Option<(usize, usize, usize)>> {
    let Some((start, open_end)) = tag_open_range(xml, tag, 0) else {
        return Ok(None);
    };
    if xml.as_bytes().get(open_end.saturating_sub(2)) == Some(&b'/') {
        return Err(malformed(format!("{label}: <{tag}> is self-closing")));
    }
    let close = format!("</{tag}>");
    let Some(rel) = xml[open_end..].find(&close) else {
        return Err(malformed(format!("{label}: <{tag}> is unterminated")));
    };
    Ok(Some((start, open_end, open_end + rel)))
}

fn container_children(
    xml: &str,
    container: &str,
    child: &str,
    label: &str,
) -> OfficeResult<Vec<String>> {
    let Some((_, open_end, close_start)) = container_bounds(xml, container, label)? else {
        return Ok(Vec::new());
    };
    Ok(scan_elements(&xml[open_end..close_start], child)
        .into_iter()
        .map(str::to_string)
        .collect())
}

fn set_attribute(open_tag: &str, name: &str, value: &str) -> String {
    let needle = format!("{name}=");
    if open_tag.contains(&needle) {
        return replace_attribute(open_tag, name, value);
    }
    let close = if open_tag.ends_with("/>") { "/>" } else { ">" };
    let prefix = &open_tag[..open_tag.len() - close.len()];
    format!("{prefix} {name}=\"{value}\"{close}")
}

fn append_children(
    xml: &str,
    container: &str,
    child: &str,
    fragments: &[String],
    label: &str,
) -> OfficeResult<String> {
    if fragments.is_empty() {
        return Ok(xml.to_string());
    }
    let Some((start, open_end, close_start)) = container_bounds(xml, container, label)? else {
        return Err(malformed(format!("{label} is missing <{container}>")));
    };
    let existing = scan_elements(&xml[open_end..close_start], child).len();
    let open_tag = set_attribute(
        &xml[start..open_end],
        "count",
        &(existing + fragments.len()).to_string(),
    );
    let mut out =
        String::with_capacity(xml.len() + fragments.iter().map(String::len).sum::<usize>() + 32);
    out.push_str(&xml[..start]);
    out.push_str(&open_tag);
    out.push_str(&xml[open_end..close_start]);
    for fragment in fragments {
        out.push_str(fragment);
    }
    out.push_str(&xml[close_start..]);
    Ok(out)
}

fn colors_element(xml: &str) -> Option<&str> {
    let start = xml.find("<colors")?;
    let open_end = start + xml[start..].find('>')? + 1;
    let end = open_end + xml[open_end..].find("</colors>")? + "</colors>".len();
    Some(&xml[start..end])
}

fn index_attr(
    attrs: &BTreeMap<String, String>,
    name: &str,
    max: usize,
    label: &str,
) -> OfficeResult<usize> {
    let raw = attrs.get(name).map(|value| value.trim()).unwrap_or("");
    let index = if raw.is_empty() {
        0
    } else {
        raw.parse::<usize>()
            .map_err(|_| malformed(format!("{label}: {name} {raw:?} is not a number")))?
    };
    if index >= max {
        return Err(malformed(format!(
            "{label}: {name} {index} is outside {max} entries"
        )));
    }
    Ok(index)
}

#[derive(Clone, Copy)]
struct XfMaps<'a> {
    num_fmt: &'a BTreeMap<String, String>,
    font_offset: usize,
    fill_offset: usize,
    border_offset: usize,
    src_fonts: usize,
    src_fills: usize,
    src_borders: usize,
    cell_style: Option<(usize, usize)>,
}

fn rewrite_xf(element: &str, maps: &XfMaps<'_>, label: &str) -> OfficeResult<String> {
    let gt = element
        .find('>')
        .ok_or_else(|| malformed(format!("{label}: unterminated xf")))?;
    let open_tag = &element[..=gt];
    let attrs = tag_attrs(open_tag, "<xf");
    let font = maps.font_offset + index_attr(&attrs, "fontId", maps.src_fonts, label)?;
    let fill = maps.fill_offset + index_attr(&attrs, "fillId", maps.src_fills, label)?;
    let border = maps.border_offset + index_attr(&attrs, "borderId", maps.src_borders, label)?;
    let num_fmt = match attrs.get("numFmtId").map(|value| value.trim()) {
        Some(raw) if !raw.is_empty() => {
            let parsed = raw
                .parse::<u32>()
                .map_err(|_| malformed(format!("{label}: numFmtId {raw:?} is not a number")))?;
            maps.num_fmt
                .get(&parsed.to_string())
                .cloned()
                .unwrap_or_else(|| parsed.to_string())
        }
        _ => "0".to_string(),
    };
    let mut open = open_tag.to_string();
    open = set_attribute(&open, "numFmtId", &num_fmt);
    open = set_attribute(&open, "fontId", &font.to_string());
    open = set_attribute(&open, "fillId", &fill.to_string());
    open = set_attribute(&open, "borderId", &border.to_string());
    if let Some((offset, count)) = maps.cell_style {
        if let Some(raw) = attrs.get("xfId") {
            let index = raw
                .trim()
                .parse::<usize>()
                .map_err(|_| malformed(format!("{label}: xfId {raw:?} is not a number")))?;
            if index >= count {
                return Err(malformed(format!(
                    "{label}: xfId {index} is outside {count} cellStyleXfs"
                )));
            }
            open = replace_attribute(&open, "xfId", &(offset + index).to_string());
        }
    }
    Ok(format!("{open}{}", &element[gt + 1..]))
}

fn worksheet_has_nonzero_style(xml: &str, label: &str) -> OfficeResult<bool> {
    for (tag, attr) in [("row", "s"), ("col", "style"), ("c", "s")] {
        let open = format!("<{tag}");
        for element in scan_elements(xml, tag) {
            let attrs = tag_attrs(element, &open);
            if let Some(raw) = attrs.get(attr) {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let index = trimmed.parse::<u32>().map_err(|_| {
                    malformed(format!("{label}: invalid {attr} style index {raw:?}"))
                })?;
                if index > 0 {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn rewrite_tag_attribute(
    xml: &str,
    tag: &str,
    attr: &str,
    style_map: Option<&[usize]>,
    label: &str,
) -> OfficeResult<String> {
    let open = format!("<{tag}");
    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0usize;
    let mut search = 0usize;
    while let Some((start, end)) = tag_open_range(xml, tag, search) {
        let open_tag = &xml[start..end];
        let attrs = tag_attrs(open_tag, &open);
        out.push_str(&xml[cursor..start]);
        let mut rewritten = open_tag.to_string();
        if let Some(raw) = attrs.get(attr) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let index = trimmed.parse::<usize>().map_err(|_| {
                    malformed(format!("{label}: invalid {attr} style index {raw:?}"))
                })?;
                match style_map {
                    Some(map) => {
                        let mapped = *map.get(index).ok_or_else(|| {
                            malformed(format!(
                                "{label}: style index {index} is outside {} entries",
                                map.len()
                            ))
                        })?;
                        rewritten = replace_attribute(open_tag, attr, &mapped.to_string());
                    }
                    None if index != 0 => {
                        return Err(unsupported(format!(
                            "{label}: styled cells are not supported without xl/styles.xml"
                        )))
                    }
                    None => {}
                }
            }
        }
        out.push_str(&rewritten);
        cursor = end;
        search = end;
    }
    out.push_str(&xml[cursor..]);
    Ok(out)
}

struct StyleMerger {
    xml: Option<String>,
    had_part: bool,
    base_theme: Option<Vec<u8>>,
    changed: bool,
}

impl StyleMerger {
    fn from_package(parts: &[(String, Vec<u8>)]) -> OfficeResult<Self> {
        let xml = part(parts, "xl/styles.xml")
            .map(|bytes| {
                std::str::from_utf8(bytes)
                    .map(str::to_string)
                    .map_err(|err| malformed(format!("xl/styles.xml is not UTF-8: {err}")))
            })
            .transpose()?;
        Ok(Self {
            had_part: xml.is_some(),
            xml,
            base_theme: part(parts, "xl/theme/theme1.xml").map(<[u8]>::to_vec),
            changed: false,
        })
    }

    fn render(&self) -> Option<String> {
        if self.changed {
            self.xml.clone()
        } else {
            None
        }
    }

    fn import_source(
        &mut self,
        source: &[(String, Vec<u8>)],
        label: &str,
    ) -> OfficeResult<Vec<usize>> {
        let source_bytes = part(source, "xl/styles.xml")
            .ok_or_else(|| malformed(format!("{label}: styled cells require xl/styles.xml")))?;
        let source_xml = std::str::from_utf8(source_bytes)
            .map_err(|err| malformed(format!("{label}: xl/styles.xml is not UTF-8: {err}")))?;
        if source_xml.contains("theme=\"") || source_xml.contains("theme='") {
            let source_theme = part(source, "xl/theme/theme1.xml");
            if source_theme.is_none() || self.base_theme.as_deref() != source_theme {
                return Err(unsupported(format!(
                    "{label}: styles use a theme that differs from the base workbook"
                )));
            }
        }
        let base_xml = self
            .xml
            .clone()
            .unwrap_or_else(|| DEFAULT_STYLES.to_string());
        let base_colors = colors_element(&base_xml).map(str::to_string);
        let source_colors = colors_element(source_xml).map(str::to_string);
        if source_colors.is_some() && source_colors != base_colors {
            return Err(unsupported(format!(
                "{label}: custom indexed colors are not merged when merging XLSX"
            )));
        }
        let base_fonts = container_children(&base_xml, "fonts", "font", "xl/styles.xml")?;
        let base_fills = container_children(&base_xml, "fills", "fill", "xl/styles.xml")?;
        let base_borders = container_children(&base_xml, "borders", "border", "xl/styles.xml")?;
        let base_style_xfs = container_children(&base_xml, "cellStyleXfs", "xf", "xl/styles.xml")?;
        let base_cell_xfs = container_children(&base_xml, "cellXfs", "xf", "xl/styles.xml")?;
        let base_num_fmts = container_children(&base_xml, "numFmts", "numFmt", "xl/styles.xml")?;
        let mut num_fmt_by_code: BTreeMap<String, String> = BTreeMap::new();
        let mut used_num_fmt_ids: BTreeSet<u32> = BTreeSet::new();
        let mut max_num_fmt_id = 163u32;
        for tag in &base_num_fmts {
            let attrs = tag_attrs(tag, "<numFmt");
            if let Some(id) = attrs.get("numFmtId") {
                if let Ok(parsed) = id.trim().parse::<u32>() {
                    used_num_fmt_ids.insert(parsed);
                    max_num_fmt_id = max_num_fmt_id.max(parsed);
                }
                if let Some(code) = attrs.get("formatCode") {
                    num_fmt_by_code.insert(unescape_xml(code), id.clone());
                }
            }
        }
        let mut num_fmt_map: BTreeMap<String, String> = BTreeMap::new();
        let mut added_num_fmts: Vec<String> = Vec::new();
        for tag in container_children(source_xml, "numFmts", "numFmt", label)? {
            let attrs = tag_attrs(&tag, "<numFmt");
            let id = attrs
                .get("numFmtId")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .ok_or_else(|| malformed(format!("{label}: numFmt has no numFmtId")))?;
            let code_raw = attrs
                .get("formatCode")
                .cloned()
                .ok_or_else(|| malformed(format!("{label}: numFmt {id} has no formatCode")))?;
            let code = unescape_xml(&code_raw);
            if let Some(existing) = num_fmt_by_code.get(&code) {
                num_fmt_map.insert(id, existing.clone());
                continue;
            }
            max_num_fmt_id = max_num_fmt_id.saturating_add(1);
            while used_num_fmt_ids.contains(&max_num_fmt_id) {
                max_num_fmt_id = max_num_fmt_id.saturating_add(1);
            }
            used_num_fmt_ids.insert(max_num_fmt_id);
            num_fmt_by_code.insert(code, max_num_fmt_id.to_string());
            num_fmt_map.insert(id, max_num_fmt_id.to_string());
            added_num_fmts.push(format!(
                r#"<numFmt numFmtId="{}" formatCode="{}"/>"#,
                max_num_fmt_id, code_raw
            ));
        }
        let source_fonts = container_children(source_xml, "fonts", "font", label)?;
        let source_fills = container_children(source_xml, "fills", "fill", label)?;
        let source_borders = container_children(source_xml, "borders", "border", label)?;
        let source_style_xfs = container_children(source_xml, "cellStyleXfs", "xf", label)?;
        let source_cell_xfs = container_children(source_xml, "cellXfs", "xf", label)?;
        let base_maps = XfMaps {
            num_fmt: &num_fmt_map,
            font_offset: base_fonts.len(),
            fill_offset: base_fills.len(),
            border_offset: base_borders.len(),
            src_fonts: source_fonts.len(),
            src_fills: source_fills.len(),
            src_borders: source_borders.len(),
            cell_style: None,
        };
        let mut rewritten_style_xfs = Vec::with_capacity(source_style_xfs.len());
        for xf in &source_style_xfs {
            rewritten_style_xfs.push(rewrite_xf(xf, &base_maps, label)?);
        }
        let cell_maps = XfMaps {
            cell_style: Some((base_style_xfs.len(), source_style_xfs.len())),
            ..base_maps
        };
        let mut rewritten_cell_xfs = Vec::with_capacity(source_cell_xfs.len());
        for xf in &source_cell_xfs {
            rewritten_cell_xfs.push(rewrite_xf(xf, &cell_maps, label)?);
        }
        let mut current = base_xml;
        current = append_children(&current, "fonts", "font", &source_fonts, "xl/styles.xml")?;
        current = append_children(&current, "fills", "fill", &source_fills, "xl/styles.xml")?;
        current = append_children(
            &current,
            "borders",
            "border",
            &source_borders,
            "xl/styles.xml",
        )?;
        current = append_children(
            &current,
            "cellStyleXfs",
            "xf",
            &rewritten_style_xfs,
            "xl/styles.xml",
        )?;
        current = append_children(
            &current,
            "cellXfs",
            "xf",
            &rewritten_cell_xfs,
            "xl/styles.xml",
        )?;
        if !added_num_fmts.is_empty() {
            if container_bounds(&current, "numFmts", "xl/styles.xml")?.is_some() {
                current = append_children(
                    &current,
                    "numFmts",
                    "numFmt",
                    &added_num_fmts,
                    "xl/styles.xml",
                )?;
            } else {
                let (open_start, _) = tag_open_range(&current, "fonts", 0)
                    .ok_or_else(|| malformed("xl/styles.xml is missing <fonts>"))?;
                let fragment = format!(
                    r#"<numFmts count="{}">{}</numFmts>"#,
                    added_num_fmts.len(),
                    added_num_fmts.join("")
                );
                current = format!(
                    "{}{}{}",
                    &current[..open_start],
                    fragment,
                    &current[open_start..]
                );
            }
        }
        self.xml = Some(current);
        self.changed = true;
        let offset = base_cell_xfs.len();
        Ok((offset..offset + source_cell_xfs.len()).collect())
    }
}

fn check_cell_features(cell: &str, open_end: usize, label: &str) -> OfficeResult<()> {
    let content = &cell[open_end..];
    let mut cursor = 0usize;
    while let Some(rel) = content[cursor..].find("<f") {
        let start = cursor + rel;
        let after = content.as_bytes().get(start + 2).copied();
        if !matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/')
        ) {
            cursor = start + 2;
            continue;
        }
        let Some(gt) = content[start..].find('>') else {
            return Err(malformed(format!("{label}: unterminated formula tag")));
        };
        let open_end_f = start + gt + 1;
        let Some(close_rel) = content[open_end_f..].find("</f>") else {
            return Err(malformed(format!("{label}: unterminated formula")));
        };
        let formula = &content[open_end_f..open_end_f + close_rel];
        if formula.contains('!') {
            return Err(unsupported(format!(
                "{label}: formulas that reference another sheet or workbook are not supported when merging XLSX"
            )));
        }
        cursor = open_end_f + close_rel + 4;
    }
    Ok(())
}

#[derive(Clone)]
enum SheetRel {
    Hyperlink,
    Table { target: String },
}

fn parse_worksheet_rels(rels_text: &str, label: &str) -> OfficeResult<BTreeMap<String, SheetRel>> {
    if !rels_text.contains("<Relationships") {
        return Err(malformed(format!(
            "{label}: worksheet relationships have no root element"
        )));
    }
    let mut out = BTreeMap::new();
    for tag in self_closing_tags(rels_text, "<Relationship") {
        let attrs = tag_attrs(tag, "<Relationship");
        let id = attrs
            .get("Id")
            .cloned()
            .ok_or_else(|| malformed(format!("{label}: worksheet relationship has no Id")))?;
        let typ = attrs.get("Type").map(String::as_str).ok_or_else(|| {
            malformed(format!("{label}: worksheet relationship {id} has no Type"))
        })?;
        let external = attrs.get("TargetMode").map(String::as_str) == Some("External");
        if typ.ends_with("/hyperlink") && external {
            out.insert(id, SheetRel::Hyperlink);
        } else if typ.ends_with("/table") && !external {
            let target = attrs
                .get("Target")
                .map(|value| package_path(&unescape_xml(value), "xl/worksheets"))
                .ok_or_else(|| {
                    malformed(format!(
                        "{label}: worksheet relationship {id} has no Target"
                    ))
                })?;
            out.insert(id, SheetRel::Table { target });
        } else {
            return Err(unsupported(format!(
                "{label}: worksheet relationships other than external hyperlinks and tables (pictures, comments, printer settings) are not supported when merging XLSX"
            )));
        }
    }
    Ok(out)
}

fn rewrite_relationship_target(rels_xml: &str, rel_id: &str, new_target: &str) -> String {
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

fn table_rels_path(table_part: &str) -> Option<String> {
    let (dir, file) = table_part.rsplit_once('/')?;
    Some(format!("{dir}/_rels/{file}.rels"))
}

struct TableMerger {
    taken_names: BTreeSet<String>,
    next_id: u64,
    next_part: u64,
    parts: Vec<(String, Vec<u8>)>,
    overrides: Vec<String>,
}

impl TableMerger {
    fn from_package(parts: &[(String, Vec<u8>)]) -> OfficeResult<Self> {
        let mut taken_names = BTreeSet::new();
        let mut max_id = 0u64;
        let mut max_part = 0u64;
        for (name, bytes) in parts {
            let Some(number) = name
                .strip_prefix("xl/tables/table")
                .and_then(|rest| rest.strip_suffix(".xml"))
                .and_then(|digits| digits.parse::<u64>().ok())
            else {
                continue;
            };
            max_part = max_part.max(number);
            let xml = std::str::from_utf8(bytes)
                .map_err(|err| malformed(format!("{name} is not UTF-8: {err}")))?;
            let attrs = table_tag_attrs(xml, name)?;
            if let Some(id) = attrs.get("id").and_then(|value| value.parse::<u64>().ok()) {
                max_id = max_id.max(id);
            }
            for key in ["name", "displayName"] {
                if let Some(value) = attrs.get(key) {
                    taken_names.insert(unescape_xml(value).to_ascii_lowercase());
                }
            }
        }
        Ok(Self {
            taken_names,
            next_id: max_id + 1,
            next_part: max_part + 1,
            parts: Vec::new(),
            overrides: Vec::new(),
        })
    }

    fn unique_name(&mut self, raw: &str) -> String {
        if self.taken_names.insert(raw.to_ascii_lowercase()) {
            return raw.to_string();
        }
        let mut n = 2u64;
        loop {
            let suffix = format!("_{n}");
            let stem: String = raw.chars().take(255 - suffix.len()).collect();
            let candidate = format!("{stem}{suffix}");
            if self.taken_names.insert(candidate.to_ascii_lowercase()) {
                return candidate;
            }
            n += 1;
        }
    }

    fn import_source(
        &mut self,
        source: &[(String, Vec<u8>)],
        source_table: &str,
        label: &str,
    ) -> OfficeResult<String> {
        let bytes = part(source, source_table).ok_or_else(|| {
            malformed(format!(
                "{label}: table part {source_table:?} is missing from the package"
            ))
        })?;
        let table_xml = std::str::from_utf8(bytes)
            .map_err(|err| malformed(format!("{label}: {source_table} is not UTF-8: {err}")))?;
        if let Some(rels_path) = table_rels_path(source_table) {
            if let Some(rels_bytes) = part(source, &rels_path) {
                let rels_text = std::str::from_utf8(rels_bytes).map_err(|err| {
                    malformed(format!("{label}: {rels_path} is not UTF-8: {err}"))
                })?;
                if rels_text.contains("<Relationship") {
                    return Err(unsupported(format!(
                        "{label}: table relationships (query tables or custom XML) are not copied when merging XLSX"
                    )));
                }
            }
        }
        let attrs = table_tag_attrs(table_xml, source_table)?;
        let raw_name = attrs
            .get("name")
            .map(|value| unescape_xml(value))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| malformed(format!("{label}: table {source_table} has no name")))?;
        let raw_display = attrs
            .get("displayName")
            .map(|value| unescape_xml(value))
            .unwrap_or_else(|| raw_name.clone());
        let new_id = self.next_id;
        self.next_id += 1;
        let new_name = self.unique_name(&raw_name);
        let new_display = if raw_display.eq_ignore_ascii_case(&raw_name) {
            new_name.clone()
        } else {
            self.unique_name(&raw_display)
        };
        let start = table_open_start(table_xml, source_table)?;
        let tag_end = table_xml[start..]
            .find('>')
            .map(|offset| start + offset + 1)
            .ok_or_else(|| malformed(format!("{label}: unterminated <table> tag")))?;
        let open_tag = &table_xml[start..tag_end];
        let mut rewritten = replace_attribute(open_tag, "id", &new_id.to_string());
        rewritten = replace_attribute(&rewritten, "name", &escape_xml(&new_name));
        rewritten = replace_attribute(&rewritten, "displayName", &escape_xml(&new_display));
        let updated = format!(
            "{}{}{}",
            &table_xml[..start],
            rewritten,
            &table_xml[tag_end..]
        );
        let number = self.next_part;
        self.next_part += 1;
        let new_part = format!("xl/tables/table{number}.xml");
        self.parts.push((new_part.clone(), updated.into_bytes()));
        self.overrides.push(format!(
            r#"<Override PartName="/{new_part}" ContentType="{CT_TABLE}"/>"#
        ));
        Ok(new_part)
    }
}

fn table_open_start(xml: &str, label: &str) -> OfficeResult<usize> {
    let start = xml
        .find("<table")
        .ok_or_else(|| malformed(format!("{label}: table part has no <table> root")))?;
    let after = xml.as_bytes().get(start + "<table".len()).copied();
    if !matches!(
        after,
        Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
    ) {
        return Err(malformed(format!(
            "{label}: table part has no <table> root"
        )));
    }
    Ok(start)
}

fn table_tag_attrs(xml: &str, label: &str) -> OfficeResult<BTreeMap<String, String>> {
    let start = table_open_start(xml, label)?;
    let end_rel = xml[start..]
        .find('>')
        .ok_or_else(|| malformed(format!("{label}: unterminated <table> tag")))?;
    let open_tag = &xml[start..start + end_rel + 1];
    Ok(tag_attrs(open_tag, "<table"))
}

fn hyperlink_elements<'a>(xml: &'a str, label: &str) -> OfficeResult<Vec<&'a str>> {
    let Some(start) = xml.find("<hyperlinks") else {
        return Ok(Vec::new());
    };
    let Some(open_end_rel) = xml[start..].find('>') else {
        return Err(malformed(format!("{label}: unterminated <hyperlinks>")));
    };
    let open_end = start + open_end_rel + 1;
    if xml.as_bytes()[open_end - 2] == b'/' {
        return Ok(Vec::new());
    }
    let Some(close_rel) = xml[open_end..].find("</hyperlinks>") else {
        return Err(malformed(format!("{label}: unterminated <hyperlinks>")));
    };
    let close_start = open_end + close_rel;
    let block = &xml[open_end..close_start];
    let mut out = Vec::new();
    for tag in self_closing_tags(block, "<hyperlink") {
        out.push(tag);
    }
    Ok(out)
}

fn table_part_elements<'a>(xml: &'a str, label: &str) -> OfficeResult<Vec<&'a str>> {
    let Some(start) = xml.find("<tableParts") else {
        return Ok(Vec::new());
    };
    let Some(open_end_rel) = xml[start..].find('>') else {
        return Err(malformed(format!("{label}: unterminated <tableParts>")));
    };
    let open_end = start + open_end_rel + 1;
    if xml.as_bytes()[open_end - 2] == b'/' {
        return Ok(Vec::new());
    }
    let Some(close_rel) = xml[open_end..].find("</tableParts>") else {
        return Err(malformed(format!("{label}: unterminated <tableParts>")));
    };
    let block = &xml[open_end..open_end + close_rel];
    Ok(self_closing_tags(block, "<tablePart"))
}

fn validate_table_parts(
    xml: &str,
    sheet_rels: &BTreeMap<String, SheetRel>,
    label: &str,
) -> OfficeResult<()> {
    for tag in table_part_elements(xml, label)? {
        let attrs = tag_attrs(tag, "<tablePart");
        let id = attrs
            .get("r:id")
            .ok_or_else(|| malformed(format!("{label}: tablePart has no r:id")))?;
        match sheet_rels.get(id) {
            Some(SheetRel::Table { .. }) => {}
            Some(SheetRel::Hyperlink) => {
                return Err(malformed(format!(
                    "{label}: tablePart refers to relationship {id:?} which is not a table"
                )));
            }
            None => {
                return Err(malformed(format!(
                    "{label}: tablePart refers to missing relationship {id:?}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_hyperlinks(
    xml: &str,
    sheet_rels: &BTreeMap<String, SheetRel>,
    label: &str,
) -> OfficeResult<()> {
    for tag in hyperlink_elements(xml, label)? {
        let attrs = tag_attrs(tag, "<hyperlink");
        let r_id = attrs.get("r:id").map(String::as_str);
        let location = attrs.get("location").map(|value| unescape_xml(value));
        if let Some(location) = location.as_deref() {
            if r_id.is_some() {
                return Err(unsupported(format!(
                    "{label}: hyperlinks with both an external target and a location are not supported when merging XLSX"
                )));
            }
            if location.contains('!') {
                return Err(unsupported(format!(
                    "{label}: hyperlinks that jump to another sheet or workbook are not supported when merging XLSX"
                )));
            }
        }
        match r_id {
            Some(id) => match sheet_rels.get(id) {
                Some(SheetRel::Hyperlink) => {}
                Some(SheetRel::Table { .. }) => {
                    return Err(malformed(format!(
                        "{label}: hyperlink refers to relationship {id:?} which is not an external hyperlink"
                    )));
                }
                None => {
                    return Err(malformed(format!(
                        "{label}: hyperlink refers to missing relationship {id:?}"
                    )));
                }
            },
            None if location.is_none() => {
                return Err(malformed(format!(
                    "{label}: hyperlink has neither a relationship nor a location"
                )));
            }
            None => {}
        }
    }
    Ok(())
}

fn strip_element(xml: &str, element: &str, label: &str) -> OfficeResult<String> {
    let open = format!("<{element}");
    let close = format!("</{element}>");
    let mut out = xml.to_string();
    while let Some(start) = out.find(&open) {
        let after = out.as_bytes().get(start + open.len()).copied();
        if !matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/')
        ) {
            break;
        }
        let Some(open_end_rel) = out[start..].find('>') else {
            return Err(malformed(format!("{label}: unterminated {open}")));
        };
        let open_end = start + open_end_rel + 1;
        if out.as_bytes()[open_end - 2] == b'/' {
            out.replace_range(start..open_end, "");
            continue;
        }
        let Some(close_rel) = out[open_end..].find(&close) else {
            return Err(malformed(format!("{label}: unterminated {open}")));
        };
        let close_end = open_end + close_rel + close.len();
        out.replace_range(start..close_end, "");
    }
    Ok(out)
}

fn transform_worksheet(
    xml: &str,
    offset: usize,
    source_strings: &[String],
    style_map: Option<&[usize]>,
    sheet_rels: &BTreeMap<String, SheetRel>,
    label: &str,
) -> OfficeResult<(String, u64)> {
    for forbidden in [
        "<drawing",
        "<legacyDrawing",
        "<oleObjects",
        "<controls",
        "<webPublishItems",
        "<conditionalFormatting",
        "<dataValidations",
        "<extLst",
    ] {
        if xml.contains(forbidden) {
            return Err(unsupported(format!(
                "{label}: worksheet feature {forbidden}> is not copied when merging XLSX"
            )));
        }
    }
    validate_hyperlinks(xml, sheet_rels, label)?;
    validate_table_parts(xml, sheet_rels, label)?;
    let without_refs = strip_element(
        &strip_element(xml, "hyperlinks", label)?,
        "tableParts",
        label,
    )?;
    if without_refs.contains(" r:id=") {
        return Err(unsupported(format!(
            "{label}: worksheets with package relationships (pictures, comments, tables, printer settings) are not supported when merging XLSX"
        )));
    }
    let styled_rows = rewrite_tag_attribute(xml, "row", "s", style_map, label)?;
    let styled_cols = rewrite_tag_attribute(&styled_rows, "col", "style", style_map, label)?;
    let xml = styled_cols.as_str();

    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0usize;
    let mut shared_cells = 0u64;
    while let Some(rel) = xml[cursor..].find("<c") {
        let start = cursor + rel;
        let after = xml.as_bytes().get(start + 2).copied();
        if !matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/')
        ) {
            cursor = start + 2;
            continue;
        }
        let Some(gt) = xml[start..].find('>') else {
            return Err(malformed(format!("{label}: unterminated cell tag")));
        };
        let open_end = start + gt + 1;
        let open_tag = &xml[start..open_end];
        let attrs = tag_attrs(open_tag, "<c");
        let mut rewritten_open = open_tag.to_string();
        if let Some(raw) = attrs.get("s") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let index = trimmed
                    .parse::<usize>()
                    .map_err(|_| malformed(format!("{label}: invalid s style index {raw:?}")))?;
                match style_map {
                    Some(map) => {
                        let mapped = *map.get(index).ok_or_else(|| {
                            malformed(format!(
                                "{label}: style index {index} is outside {} entries",
                                map.len()
                            ))
                        })?;
                        rewritten_open = replace_attribute(open_tag, "s", &mapped.to_string());
                    }
                    None if index != 0 => {
                        return Err(unsupported(format!(
                            "{label}: styled cells are not supported without xl/styles.xml"
                        )))
                    }
                    None => {}
                }
            }
        }
        out.push_str(&xml[cursor..start]);
        if xml.as_bytes().get(open_end - 2) == Some(&b'/') {
            out.push_str(&rewritten_open);
            cursor = open_end;
            continue;
        }
        let Some(close_rel) = xml[open_end..].find("</c>") else {
            return Err(malformed(format!("{label}: unterminated cell")));
        };
        let close_start = open_end + close_rel;
        let cell_end = close_start + 4;
        let cell = &xml[start..cell_end];
        check_cell_features(cell, open_end - start, label)?;
        if attrs.get("t").map(String::as_str) != Some("s") {
            out.push_str(&rewritten_open);
            out.push_str(&xml[open_end..cell_end]);
            cursor = cell_end;
            continue;
        }
        if source_strings.is_empty() {
            return Err(malformed(format!(
                "{label}: worksheet uses shared strings but xl/sharedStrings.xml is missing"
            )));
        }
        let body = &xml[open_end..close_start];
        let v_start = body
            .find("<v")
            .ok_or_else(|| malformed(format!("{label}: shared-string cell has no value")))?;
        let v_gt = body[v_start..]
            .find('>')
            .map(|offset| v_start + offset + 1)
            .ok_or_else(|| malformed(format!("{label}: unterminated shared-string value")))?;
        let v_end = body[v_gt..]
            .find("</v>")
            .map(|offset| v_gt + offset)
            .ok_or_else(|| malformed(format!("{label}: unterminated shared-string value")))?;
        let raw_index = body[v_gt..v_end].trim();
        let index = raw_index.parse::<usize>().map_err(|_| {
            malformed(format!(
                "{label}: shared-string index {raw_index:?} is not a number"
            ))
        })?;
        if index >= source_strings.len() {
            return Err(malformed(format!(
                "{label}: shared-string index {index} is outside {} entries",
                source_strings.len()
            )));
        }
        let mapped = offset + index;
        out.push_str(&rewritten_open);
        out.push_str(&body[..v_gt]);
        out.push_str(&mapped.to_string());
        out.push_str(&body[v_end..]);
        out.push_str("</c>");
        shared_cells += 1;
        cursor = cell_end;
    }
    out.push_str(&xml[cursor..]);
    Ok((out, shared_cells))
}

fn source_workbook_has_defined_names(parts: &[(String, Vec<u8>)]) -> bool {
    let Some(bytes) = part(parts, "xl/workbook.xml") else {
        return false;
    };
    let Ok(xml) = std::str::from_utf8(bytes) else {
        return true;
    };
    let Some(start) = xml.find("<definedNames") else {
        return false;
    };
    let Some(end) = xml[start..].find("</definedNames>") else {
        return true;
    };
    !xml[start + "<definedNames".len()..start + end]
        .trim()
        .trim_end_matches('>')
        .is_empty()
}

fn reject_rich_workbook(parts: &[(String, Vec<u8>)], label: &str) -> OfficeResult<()> {
    if parts
        .iter()
        .any(|(name, _)| name.starts_with("xl/externalLinks/"))
    {
        return Err(unsupported(format!(
            "{label}: external workbook links are not supported when merging XLSX"
        )));
    }
    let workbook = text_part(parts, "xl/workbook.xml")?;
    if workbook.contains("<externalReferences") {
        return Err(unsupported(format!(
            "{label}: external workbook references are not supported when merging XLSX"
        )));
    }
    if source_workbook_has_defined_names(parts) {
        return Err(unsupported(format!(
            "{label}: defined names are not copied when merging XLSX"
        )));
    }
    Ok(())
}

fn insert_before(xml: &str, close: &str, fragment: &str, label: &str) -> OfficeResult<String> {
    let Some(end) = xml.rfind(close) else {
        return Err(malformed(format!("{label} is missing {close}")));
    };
    Ok(format!("{}{}{}", &xml[..end], fragment, &xml[end..]))
}

fn insert_sheet_tags(workbook: &str, tags: &str) -> OfficeResult<String> {
    let Some(start) = workbook.find("<sheets") else {
        return Err(malformed("xl/workbook.xml has no <sheets>"));
    };
    let Some(open_end) = workbook[start..].find('>').map(|offset| start + offset + 1) else {
        return Err(malformed("xl/workbook.xml has an unterminated <sheets>"));
    };
    let Some(end) = workbook[open_end..]
        .find("</sheets>")
        .map(|offset| open_end + offset)
    else {
        return Err(malformed("xl/workbook.xml has an unterminated <sheets>"));
    };
    Ok(format!("{}{}{}", &workbook[..end], tags, &workbook[end..]))
}

/// Merge two or more XLSX workbooks into `output`.
///
/// The first input is the base package. Each later workbook contributes its
/// worksheets in workbook order; colliding names get a numeric suffix and
/// shared strings are appended to the base table and remapped.
pub fn merge_xlsx(output: &Path, inputs: &[PathBuf]) -> OfficeResult<MergeSummary> {
    if inputs.len() < 2 {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "merge needs at least two input workbooks".to_string(),
        ));
    }
    if format_from_path(output)? != "xlsx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!(
                "merge_xlsx only writes .xlsx output, got {}",
                output.display()
            ),
        ));
    }
    let mut base = read_package(&inputs[0])?;
    let base_label = inputs[0].display().to_string();
    if format_from_path(&inputs[0])? != "xlsx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!(
                "merge_xlsx only accepts .xlsx inputs, got {}",
                inputs[0].display()
            ),
        ));
    }
    let base_sheets = workbook_sheets(&base, &base_label)?;
    let mut taken_names: BTreeSet<String> = base_sheets
        .iter()
        .map(|sheet| sheet.name.to_ascii_lowercase())
        .collect();
    let mut taken_rel_ids: BTreeSet<String> = BTreeSet::new();
    let base_rels = text_part(&base, "xl/_rels/workbook.xml.rels")?.to_string();
    for tag in self_closing_tags(&base_rels, "<Relationship") {
        if let Some(id) = tag_attrs(tag, "<Relationship").get("Id") {
            taken_rel_ids.insert(id.clone());
        }
    }
    let mut next_rel = max_numeric_suffix(taken_rel_ids.iter().cloned(), "rId") + 1;
    let mut next_sheet_id = base_sheets
        .iter()
        .map(|sheet| sheet.sheet_id)
        .max()
        .unwrap_or(0)
        + 1;
    let mut next_part = max_numeric_suffix(
        base.iter().filter_map(|(name, _)| {
            name.strip_prefix("xl/worksheets/sheet")
                .and_then(|rest| rest.strip_suffix(".xml"))
                .map(str::to_string)
        }),
        "",
    ) + 1;
    let mut shared = SharedStrings::from_package(&base)?;
    let mut styles = StyleMerger::from_package(&base)?;
    let mut tables = TableMerger::from_package(&base)?;
    let mut new_sheet_tags = String::new();
    let mut new_rels = String::new();
    let mut new_overrides: Vec<String> = Vec::new();
    let mut total_sheets = base_sheets.len();
    let mut added_sheets = 0usize;

    for input in &inputs[1..] {
        let label = input.display().to_string();
        if format_from_path(input)? != "xlsx" {
            return Err(OfficeError::new(
                CODE_OFFICE_FORMAT,
                format!("merge_xlsx only accepts .xlsx inputs, got {label}"),
            ));
        }
        let source = read_package(input)?;
        reject_rich_workbook(&source, &label)?;
        let sheets = workbook_sheets(&source, &label)?;
        total_sheets += sheets.len();
        if total_sheets > MAX_SHEETS {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!(
                    "merged workbook would have {total_sheets} sheets; maximum is {MAX_SHEETS}"
                ),
            ));
        }
        let source_strings: Vec<String> = if let Some(bytes) = part(&source, "xl/sharedStrings.xml")
        {
            let xml = std::str::from_utf8(bytes).map_err(|err| {
                malformed(format!("{label}: xl/sharedStrings.xml is not UTF-8: {err}"))
            })?;
            scan_elements(xml, "si")
                .into_iter()
                .map(str::to_string)
                .collect()
        } else {
            Vec::new()
        };
        let offset = shared.entries.len();
        let mut workbook_occurrences = 0u64;
        let mut style_map: Option<Vec<usize>> = None;
        for sheet in sheets {
            let worksheet_bytes = part(&source, &sheet.target).ok_or_else(|| {
                malformed(format!("{label}: missing worksheet part {}", sheet.target))
            })?;
            let worksheet = std::str::from_utf8(worksheet_bytes).map_err(|err| {
                malformed(format!("{label}: {} is not UTF-8: {err}", sheet.target))
            })?;
            let sheet_rel = sheet
                .target
                .replace("xl/worksheets/", "xl/worksheets/_rels/")
                + ".rels";
            let sheet_label = format!("{label} sheet {:?}", sheet.name);
            let mut sheet_rels_map = BTreeMap::new();
            let mut copied_sheet_rels: Option<String> = None;
            if let Some(rels_bytes) = part(&source, &sheet_rel) {
                let rels_text = std::str::from_utf8(rels_bytes).map_err(|err| {
                    malformed(format!("{label}: {sheet_rel} is not UTF-8: {err}"))
                })?;
                sheet_rels_map = parse_worksheet_rels(rels_text, &sheet_label)?;
                if rels_text.contains("<Relationship") {
                    copied_sheet_rels = Some(rels_text.to_string());
                }
            }
            if style_map.is_none() && worksheet_has_nonzero_style(worksheet, &sheet_label)? {
                style_map = Some(styles.import_source(&source, &label)?);
            }
            let (updated, occurrences) = transform_worksheet(
                worksheet,
                offset,
                &source_strings,
                style_map.as_deref(),
                &sheet_rels_map,
                &sheet_label,
            )?;
            if let Some(rels_xml) = copied_sheet_rels.as_mut() {
                for (rel_id, rel) in &sheet_rels_map {
                    if let SheetRel::Table { target } = rel {
                        let new_table = tables.import_source(&source, target, &sheet_label)?;
                        let relative = new_table.strip_prefix("xl/").unwrap_or(&new_table);
                        *rels_xml = rewrite_relationship_target(
                            rels_xml,
                            rel_id,
                            &format!("../{relative}"),
                        );
                    }
                }
            }
            workbook_occurrences += occurrences;
            let name = unique_sheet_name(&sheet.name, &mut taken_names);
            let r_id = next_relationship_id(&mut taken_rel_ids, &mut next_rel);
            let sheet_id = next_sheet_id;
            next_sheet_id += 1;
            let sheet_number = next_part;
            let part_name = format!("xl/worksheets/sheet{sheet_number}.xml");
            next_part += 1;
            base.push((part_name.clone(), updated.into_bytes()));
            if let Some(rels_xml) = copied_sheet_rels {
                base.push((
                    format!("xl/worksheets/_rels/sheet{sheet_number}.xml.rels"),
                    rels_xml.into_bytes(),
                ));
            }
            new_sheet_tags.push_str(&format!(
                r#"<sheet name="{}" sheetId="{sheet_id}" r:id="{r_id}"/>"#,
                escape_xml(&name)
            ));
            new_rels.push_str(&format!(
                r#"<Relationship Id="{r_id}" Type="{REL_WORKSHEET}" Target="worksheets/sheet{}.xml"/>"#,
                next_part - 1
            ));
            new_overrides.push(format!(
                r#"<Override PartName="/{part_name}" ContentType="{CT_WORKSHEET}"/>"#
            ));
            added_sheets += 1;
        }
        shared.append_source(source_strings, workbook_occurrences);
    }
    base.extend(tables.parts);
    new_overrides.extend(tables.overrides);
    let workbook = text_part(&base, "xl/workbook.xml")?.to_string();
    let workbook = insert_sheet_tags(&workbook, &new_sheet_tags)?;
    let mut rels = insert_before(
        &base_rels,
        "</Relationships>",
        &new_rels,
        "xl/_rels/workbook.xml.rels",
    )?;
    let mut render_overrides = new_overrides.clone();
    if let Some(styles_xml) = styles.render() {
        if !styles.had_part {
            let styles_rel = next_relationship_id(&mut taken_rel_ids, &mut next_rel);
            let fragment = format!(
                r#"<Relationship Id="{styles_rel}" Type="{REL_STYLES}" Target="styles.xml"/>"#
            );
            rels = insert_before(
                &rels,
                "</Relationships>",
                &fragment,
                "xl/_rels/workbook.xml.rels",
            )?;
            render_overrides.push(format!(
                r#"<Override PartName="/xl/styles.xml" ContentType="{CT_STYLES}"/>"#
            ));
        }
        set_part(&mut base, "xl/styles.xml", styles_xml.into_bytes());
    }
    if let Some(sst) = shared.render() {
        if !shared.had_part {
            let sst_rel = next_relationship_id(&mut taken_rel_ids, &mut next_rel);
            let fragment = format!(
                r#"<Relationship Id="{sst_rel}" Type="{REL_SHARED_STRINGS}" Target="sharedStrings.xml"/>"#
            );
            rels = insert_before(
                &rels,
                "</Relationships>",
                &fragment,
                "xl/_rels/workbook.xml.rels",
            )?;
            render_overrides.push(format!(
                r#"<Override PartName="/xl/sharedStrings.xml" ContentType="{CT_SHARED_STRINGS}"/>"#
            ));
        }
        set_part(&mut base, "xl/sharedStrings.xml", sst.into_bytes());
    }
    let content_types = text_part(&base, "[Content_Types].xml")?.to_string();
    let mut missing_overrides = String::new();
    for fragment in &render_overrides {
        let part_name = fragment
            .split("PartName=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or("");
        if !content_types.contains(&format!("PartName=\"{part_name}\"")) {
            missing_overrides.push_str(fragment);
        }
    }
    if !missing_overrides.is_empty() {
        let updated = insert_before(
            &content_types,
            "</Types>",
            &missing_overrides,
            "[Content_Types].xml",
        )?;
        set_part(&mut base, "[Content_Types].xml", updated.into_bytes());
    }
    set_part(&mut base, "xl/workbook.xml", workbook.into_bytes());
    set_part(&mut base, "xl/_rels/workbook.xml.rels", rels.into_bytes());
    super::write_zip_bytes(output, base)?;
    let bytes = fs::metadata(output)
        .map_err(|err| OfficeError::new(super::CODE_OFFICE_IO, format!("metadata: {err}")))?
        .len();
    Ok(MergeSummary {
        path: output.display().to_string(),
        format: "xlsx".to_string(),
        bytes,
        inputs: inputs.len(),
        paragraphs: 0,
        tables: 0,
        sheets: Some(base_sheets.len() + added_sheets),
        slides: None,
    })
}

fn set_part(parts: &mut Vec<(String, Vec<u8>)>, name: &str, bytes: Vec<u8>) {
    if let Some((_, existing)) = parts.iter_mut().find(|(entry, _)| entry == name) {
        *existing = bytes;
    } else {
        parts.push((name.to_string(), bytes));
    }
}
