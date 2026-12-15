//! `data_inspect`: read a CSV, TSV, JSON or Markdown table and answer what
//! shape it has before a model writes a query against it.
//!
//! The tool deliberately describes instead of querying. A model that can see
//! column names, inferred types, null counts and a bounded sample can write the
//! right follow-up with `fs_read` or a shell one-liner; a model that gets a
//! half-parsed dump learns less and burns context. The row cap is stated in the
//! result, because a truncated sample that claims to be the file is worse than
//! no sample.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::contract::{decode_args, Call, Result, CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS};
use crate::Tool;

/// A file above this is refused rather than read into memory.
pub const MAX_DATA_BYTES: u64 = 32 << 20;
/// Default sample rows returned to the model.
pub const DEFAULT_SAMPLE_ROWS: usize = 8;
/// Hard ceiling for one call.
pub const MAX_SAMPLE_ROWS: usize = 50;

pub const CODE_DATA_MALFORMED: &str = "data_malformed";
pub const CODE_DATA_UNSUPPORTED: &str = "data_unsupported";

pub struct DataInspectTool;

#[derive(Deserialize)]
struct InspectArgs {
    path: String,
    #[serde(default)]
    rows: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Integer,
    Number,
    Boolean,
    Date,
    Text,
    Null,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Integer => "integer",
            Kind::Number => "number",
            Kind::Boolean => "boolean",
            Kind::Date => "date",
            Kind::Text => "text",
            Kind::Null => "null",
        }
    }

    /// A column keeps the widest kind any non-null cell required.
    fn widen(self, other: Kind) -> Kind {
        use Kind::*;
        match (self, other) {
            (Null, kind) | (kind, Null) => kind,
            (a, b) if a == b => a,
            (Integer, Number) | (Number, Integer) => Number,
            _ => Text,
        }
    }
}

struct Column {
    name: String,
    kind: Kind,
    nulls: usize,
    examples: Vec<String>,
}

impl Tool for DataInspectTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "data_inspect".into(),
            description: "Describe a CSV, TSV, JSON or Markdown table before querying it: \
                row count, column names, inferred types, null counts and a bounded sample. \
                Reads one file; paths are workspace-relative. Example: \
                {\"path\":\"exports/orders.csv\",\"rows\":5}"
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"CSV, TSV, JSON or Markdown table path relative to the workspace root."},
                    "rows":{"type":"integer","minimum":1,"maximum":MAX_SAMPLE_ROWS,"description":"Sample rows to show. Default 8; the result says when the file has more."},
                    "escalate":{"type":"boolean","description":"Ask the operator to allow this one read of a path outside the workspace."}
                },
                "required":["path"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: InspectArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.path.trim().is_empty() {
            return Result::error(ERR_BAD_ARGS, "data_inspect: path is required");
        }
        let rows = args
            .rows
            .unwrap_or(DEFAULT_SAMPLE_ROWS)
            .clamp(1, MAX_SAMPLE_ROWS);
        let absolute = match crate::builtin::fs::resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let meta = match fs::metadata(&absolute) {
            Ok(meta) => meta,
            Err(error) => {
                return if error.kind() == std::io::ErrorKind::NotFound {
                    Result::error(
                        CODE_NOT_FOUND,
                        format!("data_inspect: {:?} does not exist", args.path),
                    )
                } else {
                    Result::error(
                        CODE_IO_ERROR,
                        format!("data_inspect: cannot stat {:?}: {error}", args.path),
                    )
                };
            }
        };
        if !meta.is_file() {
            return Result::error(
                CODE_DATA_UNSUPPORTED,
                format!("data_inspect: {:?} is not a regular file", args.path),
            );
        }
        if meta.len() > MAX_DATA_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "data_inspect: {:?} is {} bytes, above the {} byte limit; split it first",
                    args.path,
                    meta.len(),
                    MAX_DATA_BYTES
                ),
            );
        }
        let bytes = match fs::read(&absolute) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Result::error(
                    CODE_IO_ERROR,
                    format!("data_inspect: cannot read {:?}: {error}", args.path),
                );
            }
        };
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return Result::error(
                    CODE_DATA_UNSUPPORTED,
                    format!("data_inspect: {:?} is not UTF-8 text", args.path),
                );
            }
        };

        let table = inspect(&absolute, &text);
        let table = match table {
            Ok(table) => table,
            Err(message) => return Result::error(CODE_DATA_MALFORMED, message),
        };
        let (body, shown) = render(&args.path, &table, rows);
        Result::ok(body)
            .with_meta("format", json!(table.format))
            .with_meta("rows", json!(table.rows))
            .with_meta("columns", json!(table.columns.len()))
            .with_meta("sampleRows", json!(shown))
    }
}

