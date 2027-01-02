use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::ops::read_package;
use super::{merge_pptx, read, write, write_zip_bytes, WriteSpec, CODE_OFFICE_UNSUPPORTED};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_path(tag: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "office-pptx-merge-{tag}-{}-{}.{ext}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn fake_png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 2, 0, 0, 0]);
    bytes.extend_from_slice(&[0u8; 4]);
    bytes
}

fn presentation(tag: &str, spec: serde_json::Value) -> PathBuf {
    let path = temp_path(tag, "pptx");
    let spec: WriteSpec = serde_json::from_value(spec).expect("pptx spec");
    write(&path, &spec).expect("write presentation");
    path
}

fn rewrite_part(input: &Path, part: &str, edit: impl FnOnce(String) -> String) -> PathBuf {
    let output = temp_path("edited", "pptx");
    let mut parts = read_package(input).expect("read presentation package");
    let entry = parts
        .iter_mut()
        .find(|(name, _)| name == part)
        .expect("part exists");
    let xml = String::from_utf8(entry.1.clone()).expect("part is UTF-8");
    entry.1 = edit(xml).into_bytes();
    write_zip_bytes(&output, parts).expect("write edited package");
    output
}

#[test]
fn merge_pptx_appends_slides_images_and_notes() {
    let image = temp_path("image", "png");
    fs::write(&image, fake_png(2, 2)).expect("write png");
    let base = presentation(
        "base",
        json!({
            "format": "pptx",
            "slides": [{"title": "Base", "bullets": ["base bullet"]}]
        }),
    );
    let appendix = presentation(
        "appendix",
        json!({
            "format": "pptx",
            "slides": [
                {"title": "Appendix One", "image": {"path": image.display().to_string()}, "notes": ["speaker note"]},
                {"title": "Appendix Two", "bullets": ["second bullet"]}
            ]
        }),
    );
    let output = temp_path("merged", "pptx");
    let summary = merge_pptx(&output, &[base, appendix]).expect("merge presentations");
    assert_eq!(summary.format, "pptx");
    assert_eq!(summary.slides, Some(3));
    let readback = read(&output).expect("read merged presentation");
    let texts: Vec<Vec<String>> = readback
        .slides
        .iter()
        .map(|slide| slide.text.clone())
        .collect();
    assert_eq!(texts.len(), 3);
    assert_eq!(texts[0][0], "Base");
    assert_eq!(texts[1][0], "Appendix One");
    assert_eq!(texts[2][0], "Appendix Two");
    assert_eq!(readback.slides[1].notes, vec!["speaker note".to_string()]);
    let parts = read_package(&output).expect("read package");
    assert!(parts
        .iter()
        .any(|(name, _)| name == "ppt/media/merged-1.png"));
    assert!(parts
        .iter()
        .any(|(name, _)| name == "ppt/notesSlides/notesSlide1.xml"));
    assert!(parts
        .iter()
        .any(|(name, _)| name == "ppt/notesMasters/notesMaster1.xml"));
    let app = parts
        .iter()
        .find(|(name, _)| name == "docProps/app.xml")
        .expect("app props");
    let app = String::from_utf8(app.1.clone()).expect("app UTF-8");
    assert!(app.contains("<Slides>3</Slides>"));
    assert!(app.contains("<Notes>1</Notes>"));
}

