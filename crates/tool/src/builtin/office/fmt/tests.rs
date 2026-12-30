use super::*;
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_path(ext: &str) -> std::path::PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("agent-office-{stamp}.{ext}"))
}

fn slide(text: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    )
}

#[test]
fn a_docx_spec_cannot_silently_ignore_top_level_paragraphs() {
    let text = r#"{"format":"docx","paragraphs":["hello"],"tables":[{"rows":[["a"]]}]}"#;
    let error = serde_json::from_str::<WriteSpec>(text).expect_err("unknown fields");
    let message = error.to_string();
    assert!(message.contains("unknown field"), "{message}");
    assert!(message.contains("paragraphs"), "{message}");
}

#[test]
fn an_empty_spec_is_refused_before_it_writes_an_empty_file() {
    let path = temp_path("docx");
    let spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        sheets: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    let error = write(&path, &spec).expect_err("nothing to write");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(error.to_string().contains("at least one block"), "{error}");
    assert!(!path.exists(), "a refused write must not create a file");
}

#[test]
fn docx_round_trips_paragraphs_and_tables() {
    let path = temp_path("docx");
    let spec = WriteSpec {
        format: None,
        blocks: vec![
            Block::Heading {
                text: "Quarterly report".into(),
                level: 1,
            },
            Block::Paragraph {
                text: "First line & <tag>".into(),
                style: None,
            },
            Block::Table {
                rows: vec![
                    vec!["region".into(), "total".into()],
                    vec!["north".into(), "1250".into()],
                ],
            },
        ],
        sheets: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    write(&path, &spec).unwrap();
    let summary = read(&path).unwrap();
    assert_eq!(summary.format, "docx");
    assert_eq!(
        summary.paragraphs,
        vec!["Quarterly report", "First line & <tag>"]
    );
    assert_eq!(summary.tables.len(), 1);
    assert_eq!(summary.tables[0][1], vec!["north", "1250"]);
    let _ = fs::remove_file(path);
}

#[test]
fn docx_writes_header_and_footer_parts_and_reads_them_back() {
    let path = temp_path("docx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "docx",
        "blocks": [{"type": "paragraph", "text": "Body"}],
        "header": "Quarterly report & <draft>",
        "footer": "Confidential\nNorthwind"
    }))
    .expect("header/footer spec");
    write(&path, &spec).unwrap();
    let names = zip_names(&path);
    assert!(names.contains(&"word/header1.xml".to_string()), "{names:?}");
    assert!(names.contains(&"word/footer1.xml".to_string()), "{names:?}");
    let document = zip_text(&path, "word/document.xml");
    let header_ref = document
        .find(r#"<w:headerReference w:type="default" r:id="rId2"/>"#)
        .expect("header reference");
    let footer_ref = document
        .find(r#"<w:footerReference w:type="default" r:id="rId3"/>"#)
        .expect("footer reference");
    let page_size = document
        .find(r#"<w:pgSz w:w="12240" w:h="15840"/>"#)
        .expect("page size");
    assert!(
        header_ref < footer_ref && footer_ref < page_size,
        "{document}"
    );
    let header_xml = zip_text(&path, "word/header1.xml");
    assert!(header_xml.contains(r#"<w:hdr "#), "{header_xml}");
    assert!(
        header_xml.contains("Quarterly report &amp; &lt;draft&gt;"),
        "{header_xml}"
    );
    let footer_xml = zip_text(&path, "word/footer1.xml");
    assert!(footer_xml.contains(r#"<w:ftr "#), "{footer_xml}");
    assert_eq!(footer_xml.matches("<w:p>").count(), 2, "{footer_xml}");
    assert!(
        footer_xml.contains("Confidential") && footer_xml.contains("Northwind"),
        "{footer_xml}"
    );
    let rels = zip_text(&path, "word/_rels/document.xml.rels");
    assert!(
        rels.contains(
            r#"Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml""#
        ),
        "{rels}"
    );
    assert!(
        rels.contains(
            r#"Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml""#
        ),
        "{rels}"
    );
    let types = zip_text(&path, "[Content_Types].xml");
    assert!(
        types.contains(
            r#"PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml""#
        ),
        "{types}"
    );
    assert!(
        types.contains(
            r#"PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml""#
        ),
        "{types}"
    );
    let summary = read(&path).unwrap();
    assert_eq!(summary.paragraphs, vec!["Body"]);
    assert_eq!(
        summary.header.as_deref(),
        Some("Quarterly report & <draft>")
    );
    assert_eq!(summary.footer.as_deref(), Some("Confidential\nNorthwind"));
    let _ = fs::remove_file(path);
}

#[test]
fn docx_header_footer_refused_on_other_formats_and_templates_without_writing() {
    let xlsx = temp_path("xlsx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "xlsx",
        "sheets": [{"name": "S", "rows": [["x"]]}],
        "header": "not for sheets"
    }))
    .expect("xlsx spec");
    let error = write(&xlsx, &spec).expect_err("header on xlsx");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(error.to_string().contains("docx only"), "{error}");
    assert!(!xlsx.exists());

    let pptx = temp_path("pptx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "pptx",
        "slides": [{"title": "S"}],
        "footer": "not for slides"
    }))
    .expect("pptx spec");
    let error = write(&pptx, &spec).expect_err("footer on pptx");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(!pptx.exists());

    let docx = temp_path("docx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "docx",
        "template": "tpl.docx",
        "values": {"name": "Ada"},
        "header": "Company"
    }))
    .expect("template spec");
    let error = write(&docx, &spec).expect_err("header with template");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(error.to_string().contains("template"), "{error}");
    assert!(!docx.exists());
}

#[test]
fn docx_writes_comments_and_reads_them_back() {
    let path = temp_path("docx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "docx",
        "blocks": [
            {"type": "heading", "text": "Title", "level": 1},
            {"type": "paragraph", "text": ""},
            {"type": "paragraph", "text": "First body"},
            {"type": "table", "rows": [["a", "b"]]},
            {"type": "paragraph", "text": "Second body"}
        ],
        "comments": [
            {
                "text": "Check & <title>\nSecond line",
                "paragraph": 0,
                "author": "Ada & Bob",
                "initials": "AB"
            },
            {"text": "Review first", "paragraph": 1},
            {"text": "Second note", "paragraph": 1, "author": "Grace"}
        ]
    }))
    .expect("comment spec");
    write(&path, &spec).unwrap();
    let names = zip_names(&path);
    assert!(
        names.contains(&"word/comments.xml".to_string()),
        "{names:?}"
    );
    let document = zip_text(&path, "word/document.xml");
    assert!(
        document.contains(
            r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:commentRangeStart w:id="0"/><w:r><w:t xml:space="preserve">Title</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p>"#
        ),
        "{document}"
    );
    assert!(
        document.contains(
            r#"<w:commentRangeStart w:id="1"/><w:commentRangeStart w:id="2"/><w:r><w:t xml:space="preserve">First body</w:t></w:r><w:commentRangeEnd w:id="2"/><w:r><w:commentReference w:id="2"/></w:r><w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r>"#
        ),
        "{document}"
    );
    assert_eq!(
        document.matches("<w:commentRangeStart ").count(),
        3,
        "{document}"
    );
    assert_eq!(
        document.matches("<w:commentRangeEnd ").count(),
        3,
        "{document}"
    );
    assert_eq!(
        document.matches("<w:commentReference ").count(),
        3,
        "{document}"
    );
    let comments_xml = zip_text(&path, "word/comments.xml");
    assert!(
        comments_xml.contains(
            r#"<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#
        ),
        "{comments_xml}"
    );
    assert!(
        comments_xml.contains(r#"<w:comment w:id="0" w:author="Ada &amp; Bob" w:initials="AB">"#),
        "{comments_xml}"
    );
    assert!(
        comments_xml.contains("Check &amp; &lt;title&gt;") && comments_xml.contains("Second line"),
        "{comments_xml}"
    );
    assert!(
        comments_xml.contains(r#"<w:comment w:id="1" w:author="h-agent">"#),
        "{comments_xml}"
    );
    assert!(
        comments_xml.contains(r#"<w:comment w:id="2" w:author="Grace">"#),
        "{comments_xml}"
    );
    let rels = zip_text(&path, "word/_rels/document.xml.rels");
    assert!(
        rels.contains(
            r#"Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml""#
        ),
        "{rels}"
    );
    let types = zip_text(&path, "[Content_Types].xml");
    assert!(
        types.contains(
            r#"PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml""#
        ),
        "{types}"
    );
    let summary = read(&path).unwrap();
    assert_eq!(
        summary.paragraphs,
        vec!["Title", "First body", "Second body"]
    );
    assert_eq!(
        summary.comments,
        vec![
            DocxCommentSummary {
                id: "0".into(),
                text: "Check & <title>\nSecond line".into(),
                author: Some("Ada & Bob".into()),
                initials: Some("AB".into()),
            },
            DocxCommentSummary {
                id: "1".into(),
                text: "Review first".into(),
                author: Some("h-agent".into()),
                initials: None,
            },
            DocxCommentSummary {
                id: "2".into(),
                text: "Second note".into(),
                author: Some("Grace".into()),
                initials: None,
            },
        ]
    );
    let _ = fs::remove_file(path);
}

#[test]
fn docx_comments_refuse_bad_targets_formats_and_templates_without_writing() {
    let docx = temp_path("docx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "docx",
        "blocks": [{"type": "paragraph", "text": "Only"}],
        "comments": [{"text": "note", "paragraph": 1}]
    }))
    .expect("out of range comment spec");
    let error = write(&docx, &spec).expect_err("paragraph out of range");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(error.to_string().contains("targets paragraph"), "{error}");
    assert!(!docx.exists());

    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "docx",
        "blocks": [{"type": "heading", "text": "Head"}],
        "comments": [{"text": "   ", "paragraph": 0}]
    }))
    .expect("blank comment spec");
    let error = write(&docx, &spec).expect_err("blank comment");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(error.to_string().contains("non-empty"), "{error}");
    assert!(!docx.exists());

    let too_many: Vec<serde_json::Value> = (0..101)
        .map(|_| json!({"text": "note", "paragraph": 0}))
        .collect();
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "docx",
        "blocks": [{"type": "paragraph", "text": "Body"}],
        "comments": too_many
    }))
    .expect("too many comments spec");
    let error = write(&docx, &spec).expect_err("too many comments");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(
        error.to_string().contains("at most 100 comments"),
        "{error}"
    );
    assert!(!docx.exists());

    let xlsx = temp_path("xlsx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "xlsx",
        "sheets": [{"name": "S", "rows": [["x"]]}],
        "comments": [{"text": "note", "paragraph": 0}]
    }))
    .expect("xlsx comment spec");
    let error = write(&xlsx, &spec).expect_err("comments on xlsx");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(error.to_string().contains("docx only"), "{error}");
    assert!(!xlsx.exists());

    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "docx",
        "template": "tpl.docx",
        "values": {"name": "Ada"},
        "comments": [{"text": "note", "paragraph": 0}]
    }))
    .expect("template comment spec");
    let error = write(&docx, &spec).expect_err("comments with template");
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(error.to_string().contains("template"), "{error}");
    assert!(!docx.exists());
}

#[test]
fn xlsx_round_trips_values_and_formulas() {
    let path = temp_path("xlsx");
    let spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        sheets: vec![
            Sheet {
                name: "Summary".into(),
                rows: vec![
                    vec![json!("region"), json!("total")],
                    vec![json!("north"), json!(1250)],
                    vec![json!("sum"), json!("=SUM(B2:B3)")],
                    vec![json!("flag"), json!(true)],
                ],
                widths: Vec::new(),
                header: false,
                freeze_header: false,
                number_formats: Vec::new(),
            },
            Sheet {
                name: "Notes".into(),
                rows: vec![vec![json!("ok")]],
                widths: Vec::new(),
                header: false,
                freeze_header: false,
                number_formats: Vec::new(),
            },
        ],
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    write(&path, &spec).unwrap();
    let summary = read(&path).unwrap();
    assert_eq!(summary.format, "xlsx");
    assert_eq!(summary.sheets.len(), 2);
    assert_eq!(summary.sheets[0].name, "Summary");
    assert_eq!(summary.sheets[0].rows[1], vec!["north", "1250"]);
    assert_eq!(summary.sheets[0].rows[2][1], "=SUM(B2:B3)");
    assert_eq!(summary.sheets[0].rows[3][1], "true");
    assert_eq!(summary.sheets[1].name, "Notes");
    assert_eq!(summary.sheets[1].rows, vec![vec!["ok"]]);
    let _ = fs::remove_file(path);
}