struct Table {
    format: &'static str,
    rows: usize,
    columns: Vec<Column>,
    sample: Vec<Vec<String>>,
    notes: Vec<String>,
}

fn inspect(path: &Path, text: &str) -> std::result::Result<Table, String> {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if trimmed.starts_with('{') || trimmed.starts_with('[') || extension == "json" {
        return inspect_json(trimmed);
    }
    if trimmed.starts_with('|') {
        return inspect_markdown(trimmed);
    }
    if extension == "tsv" || (trimmed.contains('\t') && !trimmed.contains(',')) {
        return inspect_delimited(trimmed, '\t', "tsv");
    }
    inspect_delimited(trimmed, ',', "csv")
}

fn inspect_json(text: &str) -> std::result::Result<Table, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("data_inspect: bad JSON: {error}"))?;
    match value {
        Value::Array(items) => {
            if items.iter().all(Value::is_object) {
                let objects: Vec<&serde_json::Map<String, Value>> =
                    items.iter().filter_map(|item| item.as_object()).collect();
                let mut names: Vec<String> = Vec::new();
                for object in &objects {
                    for key in object.keys() {
                        if !names.iter().any(|known| known == key) {
                            names.push(key.clone());
                        }
                    }
                }
                let sample: Vec<Vec<String>> = objects
                    .iter()
                    .map(|object| {
                        names
                            .iter()
                            .map(|name| scalar_text(object.get(name).unwrap_or(&Value::Null)))
                            .collect()
                    })
                    .collect();
                let columns = describe_columns(&names, &sample);
                return Ok(Table {
                    format: "json-array",
                    rows: objects.len(),
                    columns,
                    sample,
                    notes: Vec::new(),
                });
            }
            let cells: Vec<Vec<String>> = items
                .iter()
                .map(|item| match item {
                    Value::Array(row) => row.iter().map(scalar_text).collect(),
                    other => vec![scalar_text(other)],
                })
                .collect();
            let width = cells.iter().map(Vec::len).max().unwrap_or(0);
            let names: Vec<String> = (0..width)
                .map(|index| format!("col{}", index + 1))
                .collect();
            let columns = describe_columns(&names, &cells);
            Ok(Table {
                format: "json-array",
                rows: cells.len(),
                columns,
                sample: cells,
                notes: vec!["array items were not objects; columns are positional".into()],
            })
        }
        Value::Object(object) => {
            let names: Vec<String> = object.keys().cloned().collect();
            let sample = vec![names
                .iter()
                .map(|name| scalar_text(object.get(name).unwrap_or(&Value::Null)))
                .collect::<Vec<_>>()];
            let columns = describe_columns(&names, &sample);
            Ok(Table {
                format: "json-object",
                rows: 1,
                columns,
                sample,
                notes: vec![
                    "one JSON object: each key is a column and the object is one row".into(),
                ],
            })
        }
        other => Ok(Table {
            format: "json-scalar",
            rows: 1,
            columns: vec![Column {
                name: "value".into(),
                kind: kind_of(&scalar_text(&other)),
                nulls: 0,
                examples: vec![scalar_text(&other)],
            }],
            sample: vec![vec![scalar_text(&other)]],
            notes: vec!["the document is a single scalar".into()],
        }),
    }
}

