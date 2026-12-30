//! Merge XLSX workbooks by appending sheets from later workbooks.
//!
//! The first workbook is the base package: every part it carries (styles,
//! themes, drawings, existing sheets) is kept byte for byte. Later workbooks
//! contribute their worksheet parts in workbook order. Their cells are copied
//! as-is except that shared-string indices are appended to the base shared
//! string table and remapped, and sheet names/IDs/relationship IDs are made
//! unique. Worksheets that depend on parts not copied into the base (drawings,
//! tables, comments, hyperlinks, validations, external links) or on non-default
//! styles are refused with `office_unsupported` before any output is written.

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
const CT_WORKSHEET: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
const CT_SHARED_STRINGS: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml";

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

fn transform_worksheet(
    xml: &str,
    offset: usize,
    source_strings: &[String],
    label: &str,
) -> OfficeResult<(String, u64)> {
    for forbidden in [
        "<drawing",
        "<legacyDrawing",
        "<tableParts",
        "<oleObjects",
        "<controls",
        "<webPublishItems",
        "<hyperlinks",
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
    if xml.contains(" r:id=") {
        return Err(unsupported(format!(
            "{label}: worksheets with package relationships (pictures, comments, tables, printer settings) are not supported when merging XLSX"
        )));
    }
    for tag in self_closing_tags(xml, "<row") {
        let attrs = tag_attrs(tag, "<row");
        if attrs.get("s").is_some_and(|value| value.trim() != "0") {
            return Err(unsupported(format!(
                "{label}: styled rows are not supported when merging XLSX"
            )));
        }
    }
    for tag in self_closing_tags(xml, "<col") {
        let attrs = tag_attrs(tag, "<col");
        if attrs.get("style").is_some_and(|value| value.trim() != "0") {
            return Err(unsupported(format!(
                "{label}: styled columns are not supported when merging XLSX"
            )));
        }
    }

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
        if attrs.get("s").is_some_and(|value| value.trim() != "0") {
            return Err(unsupported(format!(
                "{label}: styled cells are not supported when merging XLSX"
            )));
        }
        out.push_str(&xml[cursor..start]);
        if xml.as_bytes().get(open_end - 2) == Some(&b'/') {
            out.push_str(open_tag);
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
            out.push_str(cell);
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
        out.push_str(&xml[start..open_end]);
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
            if let Some(rels_bytes) = part(&source, &sheet_rel) {
                if let Ok(rels_text) = std::str::from_utf8(rels_bytes) {
                    if rels_text.contains("<Relationship") {
                        return Err(unsupported(format!(
                            "{label}: worksheet {:?} has relationships (pictures, comments, hyperlinks or tables) that are not supported when merging XLSX",
                            sheet.name
                        )));
                    }
                }
            }
            let sheet_label = format!("{label} sheet {:?}", sheet.name);
            let (updated, occurrences) =
                transform_worksheet(worksheet, offset, &source_strings, &sheet_label)?;
            workbook_occurrences += occurrences;
            let name = unique_sheet_name(&sheet.name, &mut taken_names);
            let r_id = next_relationship_id(&mut taken_rel_ids, &mut next_rel);
            let sheet_id = next_sheet_id;
            next_sheet_id += 1;
            let part_name = format!("xl/worksheets/sheet{next_part}.xml");
            next_part += 1;
            base.push((part_name.clone(), updated.into_bytes()));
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
    let workbook = text_part(&base, "xl/workbook.xml")?.to_string();
    let workbook = insert_sheet_tags(&workbook, &new_sheet_tags)?;
    let mut rels = insert_before(
        &base_rels,
        "</Relationships>",
        &new_rels,
        "xl/_rels/workbook.xml.rels",
    )?;
    let mut render_overrides = new_overrides.clone();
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
