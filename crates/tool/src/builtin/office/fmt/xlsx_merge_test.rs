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

fn styled_workbook(tag: &str, sheet_body: &str, styles: &str) -> PathBuf {
    let path = temp_path(tag, "xlsx");
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let workbook = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Styled" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{sheet_body}</worksheet>"#
    );
    write_zip_bytes(
        &path,
        vec![
            (
                "[Content_Types].xml".to_string(),
                content_types.as_bytes().to_vec(),
            ),
            ("_rels/.rels".to_string(), root_rels.as_bytes().to_vec()),
            ("xl/workbook.xml".to_string(), workbook.as_bytes().to_vec()),
            (
                "xl/_rels/workbook.xml.rels".to_string(),
                rels.as_bytes().to_vec(),
            ),
            ("xl/worksheets/sheet1.xml".to_string(), sheet.into_bytes()),
            ("xl/styles.xml".to_string(), styles.as_bytes().to_vec()),
        ],
    )
    .expect("write styled workbook");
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
fn merge_xlsx_imports_styles_and_remaps_cell_references() {
    let base = workbook(
        "styles-base",
        json!({
            "format": "xlsx",
            "sheets": [{"name": "Base", "header": true, "rows": [["Head"], ["v"]]}]
        }),
    );
    let styled = workbook(
        "styles-appendix",
        json!({
            "format": "xlsx",
            "sheets": [{
                "name": "Styled",
                "header": true,
                "widths": [12.0],
                "numberFormats": ["", "0.00"],
                "rows": [["h", "v"], ["x", 1.5]]
            }]
        }),
    );
    let output = temp_path("styles-out", "xlsx");
    let summary = merge_xlsx(&output, &[base.clone(), styled.clone()]).expect("merge styled");
    assert_eq!(summary.sheets, Some(2));
    let merged = read(&output).expect("read merged");
    assert_eq!(merged.sheets.len(), 2);
    assert_eq!(
        merged.sheets[1].rows,
        vec![vec!["h", "v"], vec!["x", "1.5"]]
    );
    let parts = super::ops::read_package(&output).expect("package");
    let styles = parts
        .iter()
        .find(|(name, _)| name == "xl/styles.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("styles part");
    assert!(styles.contains(r#"<fonts count="4">"#), "{styles}");
    assert!(styles.contains(r#"formatCode="0.00""#), "{styles}");
    assert!(styles.contains(r#"fontId="3""#), "{styles}");
    let sheet2 = parts
        .iter()
        .find(|(name, _)| name == "xl/worksheets/sheet2.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("appended sheet");
    assert!(sheet2.contains(r#"s="3""#), "{sheet2}");
    assert!(sheet2.contains(r#"s="4""#), "{sheet2}");
    let styles_source = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#;
    let row_col = styled_workbook(
        "rowcol-styled",
        r#"<cols><col min="1" max="1" width="12" style="1"/></cols><sheetData><row r="1" s="1"><c r="A1" s="1"><v>7</v></c></row></sheetData>"#,
        styles_source,
    );
    let row_col_out = temp_path("rowcol-out", "xlsx");
    merge_xlsx(&row_col_out, &[base.clone(), row_col.clone()]).expect("merge row/col styles");
    let row_col_parts = super::ops::read_package(&row_col_out).expect("rowcol package");
    let row_col_sheet = row_col_parts
        .iter()
        .find(|(name, _)| name == "xl/worksheets/sheet2.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("rowcol sheet");
    assert!(row_col_sheet.contains(r#"style="3""#), "{row_col_sheet}");
    assert!(row_col_sheet.contains(r#"s="3""#), "{row_col_sheet}");
    let themed_styles = styles_source.replace(
        r#"<font><sz val="11"/><name val="Calibri"/></font>"#,
        r#"<font><sz val="11"/><color theme="1"/><name val="Calibri"/></font>"#,
    );
    let themed = styled_workbook(
        "themed-styled",
        r#"<sheetData><row r="1"><c r="A1" s="1"><v>1</v></c></row></sheetData>"#,
        &themed_styles,
    );
    let themed_out = temp_path("themed-out", "xlsx");
    let error = merge_xlsx(&themed_out, &[base.clone(), themed.clone()]).expect_err("theme");
    assert_eq!(error.code(), CODE_OFFICE_UNSUPPORTED, "{error}");
    assert!(error.to_string().contains("theme"), "{error}");
    assert!(!themed_out.exists());
    for path in [&base, &styled, &output, &row_col, &row_col_out, &themed] {
        let _ = fs::remove_file(path);
    }
}

fn hyperlink_workbook(
    tag: &str,
    sheet_name: &str,
    sheet_body: &str,
    sheet_rels: Option<&str>,
) -> PathBuf {
    let path = temp_path(tag, "xlsx");
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{sheet_name}" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{sheet_body}</worksheet>"#
    );
    let mut parts = vec![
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
    ];
    if let Some(rels) = sheet_rels {
        parts.push((
            "xl/worksheets/_rels/sheet1.xml.rels".to_string(),
            rels.as_bytes().to_vec(),
        ));
    }
    write_zip_bytes(&path, parts).expect("write hyperlink workbook");
    path
}

#[test]
fn merge_xlsx_copies_external_hyperlinks_and_rejects_cross_sheet_links() {
    let base = workbook(
        "link-base",
        json!({"format": "xlsx", "sheets": [{"name": "Base", "rows": [["a"]]}]}),
    );
    let appendix = hyperlink_workbook(
        "link-appendix",
        "Links",
        r#"<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Site</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Mail</t></is></c></row><row r="3"><c r="A3" t="inlineStr"><is><t>Jump</t></is></c></row></sheetData><hyperlinks><hyperlink ref="A1" r:id="rId1" tooltip="Open"/><hyperlink ref="A2" r:id="rId2"/><hyperlink ref="A3" location="A1" display="Back"/></hyperlinks>"#,
        Some(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/a?x=1&amp;y=2" TargetMode="External"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="mailto:someone@example.com" TargetMode="External"/></Relationships>"#,
        ),
    );
    let output = temp_path("link-out", "xlsx");
    merge_xlsx(&output, &[base.clone(), appendix.clone()]).expect("merge hyperlinks");
    let merged = read(&output).expect("read merged");
    assert_eq!(merged.sheets.len(), 2);
    assert_eq!(
        merged.sheets[1].rows,
        vec![vec!["Site"], vec!["Mail"], vec!["Jump"]]
    );
    let parts = super::ops::read_package(&output).expect("package");
    let sheet = parts
        .iter()
        .find(|(name, _)| name == "xl/worksheets/sheet2.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("appended sheet");
    assert!(
        sheet.contains(r#"<hyperlink ref="A1" r:id="rId1" tooltip="Open"/>"#),
        "{sheet}"
    );
    assert!(
        sheet.contains(r#"<hyperlink ref="A3" location="A1" display="Back"/>"#),
        "{sheet}"
    );
    let rels = parts
        .iter()
        .find(|(name, _)| name == "xl/worksheets/_rels/sheet2.xml.rels")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("appended sheet rels");
    assert!(
        rels.contains(r#"Target="https://example.com/a?x=1&amp;y=2""#),
        "{rels}"
    );
    assert!(
        rels.contains(r#"Target="mailto:someone@example.com""#),
        "{rels}"
    );
    assert_eq!(
        rels.matches(r#"TargetMode="External""#).count(),
        2,
        "{rels}"
    );

    let cross = hyperlink_workbook(
        "link-cross",
        "Cross",
        r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData><hyperlinks><hyperlink ref="A1" location="Other!A1"/></hyperlinks>"#,
        None,
    );
    let cross_out = temp_path("link-cross-out", "xlsx");
    let error = merge_xlsx(&cross_out, &[base.clone(), cross.clone()]).expect_err("cross link");
    assert_eq!(error.code(), CODE_OFFICE_UNSUPPORTED, "{error}");
    assert!(error.to_string().contains("another sheet"), "{error}");
    assert!(!cross_out.exists());

    let rich = hyperlink_workbook(
        "link-rich",
        "Rich",
        r#"<sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData><drawing r:id="rId1"/>"#,
        Some(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing" Target="../drawings/drawing1.xml"/></Relationships>"#,
        ),
    );
    let rich_out = temp_path("link-rich-out", "xlsx");
    let error = merge_xlsx(&rich_out, &[base.clone(), rich.clone()]).expect_err("drawing rel");
    assert_eq!(error.code(), CODE_OFFICE_UNSUPPORTED, "{error}");
    assert!(error.to_string().contains("external hyperlinks"), "{error}");
    assert!(!rich_out.exists());
    for path in [&base, &appendix, &output, &cross, &rich] {
        let _ = fs::remove_file(path);
    }
}

fn table_workbook(
    tag: &str,
    sheet_name: &str,
    table_name: &str,
    table_rels: Option<&str>,
) -> PathBuf {
    let path = temp_path(tag, "xlsx");
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/tables/table1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{sheet_name}" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Value</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>x</t></is></c><c r="B2"><v>1</v></c></row></sheetData><tableParts count="1"><tablePart r:id="rId1"/></tableParts></worksheet>"#;
    let sheet_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/></Relationships>"#;
    let table = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="{table_name}" displayName="{table_name}" ref="A1:B2" totalsRowShown="0"><autoFilter ref="A1:B2"/><tableColumns count="2"><tableColumn id="1" name="Item"/><tableColumn id="2" name="Value"/></tableColumns><tableStyleInfo name="TableStyleMedium2" showFirstColumn="0" showLastColumn="0" showRowStripes="1" showColumnStripes="0"/></table>"#
    );
    let mut parts = vec![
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
        (
            "xl/worksheets/sheet1.xml".to_string(),
            sheet.as_bytes().to_vec(),
        ),
        (
            "xl/worksheets/_rels/sheet1.xml.rels".to_string(),
            sheet_rels.as_bytes().to_vec(),
        ),
        ("xl/tables/table1.xml".to_string(), table.into_bytes()),
    ];
    if let Some(rels) = table_rels {
        parts.push((
            "xl/tables/_rels/table1.xml.rels".to_string(),
            rels.as_bytes().to_vec(),
        ));
    }
    write_zip_bytes(&path, parts).expect("write table workbook");
    path
}

#[test]
fn merge_xlsx_imports_tables_with_fresh_ids_and_names() {
    let base = table_workbook("table-base", "Base", "Sales", None);
    let appendix = table_workbook("table-appendix", "Data", "Sales", None);
    let output = temp_path("table-out", "xlsx");
    merge_xlsx(&output, &[base.clone(), appendix.clone()]).expect("merge tables");
    let merged = read(&output).expect("read merged");
    assert_eq!(merged.sheets.len(), 2);
    assert_eq!(merged.sheets[0].name, "Base");
    assert_eq!(merged.sheets[1].name, "Data");
    assert_eq!(
        merged.sheets[1].rows,
        vec![vec!["Item", "Value"], vec!["x", "1"]]
    );
    let parts = super::ops::read_package(&output).expect("package");
    let table1 = parts
        .iter()
        .find(|(name, _)| name == "xl/tables/table1.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("base table");
    assert!(table1.contains(r#"name="Sales""#), "{table1}");
    let table2 = parts
        .iter()
        .find(|(name, _)| name == "xl/tables/table2.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("appended table");
    assert!(table2.contains(r#"id="2""#), "{table2}");
    assert!(table2.contains(r#"name="Sales_2""#), "{table2}");
    assert!(table2.contains(r#"displayName="Sales_2""#), "{table2}");
    let sheet = parts
        .iter()
        .find(|(name, _)| name == "xl/worksheets/sheet2.xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("appended sheet");
    assert!(
        sheet.contains(r#"<tableParts count="1"><tablePart r:id="rId1"/></tableParts>"#),
        "{sheet}"
    );
    let rels = parts
        .iter()
        .find(|(name, _)| name == "xl/worksheets/_rels/sheet2.xml.rels")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("appended sheet rels");
    assert!(rels.contains(r#"Target="../tables/table2.xml""#), "{rels}");
    let content_types = parts
        .iter()
        .find(|(name, _)| name == "[Content_Types].xml")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("content types");
    assert!(
        content_types.contains(r#"PartName="/xl/tables/table2.xml""#),
        "{content_types}"
    );

    let query_source = table_workbook(
        "table-query",
        "Query",
        "QueryTable",
        Some(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/queryTable" Target="queryTable1.xml"/></Relationships>"#,
        ),
    );
    let query_out = temp_path("table-query-out", "xlsx");
    let error =
        merge_xlsx(&query_out, &[base.clone(), query_source.clone()]).expect_err("query table");
    assert_eq!(error.code(), CODE_OFFICE_UNSUPPORTED, "{error}");
    assert!(error.to_string().contains("table relationships"), "{error}");
    assert!(!query_out.exists());
    for path in [&base, &appendix, &output, &query_source] {
        let _ = fs::remove_file(path);
    }
}

#[test]
fn merge_xlsx_refuses_rich_or_cross_sheet_inputs_without_writing() {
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
