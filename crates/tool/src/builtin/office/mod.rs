//! Native OOXML DOCX/XLSX/PPTX support and the model-facing Office tools.
//!
//! `fmt` is the pure-Rust package layer (zip + direct XML, no Office engine,
//! no Python, no network); `tools` wraps it as `office_read`, `office_write`,
//! `office_edit`, `office_merge` and `office_split`. The CLI's `h-agent office`
//! command reuses the same `fmt` module, so the command and the built-in tools
//! cannot drift apart.

#[path = "fmt.rs"]
pub mod fmt;
#[path = "tools.rs"]
pub mod tools;

pub use fmt::{
    merge_docx, split_docx, EditSummary, MergeSummary, OfficeError, OfficeResult, OfficeSummary,
    SplitMode, SplitPart, SplitSummary, WriteSpec,
};
pub use tools::{
    OfficeEditTool, OfficeMergeTool, OfficeReadTool, OfficeSplitTool, OfficeWriteTool, EDIT_NAME,
    MERGE_NAME, READ_NAME, SPLIT_NAME, WRITE_NAME,
};
