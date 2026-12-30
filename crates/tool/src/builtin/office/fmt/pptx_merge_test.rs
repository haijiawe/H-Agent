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
fn merge_pptx_refuses_a_layout_name_absent_from_the_base() {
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
            "slides": [{"title": "Elsewhere"}]
        }),
    );
    let foreign = rewrite_part(&source, "ppt/slideLayouts/slideLayout1.xml", |xml| {
        xml.replace(r#"<p:cSld name="Blank">"#, r#"<p:cSld name="Wide Custom">"#)
    });
    let output = temp_path("layout-refused", "pptx");
    let error = merge_pptx(&output, &[base, foreign]).expect_err("layout must be refused");
    assert_eq!(error.code, CODE_OFFICE_UNSUPPORTED);
    assert!(!output.exists(), "refused merge must not write output");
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
            "slides": [{"title": "Chart slide"}]
        }),
    );
    let chart = rewrite_part(&source, "ppt/slides/_rels/slide1.xml.rels", |xml| {
        xml.replace(
            "</Relationships>",
            r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/></Relationships>"#,
        )
    });
    let output = temp_path("rel-refused", "pptx");
    let error = merge_pptx(&output, &[base, chart]).expect_err("charts must be refused");
    assert_eq!(error.code, CODE_OFFICE_UNSUPPORTED);
    assert!(error.message.contains("chart"));
    assert!(!output.exists(), "refused merge must not write output");
}