#[test]
fn merge_pptx_imports_a_foreign_layout_with_master_and_theme() {
    let base = presentation(
        "base-layout",
        json!({
            "format": "pptx",
            "slides": [{"title": "Base"}]
        }),
    );
    let source = presentation(
        "source-layout",
        json!({
            "format": "pptx",
            "slides": [{"title": "Elsewhere"}, {"title": "Elsewhere Two"}]
        }),
    );
    let foreign = rewrite_part(&source, "ppt/slideLayouts/slideLayout1.xml", |xml| {
        xml.replace(r#"<p:cSld name="Blank">"#, r#"<p:cSld name="Wide Custom">"#)
    });
    let output = temp_path("layout-imported", "pptx");
    let summary = merge_pptx(&output, &[base, foreign]).expect("merge foreign layout");
    assert_eq!(summary.slides, Some(3));
    let readback = read(&output).expect("read merged presentation");
    assert_eq!(readback.slides[1].text[0], "Elsewhere");
    assert_eq!(readback.slides[2].text[0], "Elsewhere Two");
    let parts = read_package(&output).expect("read package");
    let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"ppt/slideLayouts/slideLayout2.xml"));
    assert!(names.contains(&"ppt/slideMasters/slideMaster2.xml"));
    assert!(names.contains(&"ppt/theme/theme2.xml"));
    assert_eq!(
        names
            .iter()
            .filter(|name| name.starts_with("ppt/slideLayouts/slideLayout"))
            .count(),
        2
    );
    assert_eq!(
        names
            .iter()
            .filter(|name| name.starts_with("ppt/slideMasters/slideMaster"))
            .count(),
        2
    );
    let slide_rels = parts
        .iter()
        .find(|(name, _)| name == "ppt/slides/_rels/slide2.xml.rels")
        .expect("appended slide rels");
    let slide_rels = String::from_utf8(slide_rels.1.clone()).expect("slide rels UTF-8");
    assert!(slide_rels.contains("slideLayout2.xml"));
    let presentation = parts
        .iter()
        .find(|(name, _)| name == "ppt/presentation.xml")
        .expect("presentation");
    let presentation = String::from_utf8(presentation.1.clone()).expect("presentation UTF-8");
    assert_eq!(presentation.matches("<p:sldMasterId ").count(), 2);
    let master_rels = parts
        .iter()
        .find(|(name, _)| name == "ppt/slideMasters/_rels/slideMaster2.xml.rels")
        .expect("imported master rels");
    let master_rels = String::from_utf8(master_rels.1.clone()).expect("master rels UTF-8");
    assert!(master_rels.contains("slideLayout2.xml"));
    assert!(master_rels.contains("theme2.xml"));
    let master = parts
        .iter()
        .find(|(name, _)| name == "ppt/slideMasters/slideMaster2.xml")
        .expect("imported master");
    let master = String::from_utf8(master.1.clone()).expect("master UTF-8");
    assert_eq!(master.matches("<p:sldLayoutId ").count(), 1);
    assert!(master.contains("<p:sldLayoutIdLst><p:sldLayoutId id=\""));
    let content_types = parts
        .iter()
        .find(|(name, _)| name == "[Content_Types].xml")
        .expect("content types");
    let content_types = String::from_utf8(content_types.1.clone()).expect("content types UTF-8");
    assert!(content_types.contains("/ppt/slideLayouts/slideLayout2.xml"));
    assert!(content_types.contains("/ppt/slideMasters/slideMaster2.xml"));
    assert!(content_types.contains("/ppt/theme/theme2.xml"));
}

#[test]
fn merge_pptx_refuses_unsupported_slide_relationships_without_writing() {
    let base = presentation(
        "base-rel",
        json!({
            "format": "pptx",
            "slides": [{"title": "Base"}]
        }),
    );
    let source = presentation(
        "source-rel",
        json!({
            "format": "pptx",
            "slides": [{"title": "OLE slide"}]
        }),
    );
    let ole = rewrite_part(&source, "ppt/slides/_rels/slide1.xml.rels", |xml| {
        xml.replace(
            "</Relationships>",
            r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="../embeddings/oleObject1.bin"/></Relationships>"#,
        )
    });
    let output = temp_path("rel-refused", "pptx");
    let error = merge_pptx(&output, &[base, ole]).expect_err("OLE must be refused");
    assert_eq!(error.code, CODE_OFFICE_UNSUPPORTED);
    assert!(error.message.contains("oleObject"));
    assert!(!output.exists(), "refused merge must not write output");
}

fn rewrite_package(input: &Path, edit: impl FnOnce(&mut Vec<(String, Vec<u8>)>)) -> PathBuf {
    let output = temp_path("rewritten", "pptx");
    let mut parts = read_package(input).expect("read presentation package");
    edit(&mut parts);
    write_zip_bytes(&output, parts).expect("write edited package");
    output
}

fn part_text<'a>(parts: &'a [(String, Vec<u8>)], name: &str) -> &'a str {
    let bytes = parts
        .iter()
        .find(|(entry, _)| entry == name)
        .map(|(_, bytes)| bytes.as_slice())
        .unwrap_or_else(|| panic!("part {name} exists"));
    std::str::from_utf8(bytes).expect("part is UTF-8")
}

