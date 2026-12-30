//! Split an XLSX into smaller workbooks by workbook sheet order.
//!
//! Every output keeps a full copy of the input package with only
//! `xl/workbook.xml`'s `<sheets>` list rewritten to the selected sheet entries.
//! The remaining sheet parts, shared strings, styles, themes and media stay
//! byte-for-byte so each output still opens as a complete workbook.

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

fn parse_sheet_tags(parts: &[(String, Vec<u8>)]) -> OfficeResult<Vec<String>> {
    let part = |name: &str| -> OfficeResult<&[u8]> {
        parts
            .iter()
            .find(|(part, _)| part == name)
            .map(|(_, bytes)| bytes.as_slice())
            .ok_or_else(|| {
                OfficeError::new(CODE_OFFICE_MALFORMED, format!("package is missing {name}"))
            })
    };
    let rels = std::str::from_utf8(part("xl/_rels/workbook.xml.rels")?)
        .map_err(|err| OfficeError::new(CODE_OFFICE_MALFORMED, format!("workbook rels: {err}")))?;
    let mut targets = BTreeMap::new();
    for tag in self_closing_tags(rels, "<Relationship") {
        let attrs = tag_attrs(tag, "<Relationship");
        let is_sheet = attrs
            .get("Type")
            .is_none_or(|kind| kind.ends_with("/worksheet"));
        if !is_sheet {
            continue;
        }
        if let (Some(id), Some(target)) = (attrs.get("Id"), attrs.get("Target")) {
            targets.insert(id.clone(), package_path(target, "xl"));
        }
    }
    let workbook = std::str::from_utf8(part("xl/workbook.xml")?)
        .map_err(|err| OfficeError::new(CODE_OFFICE_MALFORMED, format!("workbook: {err}")))?;
    let start_tag = "<sheets>";
    let end_tag = "</sheets>";
    let Some(start) = workbook.find(start_tag) else {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            "xl/workbook.xml has no <sheets>".to_string(),
        ));
    };
    let body_start = start + start_tag.len();
    let Some(end) = workbook[body_start..].find(end_tag) else {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            "xl/workbook.xml has an unterminated <sheets>".to_string(),
        ));
    };
    let mut sheets = Vec::new();
    for tag in self_closing_tags(&workbook[body_start..body_start + end], "<sheet ") {
        let attrs = tag_attrs(tag, "<sheet");
        let Some(rid) = attrs.get("r:id") else {
            return Err(OfficeError::new(
                CODE_OFFICE_MALFORMED,
                "sheet entry has no r:id".to_string(),
            ));
        };
        if !targets.contains_key(rid) {
            return Err(OfficeError::new(
                CODE_OFFICE_MALFORMED,
                format!("sheet {rid} has no worksheet relationship"),
            ));
        }
        sheets.push(tag.to_string());
    }
    if sheets.is_empty() {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            "xl/workbook.xml lists no sheets".to_string(),
        ));
    }
    Ok(sheets)
}

fn replace_sheet_list(workbook: &str, tags: &[String]) -> String {
    let start_tag = "<sheets>";
    let end_tag = "</sheets>";
    let Some(start) = workbook.find(start_tag) else {
        return workbook.to_string();
    };
    let body_start = start + start_tag.len();
    let Some(end_offset) = workbook[body_start..].find(end_tag) else {
        return workbook.to_string();
    };
    let end = body_start + end_offset;
    format!(
        "{}{}{}",
        &workbook[..body_start],
        tags.join(""),
        &workbook[end..]
    )
}

/// Split an XLSX into `stem-01.xlsx`, `stem-02.xlsx`, ... in `into`, each
/// holding `sheets_per_part` worksheets in workbook order.
pub fn split_xlsx(
    input: &Path,
    into: &Path,
    sheets_per_part: usize,
    overwrite: bool,
) -> OfficeResult<SplitSummary> {
    if format_from_path(input)? != "xlsx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!("split only supports .xlsx input, got {}", input.display()),
        ));
    }
    if sheets_per_part == 0 {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "split sheet count must be at least 1".to_string(),
        ));
    }
    let parts = read_package(input)?;
    let sheets = parse_sheet_tags(&parts)?;
    if sheets.len() <= sheets_per_part {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!(
                "workbook has {} sheet(s); blocks {sheets_per_part} leaves a single part",
                sheets.len()
            ),
        ));
    }
    let groups: Vec<&[String]> = sheets.chunks(sheets_per_part).collect();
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
        .unwrap_or("workbook");
    let width = groups.len().to_string().len().max(2);
    let targets: Vec<PathBuf> = (0..groups.len())
        .map(|index| into.join(format!("{stem}-{:0width$}.xlsx", index + 1, width = width)))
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

    let workbook = parts
        .iter()
        .find(|(name, _)| name == "xl/workbook.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .unwrap_or_default();
    let mut split_parts = Vec::with_capacity(groups.len());
    for (index, group) in groups.iter().enumerate() {
        let workbook = replace_sheet_list(&workbook, group);
        let files: Vec<(String, Vec<u8>)> = parts
            .iter()
            .map(|(name, bytes)| {
                if name == "xl/workbook.xml" {
                    (name.clone(), workbook.as_bytes().to_vec())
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
            slides: 0,
            sheets: summary.sheets.len(),
        });
    }
    Ok(SplitSummary {
        path: input.display().to_string(),
        format: "xlsx".to_string(),
        by: "sheets".to_string(),
        parts: split_parts,
    })
}
