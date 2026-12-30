use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::{
    read, split_xlsx, write, WriteSpec, CODE_OFFICE_EXISTS, CODE_OFFICE_FORMAT, CODE_OFFICE_SPEC,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_path(tag: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "office-xlsx-split-{tag}-{}-{}.{ext}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn workbook(tag: &str) -> PathBuf {
    let path = temp_path(tag, "xlsx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "xlsx",
        "sheets": [
            {"name": "Budget", "rows": [["Item"], ["Hosting"]]},
            {"name": "Notes", "rows": [["Owner"], ["Ada"]]},
            {"name": "Extra", "rows": [["Total"], [42]]}
        ]
    }))
    .expect("xlsx spec");
    write(&path, &spec).expect("write workbook");
    path
}

#[test]
fn xlsx_split_keeps_workbook_sheet_order_and_counts() {
    let book = workbook("order");
    let dir = temp_path("order-parts", "d");
    let _ = fs::remove_dir_all(&dir);
    let summary = split_xlsx(&book, &dir, 1, false).expect("split one sheet per part");
    assert_eq!(summary.format, "xlsx");
    assert_eq!(summary.by, "sheets");
    assert_eq!(summary.parts.len(), 3);
    for (index, expected) in ["Budget", "Notes", "Extra"].iter().enumerate() {
        let part = &summary.parts[index];
        assert_eq!(part.sheets, 1);
        let opened = read(std::path::Path::new(&part.path)).expect("read part");
        assert_eq!(opened.sheets.len(), 1);
        assert_eq!(&opened.sheets[0].name, expected);
    }
    let grouped_dir = temp_path("grouped-parts", "d");
    let _ = fs::remove_dir_all(&grouped_dir);
    let grouped = split_xlsx(&book, &grouped_dir, 2, false).expect("split two sheets per part");
    assert_eq!(grouped.parts.len(), 2);
    assert_eq!(grouped.parts[0].sheets, 2);
    assert_eq!(grouped.parts[1].sheets, 1);
    let first = read(std::path::Path::new(&grouped.parts[0].path)).expect("first part");
    let names: Vec<&str> = first
        .sheets
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect();
    assert_eq!(names, ["Budget", "Notes"]);
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&grouped_dir);
    let _ = fs::remove_file(&book);
}

#[test]
fn xlsx_split_refuses_existing_outputs_and_invalid_requests() {
    let book = workbook("guards");
    let dir = temp_path("guards-parts", "d");
    let _ = fs::remove_dir_all(&dir);
    let first = split_xlsx(&book, &dir, 1, false).expect("first split");
    let error = split_xlsx(&book, &dir, 1, false).expect_err("existing output");
    assert_eq!(error.code(), CODE_OFFICE_EXISTS, "{error}");
    assert!(error.to_string().contains("already exists"), "{error}");
    let again = split_xlsx(&book, &dir, 1, true).expect("overwrite");
    assert_eq!(again.parts.len(), first.parts.len());

    let fresh = temp_path("single-part", "d");
    let _ = fs::remove_dir_all(&fresh);
    let error = split_xlsx(&book, &fresh, 3, false).expect_err("single part");
    assert_eq!(error.code(), CODE_OFFICE_SPEC, "{error}");
    assert!(!fresh.exists());

    let other = temp_path("not-xlsx", "pptx");
    let spec: WriteSpec = serde_json::from_value(json!({
        "format": "pptx",
        "slides": [{"title": "One"}]
    }))
    .expect("pptx spec");
    write(&other, &spec).expect("write pptx");
    let error = split_xlsx(&other, &fresh, 1, false).expect_err("not xlsx");
    assert_eq!(error.code(), CODE_OFFICE_FORMAT, "{error}");
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_file(&book);
    let _ = fs::remove_file(&other);
}