#[test]
fn xlsx_reads_shared_strings_and_the_workbook_sheet_name() {
    let path = temp_path("xlsx");
    write_zip(
            &path,
            vec![
                (
                    "xl/workbook.xml".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Shared" sheetId="1" r:id="rId1"/></sheets></workbook>"#
                        .into(),
                ),
                (
                    "xl/_rels/workbook.xml.rels".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
                        .into(),
                ),
                (
                    "xl/sharedStrings.xml".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>Hello</t></si><si><t>World</t></si></sst>"#
                        .into(),
                ),
                (
                    "xl/worksheets/sheet1.xml".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2"><v>42</v></c><c r="B2" t="b"><v>1</v></c></row></sheetData></worksheet>"#
                        .into(),
                ),
            ],
        )
        .unwrap();
    let summary = read(&path).unwrap();
    assert_eq!(summary.sheets.len(), 1);
    assert_eq!(summary.sheets[0].name, "Shared");
    assert_eq!(
        summary.sheets[0].rows,
        vec![
            vec!["Hello".to_string(), "World".to_string()],
            vec!["42".to_string(), "true".to_string()]
        ]
    );
    let _ = fs::remove_file(path);
}

#[test]
fn the_total_xml_budget_is_shared_across_parts() {
    let path = temp_path("docx");
    let spec = WriteSpec {
        format: None,
        blocks: vec![Block::Paragraph {
            text: "one part".into(),
            style: None,
        }],
        sheets: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    write(&path, &spec).expect("write docx");
    let mut archive = open_zip(&path).expect("open");
    // Another part already consumed nearly the whole package budget; a
    // small part must still be refused because the sum crossed the cap.
    let mut total = MAX_TOTAL_XML_BYTES - 1;
    let error = read_text_part_budget(&mut archive, "word/document.xml", &mut total)
        .expect_err("a shared budget must count the earlier parts");
    assert!(
        error.message.contains("package XML exceeds"),
        "{}",
        error.message
    );
    let _ = fs::remove_file(path);
}

#[test]
fn an_xlsx_with_too_many_sheets_is_refused() {
    let path = temp_path("xlsx");
    let sheets = (0..=MAX_SHEETS)
        .map(|index| Sheet {
            name: format!("S{index}"),
            rows: vec![vec![json!(index)]],
            widths: Vec::new(),
            header: false,
            freeze_header: false,
            number_formats: Vec::new(),
        })
        .collect();
    write(
        &path,
        &WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets,
            slides: Vec::new(),
            template: None,
            header: None,
            footer: None,
            comments: Vec::new(),
            values: BTreeMap::new(),
        },
    )
    .expect("write many-sheet package");
    let error = read(&path).expect_err("too many sheets must be refused");
    assert_eq!(error.code(), CODE_OFFICE_MALFORMED);
    let _ = fs::remove_file(path);
}

#[test]
fn a_failed_zip_write_leaves_the_old_target_untouched() {
    let path = temp_path("docx");
    fs::write(&path, b"old package").expect("seed");
    let too_long = "x".repeat(70_000);
    let error = write_zip(&path, vec![(too_long, "body".into())])
        .expect_err("an over-long entry name must fail");
    assert_eq!(error.code(), CODE_OFFICE_IO);
    assert_eq!(
        fs::read(&path).expect("old target"),
        b"old package",
        "a failed write truncated the old target"
    );
    let _ = fs::remove_file(path);
}

#[test]
fn a_spec_format_must_match_the_path_extension() {
    let path = temp_path("xlsx");
    let spec = WriteSpec {
        format: Some("docx".into()),
        blocks: vec![Block::Paragraph {
            text: "hello".into(),
            style: None,
        }],
        sheets: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    let error = write(&path, &spec).expect_err("mismatched format must be refused");
    assert_eq!(error.code(), CODE_OFFICE_FORMAT);
    assert!(!path.exists(), "a refused write must not create a file");
}

#[test]
fn pptx_reads_text_in_slide_number_order() {
    let path = temp_path("pptx");
    write_zip(
        &path,
        vec![
            (
                "ppt/slides/slide2.xml".to_string(),
                slide("Second &amp; last"),
            ),
            ("ppt/slides/slide1.xml".to_string(), slide("First")),
        ],
    )
    .unwrap();
    let summary = read(&path).unwrap();
    assert_eq!(summary.format, "pptx");
    assert_eq!(summary.slides.len(), 2);
    assert_eq!(summary.slides[0].index, 1);
    assert_eq!(summary.slides[0].text, vec!["First"]);
    assert_eq!(summary.slides[1].index, 2);
    assert_eq!(summary.slides[1].text, vec!["Second & last"]);
    let _ = fs::remove_file(path);
}

#[test]
fn pptx_reads_slides_in_presentation_order() {
    let path = temp_path("pptx");
    write_zip(
            &path,
            vec![
                (
                    "ppt/presentation.xml".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId1"/></p:sldIdLst></p:presentation>"#
                        .into(),
                ),
                (
                    "ppt/_rels/presentation.xml.rels".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/></Relationships>"#
                        .into(),
                ),
                ("ppt/slides/slide1.xml".into(), slide("First")),
                ("ppt/slides/slide2.xml".into(), slide("Second")),
            ],
        )
        .unwrap();
    let summary = read(&path).unwrap();
    assert_eq!(summary.slides[0].text, vec!["Second"]);
    assert_eq!(summary.slides[1].text, vec!["First"]);
    let _ = fs::remove_file(path);
}

#[test]
fn pptx_round_trips_title_and_bullets() {
    let path = temp_path("pptx");
    let spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        sheets: Vec::new(),
        slides: vec![
            Slide {
                title: Some("Status".into()),
                bullets: vec!["one".into(), "two & <three>".into()],
                notes: Vec::new(),
                image: None,
                table: None,
            },
            Slide {
                title: None,
                bullets: vec!["second slide".into()],
                notes: Vec::new(),
                image: None,
                table: None,
            },
        ],
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    let summary = write(&path, &spec).unwrap();
    assert_eq!(summary.format, "pptx");
    assert!(summary.bytes > 0);
    let read_back = read(&path).unwrap();
    assert_eq!(read_back.slides.len(), 2);
    assert_eq!(
        read_back.slides[0].text,
        vec!["Status", "one", "two & <three>"]
    );
    assert_eq!(read_back.slides[1].text, vec!["second slide"]);
    let _ = fs::remove_file(path);
}

#[test]
fn pptx_write_requires_a_slide() {
    let path = temp_path("pptx");
    let spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        sheets: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    let error = write(&path, &spec).unwrap_err();
    assert_eq!(error.code(), CODE_OFFICE_FORMAT);
    assert!(!path.exists());
}

fn zip_text(path: &Path, name: &str) -> String {
    let mut archive = open_zip(path).expect("open");
    let mut total = 0;
    read_text_part_budget(&mut archive, name, &mut total).expect("read part")
}

fn zip_names(path: &Path) -> Vec<String> {
    let archive = open_zip(path).expect("open");
    archive
        .file_names()
        .filter_map(|name| name.ok().map(|name| name.into_owned()))
        .collect()
}

/// A header-only PNG: the writer reads the signature and IHDR only.
fn fake_png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

/// SOI + SOF0 with a 4x2 frame; enough for the JPEG size walk.
fn fake_jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xFF, 0xD9]);
    bytes
}

fn spec(blocks: Vec<Block>) -> WriteSpec {
    WriteSpec {
        format: None,
        blocks,
        sheets: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    }
}