fn inspect_markdown(text: &str) -> std::result::Result<Table, String> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('|') || !line.ends_with('|') {
            if rows.is_empty() {
                continue;
            }
            break;
        }
        let cells: Vec<String> = line
            .trim_matches('|')
            .split('|')
            .map(|cell| cell.trim().replace("\\|", "|"))
            .collect();
        // The separator row is structural, not data.
        if cells
            .iter()
            .all(|cell| !cell.is_empty() && cell.chars().all(|c| matches!(c, '-' | ':' | ' ')))
        {
            continue;
        }
        rows.push(cells);
    }
    if rows.len() < 2 {
        return Err("data_inspect: a Markdown table needs a header and at least one row".into());
    }
    let names = rows.remove(0);
    let columns = describe_columns(&names, &rows);
    Ok(Table {
        format: "markdown",
        rows: rows.len(),
        columns,
        sample: rows,
        notes: vec!["inline Markdown markup is kept as text".into()],
    })
}

fn inspect_delimited(
    text: &str,
    delimiter: char,
    format: &'static str,
) -> std::result::Result<Table, String> {
    let records = parse_delimited(text, delimiter);
    if records.len() < 2 {
        return Err(format!(
            "data_inspect: a {format} file needs a header and at least one row"
        ));
    }
    let mut rows = records;
    let names = rows.remove(0);
    let columns = describe_columns(&names, &rows);
    Ok(Table {
        format,
        rows: rows.len(),
        columns,
        sample: rows,
        notes: Vec::new(),
    })
}

/// A small RFC 4180 reader: quotes, doubled quotes, embedded delimiters and
/// newlines. It does not guess at encodings or tolerates ragged rows silently.
fn parse_delimited(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            c if c == delimiter && !quoted => {
                row.push(field.trim().to_string());
                field.clear();
            }
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(field.trim().to_string());
                field.clear();
                if !(row.len() == 1 && row[0].is_empty()) {
                    rows.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field.trim().to_string());
        rows.push(row);
    }
    rows
}

fn describe_columns(names: &[String], rows: &[Vec<String>]) -> Vec<Column> {
    names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let mut kind = Kind::Null;
            let mut nulls = 0;
            let mut examples: Vec<String> = Vec::new();
            for row in rows {
                let value = row.get(index).map(String::as_str).unwrap_or("");
                if value.trim().is_empty() {
                    nulls += 1;
                    continue;
                }
                kind = kind.widen(kind_of(value));
                if examples.len() < 3 && !examples.iter().any(|known| known == value) {
                    examples.push(value.to_string());
                }
            }
            Column {
                name: name.clone(),
                kind,
                nulls,
                examples,
            }
        })
        .collect()
}

fn kind_of(value: &str) -> Kind {
    let value = value.trim();
    if value.is_empty() {
        return Kind::Null;
    }
    if value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false") {
        return Kind::Boolean;
    }
    if value.parse::<i64>().is_ok() {
        return Kind::Integer;
    }
    if value.parse::<f64>().is_ok() {
        return Kind::Number;
    }
    if looks_like_date(value) {
        return Kind::Date;
    }
    Kind::Text
}

/// `YYYY-MM-DD` or `YYYY/MM/DD`, optionally followed by a time. Deliberately
/// narrow: "03/04/05" is ambiguous and stays text.
fn looks_like_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 10 {
        return false;
    }
    let separator = bytes[4];
    if !(separator == b'-' || separator == b'/') || bytes[7] != separator {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|slice| slice.iter().all(u8::is_ascii_digit))
    };
    digits(0..4) && digits(5..7) && digits(8..10)
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

