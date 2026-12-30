use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::{
    merge_xlsx, read, write, write_zip_bytes, WriteSpec, CODE_OFFICE_FORMAT,
    CODE_OFFICE_UNSUPPORTED,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_path(tag: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "office-xlsx-merge-{tag}-{}-{}.{ext}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn workbook(tag: &str, spec: serde_json::Value) -> PathBuf {
    let path = temp_path(tag, "xlsx");
    let spec: WriteSpec = serde_json::from_value(spec).expect("xlsx spec");
    write(&path, &spec).expect("write workbook");
    path
}

fn shared_workbook(tag: &str, sheet_name: &str, strings: &[&str], cells: &str) -> PathBuf {
    let path = temp_path(tag, "xlsx");
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{sheet_name}" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">{cells}</row></sheetData></worksheet>"#
    );
    let entries: String = strings
        .iter()
        .map(|text| format!(r#"<si><t>{text}</t></si>"#))
        .collect();
    let sst = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{}" uniqueCount="{}">{entries}</sst>"#,
        strings.len(),
        strings.len()
    );
    write_zip_bytes(
        &path,
        vec![
            (
                "[Content_Types].xml".to_string(),
                content_types.as_bytes().to_vec(),
            ),
            ("_rels/.rels".to_string(), root_rels.as_bytes().to_vec()),
            ("xl/workbook.xml".to_string(), workbook.into_bytes()),
            (
                "xl/_rels/workbook.xml.rels".to_string(),
                rels.as_bytes().to_vec(),
            ),
            ("xl/worksheets/sheet1.xml".to_string(), sheet.into_bytes()),
            ("xl/sharedStrings.xml".to_string(), sst.into_bytes()),
        ],
    )
    .expect("write shared workbook");
    path
}

#[test]
fn merge_xlsx_appends_sheets_renames_collisions_and_keeps_values() {
    let base = workbook(
        "base",
        json!({
            "format": "xlsx",
            "sheets": [{"name": "Data", "header": true, "rows": [["Item"], ["Base"]]}]
        }),
    );
    let appendix = workbook(
        "appendix",
        json!({
            "format": "xlsx",
            "sheets": [
                {"name": "Data", "rows": [["Item", "Value"], ["Extra", 42, true, "=SUM(1,2)"]]},
                {"name": "Notes", "rows": [["text"]]}
            ]
        }),
    );
    let output = temp_path("combined", "xlsx");
    let summary = merge_xlsx(&output, &[base.clone(), appendix.clone()]).expect("merge xlsx");
    assert_eq!(summary.format, "xlsx");
    assert_eq!(summary.inputs, 2);
    assert_eq!(summary.sheets, Some(3));
    let merged = read(&output).expect("read merged");
    let names: Vec<&str> = merged
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Data", "Data (2)", "Notes"]);
    assert_eq!(merged.sheets[0].rows, vec![vec!["Item"], vec!["Base"]]);
    assert_eq!(
        merged.sheets[1].rows,
        vec![
            vec!["Item", "Value"],
            vec!["Extra", "42", "true", "=SUM(1,2)"]
        ]
    );
    assert_eq!(merged.sheets[2].rows, vec![vec!["text"]]);
    let _ = fs::remove_file(&base);
    let _ = fs::remove_file(&appendix);
    let _ = fs::remove_file(&output);
}

#[test]
fn merge_xlsx_remaps_shared_strings_into_the_base_table() {
    let base = shared_workbook(
        "shared-base",
        "S",
        &["Zero"],
        r#"<c r="A1" t="s"><v>0</v></c>"#,
    );
    let appendix = shared_workbook(
        "shared-appendix",
        "S",
        &["One", "Two"],
        r#"<c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c>"#,
    );
    let output = temp_path("shared-out", "xlsx");
    merge_xlsx(&output, &[base.clone(), appendix.clone()]).expect("merge shared strings");
    let merged = read(&output).expect("read merged");
    assert_eq!(merged.sheets.len(), 2);
    assert_eq!(merged.sheets[0].name, "S");
    assert_eq!(merged.sheets[1].name, "S (2)");
    assert_eq!(merged.sheets[0].rows, vec![vec!["Zero"]]);
    assert_eq!(merged.sheets[1].rows, vec![vec!["One", "Two"]]);
    let parts = super::ops::read_package(&output).expect("package");
    let sst = parts
        .iter()
        .find(|(name, _)| name == "xl/sharedStrings.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("shared strings part");
    assert!(sst.contains(r#"count="3""#), "{sst}");
    assert!(sst.contains(r#"uniqueCount="3""#), "{sst}");
    assert!(
        sst.contains("<si><t>One</t></si><si><t>Two</t></si>"),
        "{sst}"
    );
    let _ = fs::remove_file(&base);
    let _ = fs::remove_file(&appendix);
    let _ = fs::remove_file(&output);
}

#[test]
fn merge_xlsx_creates_a_shared_string_table_when_the_base_has_none() {
    let base = workbook(
        "no-sst-base",
        json!({"format": "xlsx", "sheets": [{"name": "Inline", "rows": [["plain"]]}]}),
    );
    let appendix = shared_workbook(
        "sst-only-appendix",
        "Shared",
        &["Added"],
        r#"<c r="A1" t="s"><v>0</v></c>"#,
    );
    let output = temp_path("no-sst-out", "xlsx");
    merge_xlsx(&output, &[base.clone(), appendix.clone()]).expect("merge shared into inline base");
    let merged = read(&output).expect("read merged");
    assert_eq!(merged.sheets.len(), 2);
    assert_eq!(merged.sheets[1].rows, vec![vec!["Added"]]);
    let parts = super::ops::read_package(&output).expect("package");
    let rels = parts
        .iter()
        .find(|(name, _)| name == "xl/_rels/workbook.xml.rels")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("workbook rels");
    assert!(rels.contains("relationships/sharedStrings"), "{rels}");
    let content_types = parts
        .iter()
        .find(|(name, _)| name == "[Content_Types].xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("content types");
    assert!(
        content_types.contains(r#"PartName="/xl/sharedStrings.xml""#),
        "{content_types}"
    );
    let _ = fs::remove_file(&base);
    let _ = fs::remove_file(&appendix);
    let _ = fs::remove_file(&output);
}

#[test]
fn merge_xlsx_refuses_styled_rich_or_cross_sheet_inputs_without_writing() {
    let base = workbook(
        "guard-base",
        json!({"format": "xlsx", "sheets": [{"name": "Base", "rows": [["a"]]}]}),
    );
    let styled = workbook(
        "guard-styled",
        json!({
            "format": "xlsx",
            "sheets": [{"name": "Styled", "header": true, "rows": [["h"], ["v"]]}]
        }),
    );
    let output = temp_path("guard-out", "xlsx");
    let error = merge_xlsx(&output, &[base.clone(), styled.clone()]).expect_err("styled sheet");
    assert_eq!(error.code(), CODE_OFFICE_UNSUPPORTED, "{error}");
    assert!(error.to_string().contains("styled cells"), "{error}");
    assert!(!output.exists(), "a refused merge must not create output");

    let rich = shared_workbook(
        "guard-rich",
        "Rich",
        &["x"],
        r#"<c r="A1" t="inlineStr"><is><t>x</t></is></c><drawing r:id="rId1"/>"#,
    );
    let error = merge_xlsx(&output, &[base.clone(), rich.clone()]).expect_err("drawing");
    assert_eq!(error.code(), CODE_OFFICE_UNSUPPORTED, "{error}");
    assert!(error.to_string().contains("<drawing"), "{error}");
    assert!(!output.exists());

    let cross = shared_workbook(
        "guard-cross",
        "Cross",
        &["x"],
        r#"<c r="A1"><f>Other!A1</f></c>"#,
    );
    let error =
        merge_xlsx(&output, &[base.clone(), cross.clone()]).expect_err("cross-sheet formula");
    assert_eq!(error.code(), CODE_OFFICE_UNSUPPORTED, "{error}");
    assert!(error.to_string().contains("another sheet"), "{error}");

    let not_xlsx = temp_path("guard-docx", "docx");
    let error = merge_xlsx(&not_xlsx, &[base.clone(), styled.clone()]).expect_err("bad output");
    assert_eq!(error.code(), CODE_OFFICE_FORMAT, "{error}");
    for path in [base, styled, rich, cross] {
        let _ = fs::remove_file(path);
    }
}