#[test]
fn docx_embeds_png_and_jpeg_images() {
    let png_path = temp_path("png");
    let jpeg_path = temp_path("jpeg");
    fs::write(&png_path, fake_png(2, 1)).unwrap();
    fs::write(&jpeg_path, fake_jpeg(4, 2)).unwrap();
    let path = temp_path("docx");
    let write_spec = spec(vec![
        Block::Paragraph {
            text: "before".into(),
            style: None,
        },
        Block::Image {
            path: png_path.display().to_string(),
            width_cm: Some(6.0),
            alt: Some("Logo".into()),
        },
        Block::Image {
            path: jpeg_path.display().to_string(),
            width_cm: None,
            alt: None,
        },
    ]);
    write(&path, &write_spec).unwrap();
    let names = zip_names(&path);
    assert!(
        names.contains(&"word/media/image1.png".to_string()),
        "{names:?}"
    );
    assert!(
        names.contains(&"word/media/image2.jpeg".to_string()),
        "{names:?}"
    );
    let document = zip_text(&path, "word/document.xml");
    assert_eq!(document.matches("<w:drawing>").count(), 2);
    assert!(document.contains(r#"r:embed="rId2""#), "{document}");
    assert!(document.contains(r#"r:embed="rId3""#), "{document}");
    assert!(document.contains(r#"descr="Logo""#));
    // 6 cm in EMU, height follows the 2:1 pixel aspect.
    assert!(
        document.contains(r#"<wp:extent cx="2160000" cy="1080000"/>"#),
        "{document}"
    );
    // 4 px at 96 dpi = 38100 EMU, height 19050.
    assert!(
        document.contains(r#"<wp:extent cx="38100" cy="19050"/>"#),
        "{document}"
    );
    let rels = zip_text(&path, "word/_rels/document.xml.rels");
    assert!(rels.contains("media/image1.png"), "{rels}");
    assert!(rels.contains("media/image2.jpeg"), "{rels}");
    let types = zip_text(&path, "[Content_Types].xml");
    assert!(types.contains(r#"Extension="png""#));
    assert!(types.contains(r#"Extension="jpeg""#));
    let summary = read(&path).unwrap();
    assert_eq!(summary.paragraphs, vec!["before"]);
    for file in [png_path, jpeg_path, path] {
        let _ = fs::remove_file(file);
    }
}

#[test]
fn docx_template_fills_values_and_keeps_other_parts() {
    let template = temp_path("docx");
    let mut files: Vec<(String, Vec<u8>)> = vec![
            (
                "[Content_Types].xml".into(),
                content_types_docx(true, false, false, false, false).into_bytes(),
            ),
            ("_rels/.rels".into(), root_rels_docx().as_bytes().to_vec()),
            (
                "word/document.xml".into(),
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t xml:space="preserve">Hello {{name}}, total {{total}}.</w:t></w:r></w:p></w:body></w:document>"#
                    .as_bytes()
                    .to_vec(),
            ),
            (
                "word/styles.xml".into(),
                docx_styles().as_bytes().to_vec(),
            ),
            (
                "word/media/keep.png".into(),
                vec![0, 159, 146, 150, 1, 2, 3],
            ),
        ];
    files.sort_by(|a, b| a.0.cmp(&b.0));
    write_zip_bytes(&template, files).unwrap();
    let out = temp_path("docx");
    let mut values = BTreeMap::new();
    values.insert("name".to_string(), "Ada & <b>".to_string());
    values.insert("total".to_string(), "42".to_string());
    let summary = write(
        &out,
        &WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            slides: Vec::new(),
            template: Some(template.display().to_string()),
            header: None,
            footer: None,
            comments: Vec::new(),
            values,
        },
    )
    .unwrap();
    assert_eq!(summary.replaced, Some(2));
    let read_back = read(&out).unwrap();
    assert_eq!(read_back.paragraphs, vec!["Hello Ada & <b>, total 42."]);
    let mut archive = open_zip(&out).unwrap();
    let mut total = 0u64;
    let kept = read_part_budget(&mut archive, "word/media/keep.png", &mut total).unwrap();
    assert_eq!(kept, vec![0, 159, 146, 150, 1, 2, 3]);
    drop(archive);
    let names = zip_names(&out);
    assert!(names.contains(&"word/media/keep.png".to_string()));
    // The template itself is untouched.
    let untouched = read(&template).unwrap();
    assert!(untouched.paragraphs[0].contains("{{name}}"));
    // Blocks and a template cannot be combined.
    let error = write(
        &out,
        &WriteSpec {
            format: None,
            blocks: vec![Block::Paragraph {
                text: "x".into(),
                style: None,
            }],
            sheets: Vec::new(),
            slides: Vec::new(),
            template: Some(template.display().to_string()),
            header: None,
            footer: None,
            comments: Vec::new(),
            values: BTreeMap::new(),
        },
    )
    .unwrap_err();
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    let _ = fs::remove_file(template);
    let _ = fs::remove_file(out);
}

#[test]
fn xlsx_header_widths_and_freeze_header_reach_the_sheet_xml() {
    let path = temp_path("xlsx");
    let write_spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        sheets: vec![Sheet {
            name: "Data".into(),
            rows: vec![
                vec![json!("name"), json!("score")],
                vec![json!("ada"), json!(9)],
            ],
            widths: vec![18.0, 12.5, -3.0],
            header: true,
            freeze_header: true,
            number_formats: Vec::new(),
        }],
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    write(&path, &write_spec).unwrap();
    let sheet = zip_text(&path, "xl/worksheets/sheet1.xml");
    assert!(
        sheet.contains(
            r#"<pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/>"#
        ),
        "{sheet}"
    );
    assert!(
        sheet.contains(r#"<col min="1" max="1" width="18" customWidth="1"/>"#),
        "{sheet}"
    );
    assert!(
        sheet.contains(r#"<col min="2" max="2" width="12.5" customWidth="1"/>"#),
        "{sheet}"
    );
    assert!(
        sheet.contains(r#"<col min="3" max="3" width="0" customWidth="1"/>"#),
        "{sheet}"
    );
    assert!(
        sheet.contains(r#"<c r="A1" s="1" t="inlineStr">"#),
        "{sheet}"
    );
    assert!(sheet.contains(r#"<c r="A2" t="inlineStr">"#), "{sheet}");
    let styles = zip_text(&path, "xl/styles.xml");
    assert!(styles.contains(r#"<fonts count="2">"#));
    assert!(styles.contains("<b/>"));
    let summary = read(&path).unwrap();
    assert_eq!(summary.sheets[0].rows[1], vec!["ada", "9"]);
    let _ = fs::remove_file(path);
}

#[test]
fn xlsx_number_formats_reach_styles_and_numeric_cells_only() {
    let parsed: WriteSpec = serde_json::from_value(json!({
        "format": "xlsx",
        "sheets": [{"name": "S", "rows": [[1]], "numberFormats": ["0.00", ""]}]
    }))
    .expect("camelCase numberFormats deserializes");
    assert_eq!(
        parsed.sheets[0].number_formats,
        vec!["0.00".to_string(), String::new()]
    );

    let path = temp_path("xlsx");
    let write_spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
        sheets: vec![
            Sheet {
                name: "Sales".into(),
                rows: vec![
                    vec![json!("item"), json!("amount"), json!("rate"), json!("day")],
                    vec![
                        json!("ada"),
                        json!(1250.5),
                        json!(0.25),
                        json!("2026-12-28"),
                    ],
                    vec![
                        json!("sum"),
                        json!("=SUM(B2:B2)"),
                        json!("=0.25"),
                        json!("note"),
                    ],
                    vec![json!("flag"), json!(true), json!(null), json!(7)],
                ],
                widths: Vec::new(),
                header: true,
                freeze_header: true,
                number_formats: vec![
                    String::new(),
                    " #,##0.00 ".into(),
                    "0.0%".into(),
                    "yyyy-mm-dd".into(),
                ],
            },
            Sheet {
                name: "More".into(),
                rows: vec![vec![json!(1250.5), json!(0.5)]],
                widths: Vec::new(),
                header: false,
                freeze_header: false,
                number_formats: vec!["#,##0.00".into(), "0.0%".into()],
            },
        ],
    };
    write(&path, &write_spec).expect("write xlsx with number formats");
    let styles = zip_text(&path, "xl/styles.xml");
    assert!(styles.contains(r#"<numFmts count="3">"#), "{styles}");
    assert!(
        styles.contains(r##"<numFmt numFmtId="164" formatCode="#,##0.00"/>"##),
        "{styles}"
    );
    assert!(
        styles.contains(r#"<numFmt numFmtId="165" formatCode="0.0%"/>"#),
        "{styles}"
    );
    assert!(
        styles.contains(r#"<numFmt numFmtId="166" formatCode="yyyy-mm-dd"/>"#),
        "{styles}"
    );
    assert!(styles.contains(r#"<cellXfs count="5">"#), "{styles}");
    assert!(
            styles.contains(
                r#"<xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#
            ),
            "{styles}"
        );
    // The two built-in styles stay General.
    assert!(
            styles.contains(
                r#"<cellXfs count="5"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#
            ),
            "{styles}"
        );
    let first = zip_text(&path, "xl/worksheets/sheet1.xml");
    // Header keeps the bold style even though column B names a format.
    assert!(
        first.contains(r#"<c r="B1" s="1" t="inlineStr">"#),
        "{first}"
    );
    // Numbers and formulas below the header carry their column's style
    assert!(
        first.contains(r#"<c r="B2" s="2"><v>1250.5</v></c>"#),
        "{first}"
    );
    assert!(
        first.contains(r#"<c r="C2" s="3"><v>0.25</v></c>"#),
        "{first}"
    );
    assert!(
        first.contains(r#"<c r="B3" s="2"><f>SUM(B2:B2)</f></c>"#),
        "{first}"
    );
    assert!(
        first.contains(r#"<c r="C3" s="3"><f>0.25</f></c>"#),
        "{first}"
    );
    assert!(first.contains(r#"<c r="D4" s="4"><v>7</v></c>"#), "{first}");
    // Text, booleans and blanks never take a number-format style.
    assert!(first.contains(r#"<c r="D2" t="inlineStr">"#), "{first}");
    assert!(first.contains(r#"<c r="B4" t="b"><v>1</v></c>"#), "{first}");
    assert!(first.contains(r#"<c r="C4"/>"#), "{first}");
    // The second sheet reuses the same style indices, and without a header
    // its first row is formatted too.
    let second = zip_text(&path, "xl/worksheets/sheet2.xml");
    assert!(
        second.contains(r#"<c r="A1" s="2"><v>1250.5</v></c>"#),
        "{second}"
    );
    assert!(
        second.contains(r#"<c r="B1" s="3"><v>0.5</v></c>"#),
        "{second}"
    );
    // Reading back returns raw numbers and formulas, not display strings.
    let summary = read(&path).expect("read back");
    assert_eq!(summary.sheets[0].rows[1][1], "1250.5");
    assert_eq!(summary.sheets[0].rows[2][1], "=SUM(B2:B2)");
    assert_eq!(summary.sheets[1].rows[0], vec!["1250.5", "0.5"]);
    let _ = fs::remove_file(path);
}

#[test]
fn xlsx_number_format_outside_printable_ascii_is_refused_before_writing() {
    let path = temp_path("xlsx");
    let bad = [
        "0.00\t%".to_string(),
        "0.0\u{00A0}%".to_string(),
        "0".repeat(MAX_NUMBER_FORMAT_CHARS + 1),
    ];
    for code in bad {
        let spec = WriteSpec {
            format: None,
            blocks: Vec::new(),
            slides: Vec::new(),
            template: None,
            header: None,
            footer: None,
            comments: Vec::new(),
            values: BTreeMap::new(),
            sheets: vec![Sheet {
                name: "S1".into(),
                rows: vec![vec![json!(1)]],
                widths: Vec::new(),
                header: false,
                freeze_header: false,
                number_formats: vec![code.clone()],
            }],
        };
        let error = write(&path, &spec).expect_err("bad format code");
        assert_eq!(error.code(), CODE_OFFICE_SPEC, "{code:?}");
        assert!(
            error.message.contains("numberFormats"),
            "{code:?}: {}",
            error.message
        );
        assert!(!path.exists(), "nothing is written for a refused spec");
    }
    // Blank entries mean General and produce no numFmts block at all.
    let spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
        sheets: vec![Sheet {
            name: "S1".into(),
            rows: vec![vec![json!(1)]],
            widths: Vec::new(),
            header: false,
            freeze_header: false,
            number_formats: vec!["  ".into()],
        }],
    };
    write(&path, &spec).expect("blank format means General");
    let styles = zip_text(&path, "xl/styles.xml");
    assert!(!styles.contains("<numFmts"), "{styles}");
    assert!(styles.contains(r#"<cellXfs count="2">"#), "{styles}");
    let _ = fs::remove_file(path);
}

#[test]
fn pptx_writes_and_reads_speaker_notes() {
    let path = temp_path("pptx");
    let write_spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        sheets: Vec::new(),
        slides: vec![
            Slide {
                title: Some("Status".into()),
                bullets: vec!["one".into()],
                notes: vec!["remember & tell".into(), "second line".into()],
                image: None,
                table: None,
            },
            Slide {
                title: None,
                bullets: vec!["plain".into()],
                notes: Vec::new(),
                image: None,
                table: None,
            },
        ],
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    write(&path, &write_spec).unwrap();
    let names = zip_names(&path);
    assert!(names.contains(&"ppt/notesSlides/notesSlide1.xml".to_string()));
    assert!(!names.contains(&"ppt/notesSlides/notesSlide2.xml".to_string()));
    assert!(names.contains(&"ppt/notesMasters/notesMaster1.xml".to_string()));
    let presentation = zip_text(&path, "ppt/presentation.xml");
    assert!(
        presentation
            .contains(r#"<p:notesMasterIdLst><p:notesMasterId r:id="rId7"/></p:notesMasterIdLst>"#),
        "{presentation}"
    );
    let rels = zip_text(&path, "ppt/_rels/presentation.xml.rels");
    assert!(
        rels.contains(r#"Id="rId7""#) && rels.contains("notesMasters/notesMaster1.xml"),
        "{rels}"
    );
    let slide1_rels = zip_text(&path, "ppt/slides/_rels/slide1.xml.rels");
    assert!(
        slide1_rels.contains("../notesSlides/notesSlide1.xml"),
        "{slide1_rels}"
    );
    let slide2_rels = zip_text(&path, "ppt/slides/_rels/slide2.xml.rels");
    assert!(!slide2_rels.contains("notesSlide"), "{slide2_rels}");
    let types = zip_text(&path, "[Content_Types].xml");
    assert!(types.contains("/ppt/notesMasters/notesMaster1.xml"));
    assert!(types.contains("/ppt/notesSlides/notesSlide1.xml"));
    assert!(!types.contains("notesSlide2"));
    let app = zip_text(&path, "docProps/app.xml");
    assert!(app.contains("<Notes>1</Notes>"), "{app}");
    let read_back = read(&path).unwrap();
    assert_eq!(read_back.slides[0].text, vec!["Status", "one"]);
    assert_eq!(
        read_back.slides[0].notes,
        vec!["remember & tell", "second line"]
    );
    assert!(read_back.slides[1].notes.is_empty());
    let json = serde_json::to_value(&read_back).unwrap();
    assert!(json["slides"][0]["notes"].is_array());
    assert!(json["slides"][1].get("notes").is_none());
    let _ = fs::remove_file(path);
}

#[test]
fn edit_replace_changes_text_in_place_and_keeps_other_parts() {
    let docx = temp_path("docx");
    let write_spec = spec(vec![
        Block::Paragraph {
            text: "Hello world".into(),
            style: None,
        },
        Block::Table {
            rows: vec![vec!["Hello".into()], vec!["other".into()]],
        },
    ]);
    write(&docx, &write_spec).unwrap();
    let edited = edit_replace(&docx, "Hello", "Hi").unwrap();
    assert_eq!(edited.format, "docx");
    assert_eq!(edited.replacements, 2);
    assert_eq!(edited.parts_changed, 1);
    let read_back = read(&docx).unwrap();
    assert_eq!(read_back.paragraphs[0], "Hi world");
    assert_eq!(read_back.tables[0][0][0], "Hi");
    let before = fs::read(&docx).unwrap();
    let unchanged = edit_replace(&docx, "zzz", "x").unwrap();
    assert_eq!(unchanged.replacements, 0);
    assert_eq!(unchanged.parts_changed, 0);
    assert_eq!(
        fs::read(&docx).unwrap(),
        before,
        "a no-op edit rewrites nothing"
    );

    let pptx = temp_path("pptx");
    write(
        &pptx,
        &WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            slides: vec![Slide {
                title: Some("Hello".into()),
                bullets: vec!["Hello there".into()],
                notes: vec!["Hello note".into()],
                image: None,
                table: None,
            }],
            template: None,
            header: None,
            footer: None,
            comments: Vec::new(),
            values: BTreeMap::new(),
        },
    )
    .unwrap();
    let edited = edit_replace(&pptx, "Hello", "Bye").unwrap();
    assert_eq!(edited.replacements, 3);
    assert_eq!(edited.parts_changed, 2);
    let read_back = read(&pptx).unwrap();
    assert_eq!(read_back.slides[0].text, vec!["Bye", "Bye there"]);
    assert_eq!(read_back.slides[0].notes, vec!["Bye note"]);

    let xlsx = temp_path("xlsx");
    write(
        &xlsx,
        &WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: vec![Sheet {
                name: "S1".into(),
                rows: vec![vec![json!("Hello"), json!(1)]],
                widths: Vec::new(),
                header: false,
                freeze_header: false,
                number_formats: Vec::new(),
            }],
            slides: Vec::new(),
            template: None,
            header: None,
            footer: None,
            comments: Vec::new(),
            values: BTreeMap::new(),
        },
    )
    .unwrap();
    let edited = edit_replace(&xlsx, "Hello", "Hi").unwrap();
    assert_eq!(edited.replacements, 1);
    let read_back = read(&xlsx).unwrap();
    assert_eq!(read_back.sheets[0].rows, vec![vec!["Hi", "1"]]);

    let error = edit_replace(&docx, "", "x").unwrap_err();
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    for file in [docx, pptx, xlsx] {
        let _ = fs::remove_file(file);
    }
}

/// Build a one-paragraph DOCX package from a crafted `word/document.xml`, so
/// tests can split wording across runs the way a real third-party editor does.
fn docx_package(document_xml: &str) -> PathBuf {
    let path = temp_path("docx");
    let files = vec![
        (
            "[Content_Types].xml".into(),
            content_types_docx(false, false, false, false, false),
        ),
        ("_rels/.rels".into(), root_rels_docx().to_string()),
        ("word/document.xml".into(), document_xml.to_string()),
        ("word/styles.xml".into(), docx_styles().to_string()),
    ];
    write_zip(&path, files).unwrap();
    path
}

#[test]
fn edit_replace_stitches_cross_run_wording_and_keeps_residual_text() {
    let document = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t xml:space="preserve">pre</w:t></w:r><w:r><w:t xml:space="preserve">fix</w:t></w:r><w:proofErr w:type="spellStart"/><w:r><w:t xml:space="preserve"> mid</w:t></w:r><w:proofErr w:type="spellEnd"/><w:r><w:t xml:space="preserve">dle</w:t></w:r><w:r><w:t xml:space="preserve"> suffix</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">Other paragraph</w:t></w:r></w:p></w:body></w:document>"#;
    let docx = docx_package(document);
    let edited = edit_replace(&docx, "middle", "M").unwrap();
    assert_eq!(edited.replacements, 1);
    assert_eq!(edited.parts_changed, 1);
    let read_back = read(&docx).unwrap();
    assert_eq!(
        read_back.paragraphs,
        vec!["prefix M suffix", "Other paragraph"]
    );
    let xml = zip_text(&docx, "word/document.xml");
    assert!(
        xml.contains("<w:t xml:space=\"preserve\">pre</w:t>"),
        "first run keeps its prefix: {xml}"
    );
    assert!(
        xml.contains("<w:t xml:space=\"preserve\"> suffix</w:t>"),
        "last run keeps its suffix: {xml}"
    );
    assert!(
        xml.contains("<w:proofErr"),
        "proof-err markup is preserved: {xml}"
    );
    let _ = fs::remove_file(docx);
}

#[test]
fn edit_replace_cross_run_deletes_and_repeats_within_one_paragraph() {
    let document = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t xml:space="preserve">foo </w:t></w:r><w:r><w:t xml:space="preserve">bar foo</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">cross-run world</w:t></w:r></w:p></w:body></w:document>"#;
    let docx = docx_package(document);

    // An empty replacement deletes every cross-run match.
    let deleted = edit_replace(&docx, "cross-run world", "").unwrap();
    assert_eq!(deleted.replacements, 1);
    let read_back = read(&docx).unwrap();
    assert_eq!(read_back.paragraphs, vec!["foo bar foo"]);

    // Two non-overlapping hits in the same paragraph both count and are kept.
    let repeated = edit_replace(&docx, "foo", "X").unwrap();
    assert_eq!(repeated.replacements, 2);
    let read_back = read(&docx).unwrap();
    assert_eq!(read_back.paragraphs, vec!["X bar X"]);
    let _ = fs::remove_file(docx);
}

#[test]
fn edit_replace_cross_run_keeps_file_bytes_when_nothing_matches() {
    let document = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t xml:space="preserve">split </w:t></w:r><w:r><w:t xml:space="preserve">wording</w:t></w:r></w:p></w:body></w:document>"#;
    let docx = docx_package(document);
    let before = fs::read(&docx).unwrap();
    let unchanged = edit_replace(&docx, "absent phrase", "x").unwrap();
    assert_eq!(unchanged.replacements, 0);
    assert_eq!(unchanged.parts_changed, 0);
    assert_eq!(
        fs::read(&docx).unwrap(),
        before,
        "a no-op cross-run edit rewrites nothing"
    );
    let _ = fs::remove_file(docx);
}

#[test]
fn edit_replace_handles_escaped_and_non_ascii_text_across_runs() {
    let document = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t xml:space="preserve">A &amp; </w:t></w:r><w:r><w:t xml:space="preserve">café split</w:t></w:r></w:p></w:body></w:document>"#;
    let docx = docx_package(document);
    let edited = edit_replace(&docx, "A & café split", "done").unwrap();
    assert_eq!(edited.replacements, 1);
    let read_back = read(&docx).unwrap();
    assert_eq!(read_back.paragraphs, vec!["done"]);
    let _ = fs::remove_file(docx);
}

#[test]
fn edit_replace_stitches_xlsx_shared_strings_and_inline_strings() {
    let path = temp_path("xlsx");
    let files = vec![
        (
            "xl/workbook.xml".into(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets></workbook>"#.into(),
        ),
        (
            "xl/_rels/workbook.xml.rels".into(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.into(),
        ),
        (
            "xl/sharedStrings.xml".into(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><r><rPr><b/></rPr><t>Hel</t></r><r><t>lo</t></r></si><si><t>Other</t></si></sst>"#.into(),
        ),
        (
            "xl/worksheets/sheet1.xml".into(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><r><t>Wel</t></r><r><t>come</t></r></is></c></row></sheetData></worksheet>"#.into(),
        ),
    ];
    write_zip(&path, files).unwrap();
    let edited = edit_replace(&path, "Hello", "Hi").unwrap();
    assert_eq!(edited.replacements, 1);
    let edited_inline = edit_replace(&path, "Welcome", "Hi").unwrap();
    assert_eq!(edited_inline.replacements, 1);
    let read_back = read(&path).unwrap();
    assert_eq!(
        read_back.sheets[0].rows,
        vec![vec!["Hi".to_string()], vec!["Hi".to_string()]]
    );
    let _ = fs::remove_file(path);
}

#[test]
fn edit_replace_stitches_pptx_runs_in_one_paragraph() {
    let path = temp_path("pptx");
    let files = vec![
        (
            "ppt/slides/slide1.xml".into(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Good </a:t></a:r><a:r><a:t>morning</a:t></a:r></a:p><a:p><a:r><a:t>Standalone</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#.into(),
        ),
    ];
    write_zip(&path, files).unwrap();
    let edited = edit_replace(&path, "Good morning", "Hi").unwrap();
    assert_eq!(edited.replacements, 1);
    let read_back = read(&path).unwrap();
    assert_eq!(read_back.slides[0].text, vec!["Hi", "Standalone"]);
    let _ = fs::remove_file(path);
}

#[test]
fn replace_in_grouped_elements_respects_tag_boundaries() {
    let xml = r#"<w:tbl><w:t>Hello</w:t><w:t xml:space="preserve">Hello</w:t><w:t/></w:tbl>"#;
    let (out, hits) = replace_in_grouped_elements(xml, "w:tbl", "w:t", "Hello", "Hi");
    assert_eq!(hits, 2);
    assert_eq!(
        out,
        r#"<w:tbl><w:t>Hi</w:t><w:t xml:space="preserve">Hi</w:t><w:t/></w:tbl>"#
    );
    let xlsx = r#"<c r="A1" t="inlineStr"><is><tableParts><t>42</t></tableParts></is></c>"#;
    let (out, hits) = replace_in_grouped_elements(xlsx, "is", "t", "42", "43");
    assert_eq!(hits, 1);
    assert!(out.contains("<t>43</t>"), "{out}");
    assert!(
        out.contains("<tableParts>"),
        "the longer tag must not be matched: {out}"
    );
}

#[test]
fn pptx_embeds_images_and_tables_in_the_slide_body() {
    let dir = temp_path("pptx-assets");
    fs::create_dir_all(&dir).unwrap();
    let png = dir.join("wide.png");
    let jpeg = dir.join("tall.jpeg");
    fs::write(&png, fake_png(400, 200)).unwrap();
    fs::write(&jpeg, fake_jpeg(100, 400)).unwrap();
    let path = dir.join("deck.pptx");
    let write_spec = WriteSpec {
        format: None,
        blocks: Vec::new(),
        sheets: Vec::new(),
        slides: vec![
            Slide {
                title: Some("Numbers".into()),
                bullets: Vec::new(),
                notes: Vec::new(),
                image: None,
                table: Some(SlideTable {
                    rows: vec![
                        vec!["Item".into(), "Cost & <note>".into()],
                        vec!["Host".into(), "12".into()],
                    ],
                }),
            },
            Slide {
                title: Some("Chart".into()),
                bullets: Vec::new(),
                notes: Vec::new(),
                image: Some(SlideImage {
                    path: png.display().to_string(),
                    width_cm: None,
                    alt: Some("Wide".into()),
                }),
                table: None,
            },
            Slide {
                title: None,
                bullets: Vec::new(),
                notes: vec!["speak".into()],
                image: Some(SlideImage {
                    path: jpeg.display().to_string(),
                    width_cm: Some(20.0),
                    alt: None,
                }),
                table: None,
            },
        ],
        template: None,
        header: None,
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    };
    write(&path, &write_spec).unwrap();

    let names = zip_names(&path);
    assert!(
        names.contains(&"ppt/media/image1.png".to_string()),
        "{names:?}"
    );
    assert!(
        names.contains(&"ppt/media/image2.jpeg".to_string()),
        "{names:?}"
    );
    let types = zip_text(&path, "[Content_Types].xml");
    assert!(types.contains(r#"Extension="png""#), "{types}");
    assert!(types.contains(r#"Extension="jpeg""#), "{types}");

    let slide1 = zip_text(&path, "ppt/slides/slide1.xml");
    assert!(slide1.contains("<a:tbl>"), "{slide1}");
    // 10,972,800 EMU split over two columns: 5,486,400 each.
    assert_eq!(
        slide1.matches(r#"<a:gridCol w="5486400"/>"#).count(),
        2,
        "{slide1}"
    );
    assert_eq!(slide1.matches(r#"sz="1400" b="1""#).count(), 2, "{slide1}");
    assert!(slide1.contains("Cost &amp; &lt;note&gt;"), "{slide1}");
    assert!(slide1.contains(r#"<a:t>Host</a:t>"#), "{slide1}");

    let slide2 = zip_text(&path, "ppt/slides/slide2.xml");
    assert!(slide2.contains("<p:pic>"), "{slide2}");
    assert!(slide2.contains(r#"r:embed="rId2""#), "{slide2}");
    assert!(slide2.contains(r#"descr="Wide""#), "{slide2}");
    // 400x200 px at 96 dpi is 3,810,000 x 1,905,000 EMU.
    assert!(
        slide2.contains(r#"<a:ext cx="3810000" cy="1905000"/>"#),
        "{slide2}"
    );
    let slide2_rels = zip_text(&path, "ppt/slides/_rels/slide2.xml.rels");
    assert!(
        slide2_rels.contains(r#"Id="rId2""#) && slide2_rels.contains("../media/image1.png"),
        "{slide2_rels}"
    );

    // Slide 3 has notes, so its picture relationship follows the notes one.
    let slide3 = zip_text(&path, "ppt/slides/slide3.xml");
    assert!(slide3.contains(r#"r:embed="rId3""#), "{slide3}");
    // widthCm 20 asks for a tall picture wider than the slide; it is shrunk to
    // the body height (no title, so the full 5,486,400 EMU) and centred.
    assert!(
        slide3.contains(r#"<a:ext cx="1371600" cy="5486400"/>"#),
        "{slide3}"
    );
    let slide3_rels = zip_text(&path, "ppt/slides/_rels/slide3.xml.rels");
    assert!(
        slide3_rels.contains(r#"Id="rId3""#) && slide3_rels.contains("../media/image2.jpeg"),
        "{slide3_rels}"
    );

    let read_back = read(&path).unwrap();
    assert_eq!(
        read_back.slides[0].text,
        vec!["Numbers", "Item", "Cost & <note>", "Host", "12"]
    );
    assert_eq!(read_back.slides[1].text, vec!["Chart"]);
    assert_eq!(read_back.slides[2].notes, vec!["speak"]);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn pptx_refuses_body_conflicts_and_bad_tables_without_writing() {
    let dir = temp_path("pptx-bad");
    fs::create_dir_all(&dir).unwrap();
    let slide =
        |bullets: Vec<String>, image: Option<SlideImage>, table: Option<SlideTable>| Slide {
            title: Some("T".into()),
            bullets,
            notes: Vec::new(),
            image,
            table,
        };
    let picture = || SlideImage {
        path: "unused.png".into(),
        width_cm: None,
        alt: None,
    };
    let table = |rows: Vec<Vec<String>>| SlideTable { rows };
    let cases: Vec<(Slide, &str)> = vec![
        (
            slide(
                vec!["bullet".into()],
                None,
                Some(table(vec![vec!["cell".into()]])),
            ),
            "not more than one",
        ),
        (
            slide(vec!["bullet".into()], Some(picture()), None),
            "not more than one",
        ),
        (
            slide(
                Vec::new(),
                Some(picture()),
                Some(table(vec![vec!["cell".into()]])),
            ),
            "not more than one",
        ),
        (
            slide(Vec::new(), None, Some(table(Vec::new()))),
            "at least one row",
        ),
        (
            slide(Vec::new(), None, Some(table(vec![Vec::new()]))),
            "at least one cell",
        ),
        (
            slide(
                Vec::new(),
                None,
                Some(table(vec![vec!["a".into(), "b".into()], vec!["c".into()]])),
            ),
            "expected 2",
        ),
        (
            slide(Vec::new(), None, Some(table(vec![vec!["r".into()]; 13]))),
            "row limit",
        ),
        (
            slide(Vec::new(), None, Some(table(vec![vec!["c".into(); 9]]))),
            "column limit",
        ),
        (
            slide(
                Vec::new(),
                Some(SlideImage {
                    path: "  ".into(),
                    width_cm: None,
                    alt: None,
                }),
                None,
            ),
            "must not be empty",
        ),
    ];
    for (index, (bad_slide, expected)) in cases.into_iter().enumerate() {
        let path = dir.join(format!("case{index}.pptx"));
        let write_spec = WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            slides: vec![bad_slide],
            template: None,
            header: None,
            footer: None,
            comments: Vec::new(),
            values: BTreeMap::new(),
        };
        let error = write(&path, &write_spec).unwrap_err();
        assert_eq!(error.code(), CODE_OFFICE_SPEC, "case {index}");
        assert!(
            error.message.contains(expected),
            "case {index}: {}",
            error.message
        );
        assert!(!path.exists(), "case {index} wrote a file");
    }
    let _ = fs::remove_dir_all(dir);
}

fn simple_docx_spec(blocks: Vec<Block>, header: Option<&str>) -> WriteSpec {
    WriteSpec {
        format: None,
        blocks,
        sheets: Vec::new(),
        slides: Vec::new(),
        template: None,
        header: header.map(str::to_string),
        footer: None,
        comments: Vec::new(),
        values: BTreeMap::new(),
    }
}

fn rewrite_zip_part(path: &Path, part: &str, replacement: &[u8]) {
    use std::io::Read as _;
    let mut archive = open_zip(path).expect("open package");
    let mut files = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).expect("zip entry");
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().expect("entry name").into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).expect("read part");
        if name == part {
            bytes = replacement.to_vec();
        }
        files.push((name, bytes));
    }
    drop(archive);
    write_zip_bytes(path, files).expect("rewrite package");
}

#[test]
fn docx_merge_appends_blocks_and_keeps_base_package_parts() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let second = dir.join("second.docx");
    let out = dir.join("merged.docx");
    let mut base_spec = simple_docx_spec(
        vec![
            Block::Heading {
                text: "Base".into(),
                level: 1,
            },
            Block::Paragraph {
                text: "Base body".into(),
                style: None,
            },
            Block::Table {
                rows: vec![vec!["a".into(), "b".into()]],
            },
        ],
        Some("Base header"),
    );
    base_spec.comments = vec![DocxComment {
        text: "Keep this note".into(),
        paragraph: 1,
        author: None,
        initials: None,
    }];
    write(&base, &base_spec).unwrap();
    write(
        &second,
        &simple_docx_spec(
            vec![
                Block::Heading {
                    text: "Second".into(),
                    level: 1,
                },
                Block::Paragraph {
                    text: "Second body".into(),
                    style: None,
                },
                Block::Table {
                    rows: vec![vec!["c".into()]],
                },
            ],
            None,
        ),
    )
    .unwrap();

    let summary = merge_docx(&out, &[base.clone(), second.clone()]).unwrap();
    assert_eq!(summary.inputs, 2);
    assert_eq!(summary.format, "docx");
    assert_eq!(summary.paragraphs, 4);
    assert_eq!(summary.tables, 2);

    let merged = read(&out).unwrap();
    assert_eq!(
        merged.paragraphs,
        vec!["Base", "Base body", "Second", "Second body"]
    );
    assert_eq!(merged.tables.len(), 2);
    assert_eq!(merged.header.as_deref(), Some("Base header"));
    assert_eq!(merged.comments.len(), 1);
    assert_eq!(merged.comments[0].text, "Keep this note");
    let document = zip_text(&out, "word/document.xml");
    // The base section keeps its header in a section break, and the appended
    // document becomes its own final section.
    assert_eq!(document.matches("<w:sectPr").count(), 2, "{document}");
    assert!(document.contains(r#"<w:headerReference w:type="default" r:id="rId2"/>"#));
    assert!(
        document.find("Base body").unwrap() < document.find("Second body").unwrap(),
        "{document}"
    );
    let _ = fs::remove_dir_all(dir);
}

fn docx_with_notes(body: &str, footnotes: &str, endnotes: &str) -> PathBuf {
    let path = temp_path("docx");
    let content_types = content_types_docx(false, false, false, false, false).replace(
        "</Types>",
        r#"<Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/><Override PartName="/word/endnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml"/></Types>"#,
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes" Target="endnotes.xml"/></Relationships>"#;
    write_zip(
        &path,
        vec![
            ("[Content_Types].xml".into(), content_types),
            ("_rels/.rels".into(), root_rels_docx().to_string()),
            ("word/document.xml".into(), document),
            ("word/styles.xml".into(), docx_styles().to_string()),
            ("word/_rels/document.xml.rels".into(), rels.to_string()),
            ("word/footnotes.xml".into(), footnotes.to_string()),
            ("word/endnotes.xml".into(), endnotes.to_string()),
        ],
    )
    .unwrap();
    path
}

fn notes_part(wrapper: &str, child: &str, note: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:{wrapper} xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:{child} w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:{child}><w:{child} w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:{child}><w:{child} w:id="1"><w:p><w:r><w:t>{note}</w:t></w:r></w:p></w:{child}></w:{wrapper}>"#
    )
}

#[test]
fn docx_merge_rebinds_footnotes_and_endnotes() {
    let body = r#"<w:p><w:r><w:t>Body</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:endnoteReference w:id="1"/></w:r></w:p>"#;
    let base = docx_with_notes(
        body,
        &notes_part("footnotes", "footnote", "Base footnote"),
        &notes_part("endnotes", "endnote", "Base endnote"),
    );
    let second = docx_with_notes(
        body,
        &notes_part("footnotes", "footnote", "Second footnote"),
        &notes_part("endnotes", "endnote", "Second endnote"),
    );
    let out = temp_path("docx");
    merge_docx(&out, &[base, second]).unwrap();

    let document = zip_text(&out, "word/document.xml");
    assert_eq!(
        document
            .matches(r#"<w:footnoteReference w:id="1"/>"#)
            .count(),
        1,
        "{document}"
    );
    assert_eq!(
        document
            .matches(r#"<w:footnoteReference w:id="2"/>"#)
            .count(),
        1,
        "{document}"
    );
    assert_eq!(
        document
            .matches(r#"<w:endnoteReference w:id="1"/>"#)
            .count(),
        1,
        "{document}"
    );
    assert_eq!(
        document
            .matches(r#"<w:endnoteReference w:id="2"/>"#)
            .count(),
        1,
        "{document}"
    );

    let footnotes = zip_text(&out, "word/footnotes.xml");
    assert!(
        footnotes.contains("Base footnote") && footnotes.contains("Second footnote"),
        "{footnotes}"
    );
    assert!(
        footnotes.contains(r#"<w:footnote w:id="2">"#),
        "{footnotes}"
    );
    assert_eq!(
        footnotes.matches(r#"w:type="separator""#).count(),
        1,
        "{footnotes}"
    );
    let endnotes = zip_text(&out, "word/endnotes.xml");
    assert!(
        endnotes.contains("Base endnote") && endnotes.contains("Second endnote"),
        "{endnotes}"
    );
    assert!(endnotes.contains(r#"<w:endnote w:id="2">"#), "{endnotes}");
    assert_eq!(
        endnotes.matches(r#"w:type="separator""#).count(),
        1,
        "{endnotes}"
    );
    let rels = zip_text(&out, "word/_rels/document.xml.rels");
    assert_eq!(
        rels.matches("/relationships/footnotes").count(),
        1,
        "{rels}"
    );
    assert_eq!(rels.matches("/relationships/endnotes").count(), 1, "{rels}");
}

#[test]
fn docx_merge_keeps_simple_and_complex_fields() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let rich = dir.join("rich.docx");
    let out = dir.join("merged.docx");
    write(
        &base,
        &simple_docx_spec(
            vec![Block::Paragraph {
                text: "Base".into(),
                style: None,
            }],
            None,
        ),
    )
    .unwrap();
    write(
        &rich,
        &simple_docx_spec(
            vec![Block::Paragraph {
                text: "Rich".into(),
                style: None,
            }],
            None,
        ),
    )
    .unwrap();
    let document = zip_text(&rich, "word/document.xml");
    let fields = r#"<w:t xml:space="preserve">Rich</w:t></w:r><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> HYPERLINK "https://example.test/field" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>field</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
    let target = r#"<w:t xml:space="preserve">Rich</w:t></w:r>"#;
    assert!(document.contains(target));
    let with_fields = document.replace(target, fields);
    rewrite_zip_part(&rich, "word/document.xml", with_fields.as_bytes());

    merge_docx(&out, &[base, rich]).unwrap();
    let merged = zip_text(&out, "word/document.xml");
    assert!(
        merged.contains(r#"<w:fldSimple w:instr=" PAGE ">"#),
        "{merged}"
    );
    assert!(
        merged.contains(r#"<w:fldChar w:fldCharType="begin"/>"#),
        "{merged}"
    );
    assert!(merged.contains(r#"<w:instrText xml:space="preserve"> HYPERLINK "https://example.test/field" </w:instrText>"#), "{merged}");
    assert!(
        merged.contains(r#"<w:fldChar w:fldCharType="end"/>"#),
        "{merged}"
    );
    assert!(
        read(&out)
            .unwrap()
            .paragraphs
            .iter()
            .any(|p| p.contains("1field")),
        "{merged}"
    );
}

#[test]
fn docx_merge_keeps_mid_document_section_breaks() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let rich = dir.join("rich.docx");
    let out = dir.join("merged.docx");
    let base_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Base</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:body></w:document>"#;
    let rich_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:pPr><w:sectPr><w:pgSz w:w="15840" w:h="12240"/></w:sectPr></w:pPr><w:r><w:t>First</w:t></w:r></w:p><w:p><w:r><w:t>Second</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:body></w:document>"#;
    let base_path = docx_package(base_xml);
    let rich_path = docx_package(rich_xml);
    fs::rename(&base_path, &base).unwrap();
    fs::rename(&rich_path, &rich).unwrap();

    merge_docx(&out, &[base, rich]).unwrap();
    let merged = zip_text(&out, "word/document.xml");
    assert_eq!(merged.matches("<w:sectPr").count(), 2, "{merged}");
    assert!(merged.contains(r#"<w:pPr><w:sectPr><w:pgSz w:w="15840" w:h="12240"/></w:sectPr></w:pPr><w:r><w:t>First</w:t></w:r>"#), "{merged}");
    let mid = merged.find(r#"<w:pgSz w:w="15840" w:h="12240"/>"#).unwrap();
    let second = merged.find("<w:t>Second</w:t>").unwrap();
    let final_section = merged
        .rfind(r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr>"#)
        .unwrap();
    assert!(mid < second && second < final_section, "{merged}");
    assert_eq!(
        read(&out).unwrap().paragraphs,
        vec!["Base", "First", "Second"]
    );
}

#[test]
fn docx_merge_keeps_tracked_changes_with_fresh_revision_ids() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let rich = dir.join("rich.docx");
    let out = dir.join("merged.docx");
    let base_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Base</w:t></w:r><w:ins w:id="4" w:author="Base" w:date="2026-01-01T00:00:00Z"><w:r><w:t> kept</w:t></w:r></w:ins></w:p></w:body></w:document>"#;
    let rich_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Rich</w:t></w:r><w:ins w:id="1" w:author="Editor" w:date="2026-01-02T00:00:00Z"><w:r><w:t> added</w:t></w:r></w:ins><w:del w:id="2" w:author="Editor" w:date="2026-01-02T00:00:00Z"><w:r><w:delText> removed</w:delText></w:r></w:del></w:p></w:body></w:document>"#;
    let base_path = docx_package(base_xml);
    let rich_path = docx_package(rich_xml);
    fs::rename(&base_path, &base).unwrap();
    fs::rename(&rich_path, &rich).unwrap();

    merge_docx(&out, &[base, rich]).unwrap();
    let merged = zip_text(&out, "word/document.xml");
    assert!(
        merged.contains(r#"<w:ins w:id="4" w:author="Base""#),
        "{merged}"
    );
    assert!(
        merged.contains(r#"<w:ins w:id="5" w:author="Editor""#),
        "{merged}"
    );
    assert!(
        merged.contains(r#"<w:del w:id="6" w:author="Editor""#),
        "{merged}"
    );
    assert!(
        merged.contains(r#"<w:delText> removed</w:delText>"#),
        "{merged}"
    );
    assert!(
        !merged.contains(r#"w:id="1" w:author="Editor""#),
        "{merged}"
    );
    assert!(
        !merged.contains(r#"w:id="2" w:author="Editor""#),
        "{merged}"
    );
    let read_back = read(&out).unwrap();
    assert_eq!(read_back.paragraphs, vec!["Base kept", "Rich added"]);
}

fn docx_with_internal_revisions(label: &str, ids: (i64, i64, i64, i64, i64, i64)) -> PathBuf {
    let (body, comment, footnote, endnote, header, footer) = ids;
    let path = temp_path("docx");
    let content_types = content_types_docx(false, false, false, false, false).replace(
        "</Types>",
        r#"<Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/><Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/><Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/><Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/><Override PartName="/word/endnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml"/></Types>"#,
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:t>{label}</w:t></w:r><w:ins w:id="{body}" w:author="{label}Body" w:date="2026-01-02T00:00:00Z"><w:r><w:t> added</w:t></w:r></w:ins><w:commentRangeStart w:id="0"/><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:endnoteReference w:id="1"/></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rId1"/><w:footerReference w:type="default" r:id="rId2"/></w:sectPr></w:body></w:document>"#
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes" Target="endnotes.xml"/><Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    let comments = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:comment w:id="0" w:author="Reviewer"><w:p><w:ins w:id="{comment}" w:author="{label}Comment" w:date="2026-01-02T00:00:00Z"><w:r><w:t>{label} comment</w:t></w:r></w:ins></w:p></w:comment></w:comments>"#
    );
    let footnotes = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote><w:footnote w:id="1"><w:p><w:ins w:id="{footnote}" w:author="{label}Footnote" w:date="2026-01-02T00:00:00Z"><w:r><w:t>{label} footnote</w:t></w:r></w:ins></w:p></w:footnote></w:footnotes>"#
    );
    let endnotes = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:endnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:endnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:endnote><w:endnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:endnote><w:endnote w:id="1"><w:p><w:ins w:id="{endnote}" w:author="{label}Endnote" w:date="2026-01-02T00:00:00Z"><w:r><w:t>{label} endnote</w:t></w:r></w:ins></w:p></w:endnote></w:endnotes>"#
    );
    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:ins w:id="{header}" w:author="{label}Header" w:date="2026-01-02T00:00:00Z"><w:r><w:t>{label} header</w:t></w:r></w:ins></w:p></w:hdr>"#
    );
    let footer = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:ins w:id="{footer}" w:author="{label}Footer" w:date="2026-01-02T00:00:00Z"><w:r><w:t>{label} footer</w:t></w:r></w:ins></w:p></w:ftr>"#
    );
    write_zip(
        &path,
        vec![
            ("[Content_Types].xml".into(), content_types),
            ("_rels/.rels".into(), root_rels_docx().to_string()),
            ("word/document.xml".into(), document),
            ("word/styles.xml".into(), docx_styles().to_string()),
            ("word/_rels/document.xml.rels".into(), rels.to_string()),
            ("word/comments.xml".into(), comments),
            ("word/footnotes.xml".into(), footnotes),
            ("word/endnotes.xml".into(), endnotes),
            ("word/header1.xml".into(), header),
            ("word/footer1.xml".into(), footer),
        ],
    )
    .unwrap();
    path
}

#[test]
fn docx_merge_renumbers_revisions_inside_comments_notes_and_headers() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let second = dir.join("second.docx");
    let out = dir.join("merged.docx");
    fs::rename(
        docx_with_internal_revisions("Base", (9, 7, 8, 5, 6, 4)),
        &base,
    )
    .unwrap();
    fs::rename(
        docx_with_internal_revisions("Second", (1, 2, 3, 4, 5, 6)),
        &second,
    )
    .unwrap();
    merge_docx(&out, &[base, second]).unwrap();

    let document = zip_text(&out, "word/document.xml");
    assert!(
        document.contains(r#"w:id="9" w:author="BaseBody""#),
        "{document}"
    );
    assert!(
        document.contains(r#"w:id="10" w:author="SecondBody""#),
        "{document}"
    );
    assert!(
        !document.contains(r#"w:id="1" w:author="SecondBody""#),
        "{document}"
    );
    let comments = zip_text(&out, "word/comments.xml");
    assert!(
        comments.contains(r#"w:id="7" w:author="BaseComment""#),
        "{comments}"
    );
    assert!(
        comments.contains(r#"w:id="11" w:author="SecondComment""#),
        "{comments}"
    );
    assert!(
        !comments.contains(r#"w:id="2" w:author="SecondComment""#),
        "{comments}"
    );
    let footnotes = zip_text(&out, "word/footnotes.xml");
    assert!(
        footnotes.contains(r#"w:id="8" w:author="BaseFootnote""#),
        "{footnotes}"
    );
    assert!(
        footnotes.contains(r#"w:id="12" w:author="SecondFootnote""#),
        "{footnotes}"
    );
    assert!(
        !footnotes.contains(r#"w:id="3" w:author="SecondFootnote""#),
        "{footnotes}"
    );
    let endnotes = zip_text(&out, "word/endnotes.xml");
    assert!(
        endnotes.contains(r#"w:id="5" w:author="BaseEndnote""#),
        "{endnotes}"
    );
    assert!(
        endnotes.contains(r#"w:id="13" w:author="SecondEndnote""#),
        "{endnotes}"
    );
    assert!(
        !endnotes.contains(r#"w:id="4" w:author="SecondEndnote""#),
        "{endnotes}"
    );
    let header1 = zip_text(&out, "word/header1.xml");
    assert!(
        header1.contains(r#"w:id="6" w:author="BaseHeader""#),
        "{header1}"
    );
    let header2 = zip_text(&out, "word/header2.xml");
    assert!(
        header2.contains(r#"w:id="14" w:author="SecondHeader""#),
        "{header2}"
    );
    assert!(!header2.contains(r#"w:id="5""#), "{header2}");
    let footer1 = zip_text(&out, "word/footer1.xml");
    assert!(
        footer1.contains(r#"w:id="4" w:author="BaseFooter""#),
        "{footer1}"
    );
    let footer2 = zip_text(&out, "word/footer2.xml");
    assert!(
        footer2.contains(r#"w:id="15" w:author="SecondFooter""#),
        "{footer2}"
    );
    assert!(!footer2.contains(r#"w:id="6""#), "{footer2}");
    let _ = fs::remove_dir_all(dir);
}

fn docx_with_numbering(body: &str, numbering: &str) -> PathBuf {
    let path = temp_path("docx");
    let content_types = content_types_docx(false, false, false, false, false).replace(
        "</Types>",
        r#"<Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/></Types>"#,
    );
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/></Relationships>"#;
    write_zip(
        &path,
        vec![
            ("[Content_Types].xml".into(), content_types),
            ("_rels/.rels".into(), root_rels_docx().to_string()),
            ("word/document.xml".into(), document),
            ("word/styles.xml".into(), docx_styles().to_string()),
            ("word/_rels/document.xml.rels".into(), rels.to_string()),
            ("word/numbering.xml".into(), numbering.to_string()),
        ],
    )
    .unwrap();
    path
}

fn numbered_paragraph(text: &str, num_id: &str) -> String {
    format!(
        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="{num_id}"/></w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
    )
}

fn numbering_part(abstract_id: &str, num_id: &str, lvl_text: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:abstractNum w:abstractNumId="{abstract_id}"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="{lvl_text}"/><w:lvlJc w:val="left"/></w:lvl></w:abstractNum><w:num w:numId="{num_id}"><w:abstractNumId w:val="{abstract_id}"/></w:num></w:numbering>"#
    )
}

#[test]
fn docx_merge_remaps_numbering_definitions_and_references() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let rich = dir.join("rich.docx");
    let out = dir.join("merged.docx");
    let base_path = docx_with_numbering(
        &numbered_paragraph("Base", "1"),
        &numbering_part("0", "1", "%1."),
    );
    let rich_path = docx_with_numbering(
        &numbered_paragraph("Rich", "7"),
        &numbering_part("5", "7", "%1)"),
    );
    fs::rename(&base_path, &base).unwrap();
    fs::rename(&rich_path, &rich).unwrap();

    merge_docx(&out, &[base, rich]).unwrap();
    let numbering = zip_text(&out, "word/numbering.xml");
    assert!(
        numbering.contains(r#"<w:abstractNum w:abstractNumId="0">"#),
        "{numbering}"
    );
    assert!(
        numbering.contains(r#"<w:abstractNum w:abstractNumId="1">"#),
        "{numbering}"
    );
    assert!(numbering.contains(r#"<w:num w:numId="1">"#), "{numbering}");
    assert!(
        numbering.contains(r#"<w:num w:numId="2"><w:abstractNumId w:val="1"/>"#),
        "{numbering}"
    );
    assert_eq!(numbering.matches("%1)").count(), 1, "{numbering}");
    let abstract_base = numbering.find(r#"w:abstractNumId="0""#).unwrap();
    let abstract_added = numbering.find(r#"w:abstractNumId="1""#).unwrap();
    let num_base = numbering.find(r#"<w:num w:numId="1">"#).unwrap();
    let num_added = numbering.find(r#"<w:num w:numId="2">"#).unwrap();
    assert!(
        abstract_base < abstract_added && abstract_added < num_base && num_base < num_added,
        "{numbering}"
    );
    let document = zip_text(&out, "word/document.xml");
    assert_eq!(
        document.matches(r#"<w:numId w:val="1"/>"#).count(),
        1,
        "{document}"
    );
    assert_eq!(
        document.matches(r#"<w:numId w:val="2"/>"#).count(),
        1,
        "{document}"
    );
    let rels = zip_text(&out, "word/_rels/document.xml.rels");
    assert_eq!(
        rels.matches("/relationships/numbering").count(),
        1,
        "{rels}"
    );
    assert_eq!(read(&out).unwrap().paragraphs, vec!["Base", "Rich"]);
}

#[test]
fn docx_merge_keeps_text_boxes_alternate_content_and_adds_namespaces() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let rich = dir.join("rich.docx");
    let out = dir.join("merged.docx");
    let base_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body><w:p><w:r><w:t>Base</w:t></w:r></w:p></w:body></w:document>"#;
    let rich_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:v="urn:schemas-microsoft-com:vml"><w:body><w:p><w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:drawing><wp:inline><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:txbx><w:txbxContent><w:p><w:r><w:t>Box</w:t></w:r></w:p></w:txbxContent></wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></mc:Choice><mc:Fallback><w:pict><v:shape><v:textbox><w:txbxContent><w:p><w:r><w:t>Box</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape></w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p></w:body></w:document>"#;
    let base_path = docx_package(base_xml);
    let rich_path = docx_package(rich_xml);
    fs::rename(&base_path, &base).unwrap();
    fs::rename(&rich_path, &rich).unwrap();

    merge_docx(&out, &[base, rich]).unwrap();
    let merged = zip_text(&out, "word/document.xml");
    assert!(
        merged
            .contains(r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006""#),
        "{merged}"
    );
    assert!(
        merged.contains(
            r#"xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#
        ),
        "{merged}"
    );
    assert!(
        merged.contains(r#"xmlns:v="urn:schemas-microsoft-com:vml""#),
        "{merged}"
    );
    assert!(
        merged.contains(r#"<mc:AlternateContent><mc:Choice Requires="wps">"#),
        "{merged}"
    );
    assert!(merged.contains(&r#"<wps:txbx><w:txbxContent><w:p><w:r><w:t>Box</w:t></w:r></w:p></w:txbxContent></wps:txbx>"#.to_string()), "{merged}");
    assert!(
        merged.contains(r#"<v:shape><v:textbox><w:txbxContent>"#),
        "{merged}"
    );
    assert_eq!(merged.matches("xmlns:wps=").count(), 1, "{merged}");
    assert!(read(&out).unwrap().paragraphs.iter().any(|p| p == "Base"));
}

fn docx_with_ole_object() -> PathBuf {
    let path = temp_path("docx");
    let content_types = content_types_docx(false, false, false, false, false).replace(
        "</Types>",
        r#"<Override PartName="/word/media/ole-preview.png" ContentType="image/png"/><Override PartName="/word/embeddings/oleObject1.bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/></Types>"#,
    );
    let document = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office"><w:body><w:p><w:r><w:object w:dxaOrig="1440" w:dyaOrig="1440"><v:shape id="_x0000_i1025"><v:imagedata r:id="rId1"/></v:shape><o:OLEObject Type="Embed" ProgID="Package" ShapeID="_x0000_i1025" DrawAspect="Content" ObjectID="_1" r:id="rId2"/></w:object></w:r></w:p></w:body></w:document>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/ole-preview.png"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    write_zip(
        &path,
        vec![
            ("[Content_Types].xml".into(), content_types),
            ("_rels/.rels".into(), root_rels_docx().to_string()),
            ("word/document.xml".into(), document.to_string()),
            ("word/styles.xml".into(), docx_styles().to_string()),
            ("word/_rels/document.xml.rels".into(), rels.to_string()),
            ("word/media/ole-preview.png".into(), "fake-png".to_string()),
            (
                "word/embeddings/oleObject1.bin".into(),
                "fake-ole-object".to_string(),
            ),
        ],
    )
    .unwrap();
    path
}

#[test]
fn docx_merge_copies_ole_objects_and_their_parts() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let rich = dir.join("rich.docx");
    let out = dir.join("merged.docx");
    let base_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Base</w:t></w:r></w:p></w:body></w:document>"#;
    let base_path = docx_package(base_xml);
    let rich_path = docx_with_ole_object();
    fs::rename(&base_path, &base).unwrap();
    fs::rename(&rich_path, &rich).unwrap();

    merge_docx(&out, &[base, rich]).unwrap();
    let merged = zip_text(&out, "word/document.xml");
    assert!(merged.contains("<w:object "), "{merged}");
    assert!(merged.contains(r#"<v:imagedata r:id="rId1"/>"#), "{merged}");
    assert!(merged.contains(r#"<o:OLEObject Type="Embed""#), "{merged}");
    assert!(
        merged.contains(r#"ObjectID="_1" r:id="rId2"/>"#),
        "{merged}"
    );
    let rels = zip_text(&out, "word/_rels/document.xml.rels");
    assert!(rels.contains(r#"Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/merged-1.png""#), "{rels}");
    assert!(rels.contains(r#"Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/merged-1.bin""#), "{rels}");
    assert_eq!(zip_text(&out, "word/media/merged-1.png"), "fake-png");
    assert_eq!(
        zip_text(&out, "word/embeddings/merged-1.bin"),
        "fake-ole-object"
    );
    let types = zip_text(&out, "[Content_Types].xml");
    assert!(types.contains(r#"PartName="/word/embeddings/merged-1.bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject""#), "{types}");
    assert!(read(&out).unwrap().paragraphs.iter().any(|p| p == "Base"));
}

fn docx_with_picture_bullet_numbering() -> PathBuf {
    let path = temp_path("docx");
    let content_types = content_types_docx(false, false, false, false, false)
        .replace(
            "</Types>",
            r#"<Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/><Override PartName="/word/media/bullet.png" ContentType="image/png"/></Types>"#,
        );
    let document = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="4"/></w:numPr></w:pPr><w:r><w:t>Rich</w:t></w:r></w:p></w:body></w:document>"#;
    let numbering = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office"><w:numPicBullet w:numPicBulletId="5"><w:pict><v:shape style="width:10pt;height:10pt"><v:imagedata r:id="rId1" o:title=""/></v:shape></w:pict></w:numPicBullet><w:abstractNum w:abstractNumId="3"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val=""/><w:lvlJc w:val="left"/><w:lvlPicBulletId w:val="5"/></w:lvl></w:abstractNum><w:num w:numId="4"><w:abstractNumId w:val="3"/></w:num></w:numbering>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/></Relationships>"#;
    let numbering_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/bullet.png"/></Relationships>"#;
    write_zip(
        &path,
        vec![
            ("[Content_Types].xml".into(), content_types),
            ("_rels/.rels".into(), root_rels_docx().to_string()),
            ("word/document.xml".into(), document.to_string()),
            ("word/styles.xml".into(), docx_styles().to_string()),
            ("word/_rels/document.xml.rels".into(), doc_rels.to_string()),
            ("word/numbering.xml".into(), numbering.to_string()),
            (
                "word/_rels/numbering.xml.rels".into(),
                numbering_rels.to_string(),
            ),
            ("word/media/bullet.png".into(), "fake-bullet".to_string()),
        ],
    )
    .unwrap();
    path
}

#[test]
fn docx_merge_copies_picture_bullets_and_their_images() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let rich = dir.join("rich.docx");
    let out = dir.join("merged.docx");
    let base_path = docx_with_numbering(
        &numbered_paragraph("Base", "1"),
        &numbering_part("0", "1", "%1."),
    );
    let rich_path = docx_with_picture_bullet_numbering();
    fs::rename(&base_path, &base).unwrap();
    fs::rename(&rich_path, &rich).unwrap();

    merge_docx(&out, &[base, rich]).unwrap();
    let numbering = zip_text(&out, "word/numbering.xml");
    assert!(
        numbering.contains(r#"xmlns:v="urn:schemas-microsoft-com:vml""#),
        "{numbering}"
    );
    assert!(
        numbering.contains(
            r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#
        ),
        "{numbering}"
    );
    assert!(
        numbering.contains(r#"<w:numPicBullet w:numPicBulletId="1"><w:pict>"#),
        "{numbering}"
    );
    assert!(
        numbering.contains(r#"<w:lvlPicBulletId w:val="1"/>"#),
        "{numbering}"
    );
    assert!(
        numbering.contains(r#"<v:imagedata r:id="rId1" o:title=""/>"#),
        "{numbering}"
    );
    assert!(
        numbering.contains(r#"<w:num w:numId="2"><w:abstractNumId w:val="1"/>"#),
        "{numbering}"
    );
    let pic = numbering.find("<w:numPicBullet ").unwrap();
    let abstract_base = numbering
        .find(r#"<w:abstractNum w:abstractNumId="0">"#)
        .unwrap();
    let abstract_added = numbering
        .find(r#"<w:abstractNum w:abstractNumId="1">"#)
        .unwrap();
    let num_added = numbering.find(r#"<w:num w:numId="2">"#).unwrap();
    assert!(
        pic < abstract_base && abstract_base < abstract_added && abstract_added < num_added,
        "{numbering}"
    );
    let numbering_rels = zip_text(&out, "word/_rels/numbering.xml.rels");
    assert!(numbering_rels.contains(r#"Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/merged-1.png""#), "{numbering_rels}");
    assert_eq!(zip_text(&out, "word/media/merged-1.png"), "fake-bullet");
    let types = zip_text(&out, "[Content_Types].xml");
    assert!(
        types.contains(r#"PartName="/word/media/merged-1.png" ContentType="image/png""#),
        "{types}"
    );
    let document = zip_text(&out, "word/document.xml");
    assert_eq!(
        document.matches(r#"<w:numId w:val="2"/>"#).count(),
        1,
        "{document}"
    );
    assert_eq!(read(&out).unwrap().paragraphs, vec!["Base", "Rich"]);
}

#[test]
fn docx_merge_remaps_bookmarks_and_internal_anchors() {
    let base = docx_package(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:bookmarkStart w:id="5" w:name="Seal"/><w:r><w:t>Base</w:t></w:r><w:bookmarkEnd w:id="5"/></w:p><w:p><w:hyperlink w:anchor="Seal"><w:r><w:t>Jump base</w:t></w:r></w:hyperlink></w:p></w:body></w:document>"#,
    );
    let second = docx_package(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:bookmarkStart w:id="5" w:name="Seal"/><w:r><w:t>Second</w:t></w:r><w:bookmarkEnd w:id="5"/></w:p><w:p><w:hyperlink w:anchor="Seal"><w:r><w:t>Jump second</w:t></w:r></w:hyperlink></w:p></w:body></w:document>"#,
    );
    let out = temp_path("merged-bookmarks.docx");
    merge_docx(&out, &[base, second]).unwrap();
    let document = zip_text(&out, "word/document.xml");
    assert_eq!(document.matches("w:name=\"Seal\"").count(), 1, "{document}");
    assert!(
        document.contains(r#"<w:bookmarkStart w:id="6" w:name="m1_Seal">"#)
            || document.contains(r#"<w:bookmarkStart w:id="6" w:name="m1_Seal"/>"#),
        "{document}"
    );
    assert!(
        document.contains(r#"<w:bookmarkEnd w:id="6"/>"#),
        "{document}"
    );
    assert_eq!(
        document.matches("w:anchor=\"Seal\"").count(),
        1,
        "{document}"
    );
    assert_eq!(
        document.matches("w:anchor=\"m1_Seal\"").count(),
        1,
        "{document}"
    );
}

#[test]
fn docx_merge_rebinds_images_links_comments_styles_and_sections() {
    use std::io::Read as _;
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base.docx");
    let rich = dir.join("rich.docx");
    let skewed = dir.join("skewed.docx");
    let broken = dir.join("broken.docx");
    let out = dir.join("merged.docx");
    let broken_out = dir.join("broken-merged.docx");
    let png = dir.join("pixel.png");
    fs::write(&png, fake_png(2, 1)).unwrap();

    let mut base_spec = simple_docx_spec(
        vec![Block::Paragraph {
            text: "Base".into(),
            style: None,
        }],
        Some("Base header"),
    );
    base_spec.comments = vec![DocxComment {
        text: "Base note".into(),
        paragraph: 0,
        author: None,
        initials: None,
    }];
    write(&base, &base_spec).unwrap();

    let mut rich_spec = simple_docx_spec(
        vec![
            Block::Paragraph {
                text: "Rich".into(),
                style: None,
            },
            Block::Image {
                path: png.display().to_string(),
                width_cm: None,
                alt: Some("pixel".into()),
            },
        ],
        Some("Second header"),
    );
    rich_spec.footer = Some("Second footer".into());
    rich_spec.comments = vec![DocxComment {
        text: "Rich note".into(),
        paragraph: 0,
        author: None,
        initials: None,
    }];
    write(&rich, &rich_spec).unwrap();
    let document = zip_text(&rich, "word/document.xml");
    let linked = document.replace(
        r#"<w:t xml:space="preserve">Rich</w:t></w:r>"#,
        r#"<w:t xml:space="preserve">Rich</w:t></w:r><w:hyperlink r:id="rId9"><w:r><w:t>link</w:t></w:r></w:hyperlink>"#,
    );
    assert_ne!(linked, document);
    rewrite_zip_part(&rich, "word/document.xml", linked.as_bytes());
    let rels = zip_text(&rich, "word/_rels/document.xml.rels");
    let with_link = rels.replace(
        "</Relationships>",
        r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.test/rich" TargetMode="External"/></Relationships>"#,
    );
    rewrite_zip_part(&rich, "word/_rels/document.xml.rels", with_link.as_bytes());

    write(
        &skewed,
        &simple_docx_spec(
            vec![Block::Paragraph {
                text: "Skewed".into(),
                style: None,
            }],
            None,
        ),
    )
    .unwrap();
    let styles = zip_text(&skewed, "word/styles.xml");
    let normal = r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#;
    assert!(styles.contains(normal), "{styles}");
    let bold_normal = r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:rPr><w:b/></w:rPr></w:style>"#;
    rewrite_zip_part(
        &skewed,
        "word/styles.xml",
        styles.replace(normal, bold_normal).as_bytes(),
    );

    let summary = merge_docx(&out, &[base.clone(), rich, skewed]).unwrap();
    assert_eq!(summary.inputs, 3);
    assert_eq!(summary.format, "docx");
    assert_eq!(summary.paragraphs, 3);

    let mut archive = open_zip(&out).unwrap();
    let mut names = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        names.insert(
            archive
                .by_index(index)
                .unwrap()
                .name()
                .unwrap()
                .into_owned(),
        );
    }
    assert!(names.contains("word/media/merged-1.png"), "{names:?}");
    assert!(names.contains("word/header1.xml"), "{names:?}");
    assert!(names.contains("word/header2.xml"), "{names:?}");
    assert!(names.contains("word/footer1.xml"), "{names:?}");
    assert!(names.contains("word/comments.xml"), "{names:?}");
    let mut pixel = Vec::new();
    archive
        .by_name("word/media/merged-1.png")
        .unwrap()
        .read_to_end(&mut pixel)
        .unwrap();
    assert_eq!(pixel, fake_png(2, 1));
    drop(archive);

    let merged = read(&out).unwrap();
    assert_eq!(merged.paragraphs, vec!["Base", "Richlink", "Skewed"]);
    assert_eq!(merged.header.as_deref(), Some("Base header\nSecond header"));
    assert_eq!(merged.footer.as_deref(), Some("Second footer"));
    assert_eq!(merged.comments.len(), 2);
    assert_eq!(merged.comments[0].text, "Base note");
    assert_eq!(merged.comments[1].text, "Rich note");

    let document = zip_text(&out, "word/document.xml");
    assert_eq!(document.matches("<w:sectPr").count(), 3, "{document}");
    assert!(document.contains("<w:hyperlink r:id=\""), "{document}");
    assert!(
        document.contains(r#"<w:commentReference w:id="1"/>"#),
        "{document}"
    );
    assert!(
        document.contains(r#"<w:pStyle w:val="Merged1_Normal"/>"#),
        "{document}"
    );
    assert!(document.contains(r#"r:embed="rId"#), "{document}");
    assert!(!document.contains("rId9"), "{document}");

    let merged_rels = zip_text(&out, "word/_rels/document.xml.rels");
    assert!(
        merged_rels.contains("https://example.test/rich"),
        "{merged_rels}"
    );
    assert!(
        merged_rels.contains("TargetMode=\"External\""),
        "{merged_rels}"
    );
    assert!(merged_rels.contains("media/merged-1.png"), "{merged_rels}");
    assert!(merged_rels.contains("header2.xml"), "{merged_rels}");
    assert!(merged_rels.contains("footer1.xml"), "{merged_rels}");
    assert!(merged_rels.contains("comments.xml"), "{merged_rels}");

    let merged_styles = zip_text(&out, "word/styles.xml");
    assert!(merged_styles.contains("Merged1_Normal"), "{merged_styles}");
    assert!(merged_styles.contains("<w:b/>"), "{merged_styles}");
    let comments = zip_text(&out, "word/comments.xml");
    assert!(
        comments.contains("Base note") && comments.contains("Rich note"),
        "{comments}"
    );
    assert!(comments.contains(r#"<w:comment w:id="1""#), "{comments}");

    // Missing relationship targets are still refused before writing output.
    write(
        &broken,
        &simple_docx_spec(
            vec![Block::Paragraph {
                text: "Broken".into(),
                style: None,
            }],
            None,
        ),
    )
    .unwrap();
    let document = zip_text(&broken, "word/document.xml");
    let poisoned = document.replace(
        r#"<w:t xml:space="preserve">Broken</w:t></w:r>"#,
        r#"<w:t xml:space="preserve">Broken</w:t></w:r><w:hyperlink r:id="rId9"><w:r><w:t>link</w:t></w:r></w:hyperlink>"#,
    );
    assert_ne!(poisoned, document);
    rewrite_zip_part(&broken, "word/document.xml", poisoned.as_bytes());
    let error = merge_docx(&broken_out, &[base, broken]).unwrap_err();
    assert_eq!(error.code(), CODE_OFFICE_UNSUPPORTED);
    assert!(
        error.message.contains("hyperlink") || error.message.contains("relationship"),
        "{}",
        error.message
    );
    assert!(!broken_out.exists());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn docx_split_by_heading_and_blocks_preserves_package_parts() {
    let dir = temp_path("dir");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("report.docx");
    write(
        &source,
        &simple_docx_spec(
            vec![
                Block::Heading {
                    text: "One".into(),
                    level: 1,
                },
                Block::Paragraph {
                    text: "Alpha".into(),
                    style: None,
                },
                Block::Table {
                    rows: vec![vec!["cell".into()]],
                },
                Block::Heading {
                    text: "Two".into(),
                    level: 1,
                },
                Block::Paragraph {
                    text: "Beta".into(),
                    style: None,
                },
                Block::Heading {
                    text: "Three".into(),
                    level: 1,
                },
                Block::Paragraph {
                    text: "Gamma".into(),
                    style: None,
                },
            ],
            Some("Shared header"),
        ),
    )
    .unwrap();

    let heading_dir = dir.join("headings");
    let summary = split_docx(&source, &heading_dir, SplitMode::Heading(1), false).unwrap();
    assert_eq!(summary.by, "heading");
    assert_eq!(summary.parts.len(), 3);
    assert_eq!(
        heading_dir.join("report-01.docx").to_string_lossy(),
        summary.parts[0].path
    );
    let first = read(&heading_dir.join("report-01.docx")).unwrap();
    assert_eq!(first.paragraphs, vec!["One", "Alpha"]);
    assert_eq!(first.tables.len(), 1);
    assert_eq!(first.header.as_deref(), Some("Shared header"));
    assert!(
        zip_names(&heading_dir.join("report-01.docx")).contains(&"word/header1.xml".to_string())
    );
    let second = read(&heading_dir.join("report-02.docx")).unwrap();
    assert_eq!(second.paragraphs, vec!["Two", "Beta"]);
    assert_eq!(second.header.as_deref(), Some("Shared header"));
    let third = read(&heading_dir.join("report-03.docx")).unwrap();
    assert_eq!(third.paragraphs, vec!["Three", "Gamma"]);
    let document = zip_text(&heading_dir.join("report-03.docx"), "word/document.xml");
    assert_eq!(document.matches("<w:sectPr").count(), 1, "{document}");

    let block_dir = dir.join("blocks");
    let summary = split_docx(&source, &block_dir, SplitMode::Blocks(2), false).unwrap();
    assert_eq!(summary.by, "blocks");
    assert_eq!(summary.parts.len(), 4);
    let total_paragraphs: usize = summary.parts.iter().map(|part| part.paragraphs).sum();
    assert_eq!(total_paragraphs, 6);
    let second = read(&block_dir.join("report-02.docx")).unwrap();
    assert_eq!(second.paragraphs, Vec::<String>::new());
    assert_eq!(second.tables.len(), 1);
    let third = read(&block_dir.join("report-03.docx")).unwrap();
    assert_eq!(third.paragraphs, vec!["Two", "Beta"]);

    let conflict_dir = dir.join("conflict");
    fs::create_dir_all(&conflict_dir).unwrap();
    fs::write(conflict_dir.join("report-02.docx"), b"keep").unwrap();
    let error = split_docx(&source, &conflict_dir, SplitMode::Heading(1), false).unwrap_err();
    assert_eq!(error.code(), CODE_OFFICE_EXISTS);
    assert!(!conflict_dir.join("report-01.docx").exists());
    assert_eq!(
        fs::read(conflict_dir.join("report-02.docx")).unwrap(),
        b"keep"
    );

    let plain = dir.join("plain.docx");
    write(
        &plain,
        &simple_docx_spec(
            vec![Block::Paragraph {
                text: "Only body".into(),
                style: None,
            }],
            None,
        ),
    )
    .unwrap();
    let error = split_docx(&plain, &dir.join("none"), SplitMode::Heading(1), false).unwrap_err();
    assert_eq!(error.code(), CODE_OFFICE_SPEC);
    assert!(!dir.join("none").exists());
    let _ = fs::remove_dir_all(dir);
}
