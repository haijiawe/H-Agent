use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::{
    read, split_pptx, write, WriteSpec, CODE_OFFICE_EXISTS, CODE_OFFICE_FORMAT, CODE_OFFICE_SPEC,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_path(tag: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "office-pptx-split-{tag}-{}-{}.{ext}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn deck(tag: &str) -> PathBuf {
    let path = temp_path(tag, "pptx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "pptx",
        "slides": [
            {"title": "One", "bullets": ["first"]},
            {"title": "Two", "bullets": ["second"]},
            {"title": "Three", "bullets": ["third"]}
        ]
    }))
    .expect("pptx spec");
    write(&path, &spec).expect("write deck");
    path
}

#[test]
fn pptx_split_keeps_presentation_slide_order_and_counts() {
    let deck = deck("order");
    let dir = temp_path("order-parts", "d");
    let _ = fs::remove_dir_all(&dir);
    let summary = split_pptx(&deck, &dir, 1, false).expect("split one per part");
    assert_eq!(summary.format, "pptx");
    assert_eq!(summary.by, "slides");
    assert_eq!(summary.parts.len(), 3);
    for (index, expected) in ["One", "Two", "Three"].iter().enumerate() {
        let part = &summary.parts[index];
        assert_eq!(part.slides, 1);
        let opened = read(std::path::Path::new(&part.path)).expect("read part");
        assert_eq!(opened.slides.len(), 1);
        assert!(
            opened.slides[0].text.iter().any(|text| text == expected),
            "{:?}",
            opened.slides[0].text
        );
    }
    let two_dir = temp_path("two-parts", "d");
    let _ = fs::remove_dir_all(&two_dir);
    let grouped = split_pptx(&deck, &two_dir, 2, false).expect("split two per part");
    assert_eq!(grouped.parts.len(), 2);
    assert_eq!(grouped.parts[0].slides, 2);
    assert_eq!(grouped.parts[1].slides, 1);
    let first = read(std::path::Path::new(&grouped.parts[0].path)).expect("first part");
    assert_eq!(first.slides.len(), 2);
    assert!(first.slides[0].text.iter().any(|text| text == "One"));
    assert!(first.slides[1].text.iter().any(|text| text == "Two"));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&two_dir);
    let _ = fs::remove_file(&deck);
}

#[test]
fn pptx_split_refuses_existing_outputs_and_invalid_requests() {
    let deck = deck("guards");
    let dir = temp_path("guards-parts", "d");
    let _ = fs::remove_dir_all(&dir);
    let first = split_pptx(&deck, &dir, 1, false).expect("first split");
    let error = split_pptx(&deck, &dir, 1, false).expect_err("existing output");
    assert_eq!(error.code(), CODE_OFFICE_EXISTS, "{error}");
    assert!(error.to_string().contains("already exists"), "{error}");
    let again = split_pptx(&deck, &dir, 1, true).expect("overwrite");
    assert_eq!(again.parts.len(), first.parts.len());

    let fresh = temp_path("single-part", "d");
    let _ = fs::remove_dir_all(&fresh);
    let error = split_pptx(&deck, &fresh, 3, false).expect_err("single part");
    assert_eq!(error.code(), CODE_OFFICE_SPEC, "{error}");
    assert!(!fresh.exists());

    let other = temp_path("not-pptx", "xlsx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "xlsx",
        "sheets": [{"name": "S", "rows": [["x"]]}]
    }))
    .expect("xlsx spec");
    write(&other, &spec).expect("write xlsx");
    let error = split_pptx(&other, &fresh, 1, false).expect_err("not pptx");
    assert_eq!(error.code(), CODE_OFFICE_FORMAT, "{error}");
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_file(&deck);
    let _ = fs::remove_file(&other);
}