#[test]
fn merge_pptx_imports_charts_with_embedded_workbooks_and_style_parts() {
    let base = presentation(
        "base-chart",
        json!({
            "format": "pptx",
            "slides": [{"title": "Base"}]
        }),
    );
    let source = presentation(
        "source-chart",
        json!({
            "format": "pptx",
            "slides": [{"title": "Chart slide"}]
        }),
    );
    let workbook = b"PK\x03\x04embedded-chart-workbook".to_vec();
    let expected_workbook = workbook.clone();
    let chart = rewrite_package(&source, move |parts| {
        let slide = parts
            .iter_mut()
            .find(|(name, _)| name == "ppt/slides/slide1.xml")
            .expect("slide part");
        let xml = String::from_utf8(slide.1.clone()).expect("slide UTF-8");
        slide.1 = xml
            .replace(
                "</p:spTree>",
                r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="4" name="Chart 4"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="5000000" cy="3000000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rId9"/></a:graphicData></a:graphic></p:graphicFrame></p:spTree>"#,
            )
            .into_bytes();
        let rels = parts
            .iter_mut()
            .find(|(name, _)| name == "ppt/slides/_rels/slide1.xml.rels")
            .expect("slide rels");
        let xml = String::from_utf8(rels.1.clone()).expect("rels UTF-8");
        rels.1 = xml
            .replace(
                "</Relationships>",
                r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/></Relationships>"#,
            )
            .into_bytes();
        parts.push((
            "ppt/charts/chart1.xml".to_string(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><c:chart><c:plotArea><c:layout/></c:plotArea></c:chart><c:externalData r:id="rId1"/></c:chartSpace>"#
                .as_bytes()
                .to_vec(),
        ));
        parts.push((
            "ppt/charts/_rels/chart1.xml.rels".to_string(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/package" Target="../embeddings/Microsoft_Excel_Sheet1.xlsx"/><Relationship Id="rId2" Type="http://schemas.microsoft.com/office/2011/relationships/chartStyle" Target="style1.xml"/><Relationship Id="rId3" Type="http://schemas.microsoft.com/office/2011/relationships/chartColorStyle" Target="colors1.xml"/></Relationships>"#
                .as_bytes()
                .to_vec(),
        ));
        parts.push((
            "ppt/charts/style1.xml".to_string(),
            b"<chartStyle/>".to_vec(),
        ));
        parts.push((
            "ppt/charts/colors1.xml".to_string(),
            b"<chartColorStyle/>".to_vec(),
        ));
        parts.push((
            "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx".to_string(),
            workbook,
        ));
        let content_types = parts
            .iter_mut()
            .find(|(name, _)| name == "[Content_Types].xml")
            .expect("content types");
        let xml = String::from_utf8(content_types.1.clone()).expect("content types UTF-8");
        content_types.1 = xml
            .replace(
                "</Types>",
                r#"<Override PartName="/ppt/charts/chart1.xml" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/><Override PartName="/ppt/charts/style1.xml" ContentType="application/vnd.ms-office.chartstyle+xml"/><Override PartName="/ppt/charts/colors1.xml" ContentType="application/vnd.ms-office.chartcolorstyle+xml"/></Types>"#,
            )
            .into_bytes();
    });
    let output = temp_path("chart-imported", "pptx");
    let summary = merge_pptx(&output, &[base, chart]).expect("merge chart slide");
    assert_eq!(summary.slides, Some(2));
    let readback = read(&output).expect("read merged presentation");
    assert_eq!(readback.slides[1].text[0], "Chart slide");
    let parts = read_package(&output).expect("read package");
    let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"ppt/charts/chart1.xml"));
    assert!(names.contains(&"ppt/charts/_rels/chart1.xml.rels"));
    assert!(names.contains(&"ppt/charts/style1.xml"));
    assert!(names.contains(&"ppt/charts/colors1.xml"));
    assert!(names.contains(&"ppt/embeddings/merged-1.xlsx"));
    let copied_workbook = parts
        .iter()
        .find(|(name, _)| name == "ppt/embeddings/merged-1.xlsx")
        .map(|(_, bytes)| bytes.as_slice())
        .expect("embedded workbook");
    assert_eq!(copied_workbook, expected_workbook.as_slice());
    let slide_rels = part_text(&parts, "ppt/slides/_rels/slide2.xml.rels");
    assert!(slide_rels.contains(r#"Id="rId9""#));
    assert!(slide_rels.contains(r#"Target="../charts/chart1.xml""#));
    let chart_rels = part_text(&parts, "ppt/charts/_rels/chart1.xml.rels");
    assert!(chart_rels.contains(r#"Target="../embeddings/merged-1.xlsx""#));
    assert!(chart_rels.contains(r#"Target="style1.xml""#));
    assert!(chart_rels.contains(r#"Target="colors1.xml""#));
    let content_types = part_text(&parts, "[Content_Types].xml");
    assert!(
        content_types.contains(r#"PartName="/ppt/charts/chart1.xml""#),
        "chart content type override missing: {content_types}"
    );
    assert!(content_types.contains(r#"PartName="/ppt/charts/style1.xml""#));
    assert!(content_types.contains(r#"PartName="/ppt/charts/colors1.xml""#));
    assert!(content_types.contains(r#"Extension="xlsx""#));
}