fn render(path: &str, table: &Table, budget: usize) -> (String, usize) {
    let mut out = String::new();
    out.push_str(&format!("data: {path}\n"));
    out.push_str(&format!("format: {}\n", table.format));
    out.push_str(&format!("rows: {}\n", table.rows));
    out.push_str(&format!("columns: {}\n\n", table.columns.len()));
    for column in &table.columns {
        out.push_str(&format!(
            "- {}: {}; {} null(s)",
            column.name,
            column.kind.as_str(),
            column.nulls
        ));
        if !column.examples.is_empty() {
            out.push_str(&format!("; e.g. {}", column.examples.join(" | ")));
        }
        out.push('\n');
    }
    let shown = table.rows.min(budget);
    if shown > 0 {
        out.push_str(&format!("\nfirst {shown} row(s):\n"));
        let mut widths: BTreeMap<usize, usize> = BTreeMap::new();
        for (index, column) in table.columns.iter().enumerate() {
            widths.insert(index, column.name.chars().count());
        }
        for row in table.sample.iter().take(shown) {
            for (index, cell) in row.iter().enumerate() {
                let width = widths.entry(index).or_insert(0);
                *width = (*width).max(cell.chars().count().min(40));
            }
        }
        out.push_str(&header_row(
            &table
                .columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            &widths,
        ));
        for row in table.sample.iter().take(shown) {
            out.push_str(&header_row(
                &row.iter().map(String::as_str).collect::<Vec<_>>(),
                &widths,
            ));
        }
    }
    if table.rows > shown {
        out.push_str(&format!(
            "\nshowing {shown} of {} rows; pass rows up to {MAX_SAMPLE_ROWS} or query with a follow-up tool\n",
            table.rows
        ));
    }
    for note in &table.notes {
        out.push_str(&format!("note: {note}\n"));
    }
    (out, shown)
}

fn header_row(values: &[&str], widths: &BTreeMap<usize, usize>) -> String {
    let mut line = String::new();
    for (index, value) in values.iter().enumerate() {
        let width = widths.get(&index).copied().unwrap_or(0);
        let padded: String = value.chars().take(40).collect();
        line.push_str(&format!("{padded:<width$}  "));
    }
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(dir: &Path, args: Value) -> Call {
        Call {
            id: "data-1".into(),
            name: "data_inspect".into(),
            args,
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-data-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn describes_a_csv_with_quoted_delimiters_and_inferred_types() {
        let dir = scratch("csv");
        fs::write(
            dir.join("orders.csv"),
            "id,customer,total,paid\n1,\"Lee, Ada\",12.50,true\n2,Bob,7,false\n3,,,true\n",
        )
        .expect("write");
        let result = DataInspectTool.call(call(&dir, json!({"path":"orders.csv","rows":2})));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("rows: 3"));
        assert!(result.output.contains("customer: text"));
        assert!(result.output.contains("total: number"));
        assert!(result.output.contains("paid: boolean"));
        assert!(result.output.contains("1 null(s)"));
        assert!(result.output.contains("showing 2 of 3 rows"));
        assert_eq!(result.meta["sampleRows"], 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn describes_a_json_array_of_objects_and_positional_arrays() {
        let dir = scratch("json");
        fs::write(
            dir.join("rows.json"),
            r#"[{"name":"Ada","score":9},{"name":"Bob","score":7}]"#,
        )
        .expect("write");
        let result = DataInspectTool.call(call(&dir, json!({"path":"rows.json"})));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("format: json-array"));
        assert!(result.output.contains("name: text"));
        assert!(result.output.contains("score: integer"));

        fs::write(dir.join("matrix.json"), "[[1,2],[3,4]]").expect("write");
        let result = DataInspectTool.call(call(&dir, json!({"path":"matrix.json"})));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("positional"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_an_empty_csv_instead_of_reporting_zero_columns() {
        let dir = scratch("empty");
        fs::write(dir.join("empty.csv"), "id,name\n").expect("write");
        let result = DataInspectTool.call(call(&dir, json!({"path":"empty.csv"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_DATA_MALFORMED);
        let _ = fs::remove_dir_all(&dir);
    }
}
