//! `data_inspect` and `data_query`: read a CSV, TSV, JSON, JSONL or Markdown
//! table, or one table/view of a SQLite database, describe its shape, and run
//! bounded filter / group / aggregate / sort queries over it without a shell
//! round trip.
//!
//! `data_inspect` deliberately describes instead of querying. A model that can
//! see column names, inferred types, null counts and a bounded sample knows
//! which follow-up query to write. `data_query` is that follow-up: the same
//! parser feeds both tools, so the columns `data_inspect` reports are the ones
//! `data_query` filters by, and the row cap is stated in the result because a
//! truncated table that claims to be the file is worse than no table.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::contract::{decode_args, Call, Result, CODE_IO_ERROR, CODE_NOT_FOUND, ERR_BAD_ARGS};
use crate::Tool;

mod query;
pub use query::DataQueryTool;

/// A file above this is refused rather than read into memory.
pub const MAX_DATA_BYTES: u64 = 32 << 20;
/// Default sample rows returned to the model.
pub const DEFAULT_SAMPLE_ROWS: usize = 8;
/// Hard ceiling for one call.
pub const MAX_SAMPLE_ROWS: usize = 50;
/// SQLite tables are read through a bounded SELECT; larger tables are refused
/// for queries that would silently look complete.
pub const MAX_SQLITE_ROWS: usize = 50_000;
/// Text tables above `MAX_DATA_BYTES` are streamed row by row into the same
/// bounded prefix: this many data rows at most, with a note saying so.
pub const MAX_STREAM_ROWS: usize = 50_000;
/// Wall-clock ceiling for one raw read-only SQL query when the caller has no
/// tighter deadline; a progress handler interrupts runaway queries.
pub const SQLITE_SQL_TIMEOUT: Duration = Duration::from_secs(5);

const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";

pub const CODE_DATA_MALFORMED: &str = "data_malformed";
pub const CODE_DATA_UNSUPPORTED: &str = "data_unsupported";

pub struct DataInspectTool;

#[derive(Deserialize)]
struct InspectArgs {
    path: String,
    #[serde(default)]
    rows: Option<usize>,
    #[serde(default)]
    table: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Integer,
    Number,
    Boolean,
    Date,
    Text,
    Null,
}

impl Kind {
    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, Kind::Integer | Kind::Number)
    }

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

pub(crate) struct Column {
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) nulls: usize,
    pub(crate) examples: Vec<String>,
}

impl Tool for DataInspectTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "data_inspect".into(),
            description: "Describe a CSV, TSV, JSON, JSONL or Markdown table, or one table/view \
                of a SQLite database, before querying it: row count, column names, inferred types, \
                null counts, numeric outlier counts (IQR fences) and a bounded sample. Reads one \
                file read-only; paths are workspace-relative. \
                Example: {\"path\":\"exports/orders.csv\",\"rows\":5}"
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string","description":"CSV, TSV, JSON, JSONL or Markdown table, or SQLite database path relative to the workspace root."},
                    "table":{"type":"string","description":"SQLite table or view name. Optional even for SQLite: defaults to the first table and the note lists all of them."},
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
        let rows = args
            .rows
            .unwrap_or(DEFAULT_SAMPLE_ROWS)
            .clamp(1, MAX_SAMPLE_ROWS);
        let (_absolute, table) =
            match load(&call, &args.path, "data_inspect", args.table.as_deref()) {
                Ok(loaded) => loaded,
                Err(result) => return result,
            };
        let (body, shown) = render(&args.path, &table, rows);
        Result::ok(body)
            .with_meta("format", json!(table.format))
            .with_meta("rows", json!(table.rows))
            .with_meta("columns", json!(table.columns.len()))
            .with_meta("sampleRows", json!(shown))
            .with_meta("outliers", outlier_meta(&table))
    }
}

/// Resolve a workspace-relative data path and require an existing regular file.
pub(crate) fn resolve_existing_file(
    call: &Call,
    raw_path: &str,
    tool: &str,
) -> std::result::Result<PathBuf, Result> {
    if raw_path.trim().is_empty() {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!("{tool}: path is required"),
        ));
    }
    let absolute = crate::builtin::fs::resolve_path(call, raw_path)?;
    let meta = match fs::metadata(&absolute) {
        Ok(meta) => meta,
        Err(error) => {
            return Err(if error.kind() == std::io::ErrorKind::NotFound {
                Result::error(
                    CODE_NOT_FOUND,
                    format!("{tool}: {:?} does not exist", raw_path),
                )
            } else {
                Result::error(
                    CODE_IO_ERROR,
                    format!("{tool}: cannot stat {:?}: {error}", raw_path),
                )
            });
        }
    };
    if !meta.is_file() {
        return Err(Result::error(
            CODE_DATA_UNSUPPORTED,
            format!("{tool}: {:?} is not a regular file", raw_path),
        ));
    }
    Ok(absolute)
}

/// Read and parse one data file for a tool: workspace-resolved path, size and
/// UTF-8 guards, then the shared CSV/TSV/JSON/JSONL/Markdown parser or the
/// read-only SQLite loader.
pub(crate) fn load(
    call: &Call,
    raw_path: &str,
    tool: &str,
    table: Option<&str>,
) -> std::result::Result<(PathBuf, Table), Result> {
    let absolute = resolve_existing_file(call, raw_path, tool)?;
    let meta = fs::metadata(&absolute).map_err(|error| {
        Result::error(
            CODE_IO_ERROR,
            format!("{tool}: cannot stat {:?}: {error}", raw_path),
        )
    })?;
    let extension = absolute
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if meta.len() > MAX_DATA_BYTES {
        if matches!(extension.as_str(), "csv" | "tsv" | "jsonl" | "ndjson") {
            let table = load_streamed(&absolute, raw_path, tool, &extension)?;
            return Ok((absolute, table));
        }
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!(
                "{tool}: {:?} is {} bytes, above the {} byte limit; split it first",
                raw_path,
                meta.len(),
                MAX_DATA_BYTES
            ),
        ));
    }
    let bytes = match fs::read(&absolute) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Err(Result::error(
                CODE_IO_ERROR,
                format!("{tool}: cannot read {:?}: {error}", raw_path),
            ));
        }
    };
    if bytes.starts_with(SQLITE_MAGIC) {
        return match load_sqlite(&absolute, raw_path, tool, table) {
            Ok(table) => Ok((absolute, table)),
            Err(result) => Err(result),
        };
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            return Err(Result::error(
                CODE_DATA_UNSUPPORTED,
                format!("{tool}: {:?} is not UTF-8 text", raw_path),
            ));
        }
    };
    match inspect(&absolute, &text) {
        Ok(table) => Ok((absolute, table)),
        Err(message) => Err(Result::error(
            CODE_DATA_MALFORMED,
            message.replacen("data_inspect:", &format!("{tool}:"), 1),
        )),
    }
}

fn load_streamed(
    absolute: &Path,
    raw_path: &str,
    tool: &str,
    extension: &str,
) -> std::result::Result<Table, Result> {
    let failure = |kind: &str, detail: String| Result::error(kind, format!("{tool}: {detail}"));
    let file = fs::File::open(absolute).map_err(|error| {
        failure(
            CODE_IO_ERROR,
            format!("cannot open {:?}: {error}", raw_path),
        )
    })?;
    let reader = BufReader::new(file);
    let (mut table, truncated) = match extension {
        "jsonl" | "ndjson" => {
            stream_jsonl(reader, MAX_STREAM_ROWS).map_err(|(kind, detail)| failure(kind, detail))?
        }
        "tsv" => stream_delimited(reader, b'\t', "tsv", MAX_STREAM_ROWS)
            .map_err(|(kind, detail)| failure(kind, detail))?,
        _ => stream_delimited(reader, b',', "csv", MAX_STREAM_ROWS)
            .map_err(|(kind, detail)| failure(kind, detail))?,
    };
    if truncated {
        table.notes.push(format!(
            "streamed large file: only the first {MAX_STREAM_ROWS} rows were read; aggregates, outliers and samples cover that prefix (the file has more rows)"
        ));
    } else {
        table.notes.push(format!(
            "streamed large file: read all {} rows without buffering the whole file",
            table.rows
        ));
    }
    Ok(table)
}

fn stream_jsonl(
    reader: impl BufRead,
    max_rows: usize,
) -> std::result::Result<(Table, bool), (&'static str, String)> {
    let mut reader = reader;
    let mut items: Vec<Value> = Vec::new();
    let mut line = String::new();
    let mut line_no = 0usize;
    let mut truncated = false;
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| (CODE_IO_ERROR, format!("cannot read: {error}")))?;
        if read == 0 {
            break;
        }
        line_no += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if items.len() >= max_rows {
            truncated = true;
            break;
        }
        let value: Value = serde_json::from_str(trimmed).map_err(|error| {
            (
                CODE_DATA_MALFORMED,
                format!("JSONL line {line_no}: invalid JSON: {error}"),
            )
        })?;
        items.push(value);
    }
    if items.is_empty() {
        return Err((
            CODE_DATA_MALFORMED,
            "a JSONL file needs at least one JSON value".into(),
        ));
    }
    let mut table = table_from_array(items, "jsonl");
    table.notes.push("one JSON value per line".into());
    Ok((table, truncated))
}

fn finish_stream_field(
    row: &mut Vec<String>,
    field: &mut Vec<u8>,
) -> std::result::Result<(), (&'static str, String)> {
    let text = std::str::from_utf8(field)
        .map_err(|_| (CODE_DATA_UNSUPPORTED, "file is not UTF-8 text".to_string()))?
        .trim()
        .to_string();
    field.clear();
    row.push(text);
    Ok(())
}

fn stream_delimited(
    reader: impl BufRead,
    delimiter: u8,
    format: &'static str,
    max_rows: usize,
) -> std::result::Result<(Table, bool), (&'static str, String)> {
    let mut bytes = reader.bytes().peekable();
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field: Vec<u8> = Vec::new();
    let mut quoted = false;
    while let Some(next) = bytes.next() {
        let byte = next.map_err(|error| (CODE_IO_ERROR, format!("cannot read: {error}")))?;
        if quoted && byte == b'"' && bytes.peek().is_some_and(|peek| matches!(peek, Ok(b'"'))) {
            bytes.next();
            field.push(b'"');
            continue;
        }
        if byte == b'"' {
            quoted = !quoted;
            continue;
        }
        if byte == delimiter && !quoted {
            finish_stream_field(&mut row, &mut field)?;
            continue;
        }
        if byte == b'\r' && !quoted {
            continue;
        }
        if byte == b'\n' && !quoted {
            finish_stream_field(&mut row, &mut field)?;
            let blank = row.len() == 1 && row[0].is_empty();
            if blank {
                row.clear();
            } else {
                records.push(std::mem::take(&mut row));
                if records.len() >= max_rows + 2 {
                    break;
                }
            }
            continue;
        }
        field.push(byte);
    }
    if !field.is_empty() || !row.is_empty() {
        finish_stream_field(&mut row, &mut field)?;
        records.push(row);
    }
    if records.len() < 2 {
        return Err((
            CODE_DATA_MALFORMED,
            format!("a {format} file needs a header and at least one row"),
        ));
    }
    let mut rows = records;
    let names = rows.remove(0);
    let truncated = rows.len() > max_rows;
    if truncated {
        rows.truncate(max_rows);
    }
    let columns = describe_columns(&names, &rows);
    Ok((
        Table {
            format,
            rows: rows.len(),
            columns,
            sample: rows,
            notes: Vec::new(),
        },
        truncated,
    ))
}

fn load_sqlite(
    absolute: &Path,
    raw_path: &str,
    tool: &str,
    wanted: Option<&str>,
) -> std::result::Result<Table, Result> {
    let failure = |kind: &str, detail: String| Result::error(kind, format!("{tool}: {detail}"));
    let connection = rusqlite::Connection::open_with_flags(
        absolute,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        failure(
            CODE_DATA_MALFORMED,
            format!("cannot open SQLite database {raw_path:?}: {error}"),
        )
    })?;
    // Defence in depth: the connection is already read-only.
    let _ = connection.pragma_update(None, "query_only", "ON");

    let table_names: Vec<String> = {
        let mut statement = connection
            .prepare(
                "SELECT name FROM sqlite_master \
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name",
            )
            .map_err(|error| {
                failure(
                    CODE_DATA_MALFORMED,
                    format!("{raw_path:?} is not a readable SQLite database: {error}"),
                )
            })?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| {
                failure(CODE_DATA_MALFORMED, format!("cannot list tables: {error}"))
            })?;
        let mut names = Vec::new();
        for name in rows {
            names.push(name.map_err(|error| {
                failure(CODE_DATA_MALFORMED, format!("cannot list tables: {error}"))
            })?);
        }
        names
    };
    if table_names.is_empty() {
        return Err(failure(
            CODE_DATA_UNSUPPORTED,
            format!("{raw_path:?} has no user tables or views"),
        ));
    }
    let chosen = match wanted.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => {
            if !table_names.iter().any(|known| known == name) {
                return Err(failure(
                    CODE_DATA_UNSUPPORTED,
                    format!(
                        "SQLite table/view {name:?} not found in {raw_path:?}; available: {}",
                        table_names.join(", ")
                    ),
                ));
            }
            name.to_string()
        }
        None => table_names[0].clone(),
    };
    let quoted = format!("\"{}\"", chosen.replace('"', "\"\""));
    let mut statement = connection
        .prepare(&format!(
            "SELECT * FROM {quoted} LIMIT {}",
            MAX_SQLITE_ROWS + 1
        ))
        .map_err(|error| {
            failure(
                CODE_DATA_MALFORMED,
                format!("cannot read SQLite table {chosen:?}: {error}"),
            )
        })?;
    let column_names: Vec<String> = statement.column_names().map(str::to_string).collect();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut truncated = false;
    let mut cursor = statement.query([]).map_err(|error| {
        failure(
            CODE_DATA_MALFORMED,
            format!("cannot query SQLite table {chosen:?}: {error}"),
        )
    })?;
    while let Some(row) = cursor.next().map_err(|error| {
        failure(
            CODE_DATA_MALFORMED,
            format!("cannot read SQLite table {chosen:?}: {error}"),
        )
    })? {
        if rows.len() >= MAX_SQLITE_ROWS {
            truncated = true;
            break;
        }
        let mut cells = Vec::with_capacity(column_names.len());
        for index in 0..column_names.len() {
            let value = row.get_ref(index).map_err(|error| {
                failure(
                    CODE_DATA_MALFORMED,
                    format!("cannot decode SQLite cell: {error}"),
                )
            })?;
            cells.push(sqlite_cell(value));
        }
        rows.push(cells);
    }
    drop(cursor);
    drop(statement);
    drop(connection);

    let columns = describe_columns(&column_names, &rows);
    let mut notes = vec![format!(
        "SQLite table {chosen:?}; available: {}",
        table_names.join(", ")
    )];
    if truncated {
        notes.push(format!(
            "only the first {MAX_SQLITE_ROWS} rows were read; aggregate results cover that prefix"
        ));
    }
    Ok(Table {
        format: "sqlite",
        rows: rows.len(),
        columns,
        sample: rows,
        notes,
    })
}

fn sqlite_cell(value: rusqlite::types::ValueRef<'_>) -> String {
    use rusqlite::types::ValueRef;
    match value {
        ValueRef::Null => String::new(),
        ValueRef::Integer(number) => number.to_string(),
        ValueRef::Real(number) => {
            if number == 0.0 {
                "0".into()
            } else if number.fract() == 0.0 && number.abs() < 1e15 {
                format!("{}", number as i64)
            } else {
                number.to_string()
            }
        }
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        ValueRef::Blob(bytes) if bytes.len() <= 32 => {
            let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            format!("x'{hex}'")
        }
        ValueRef::Blob(bytes) => format!("<blob {} bytes>", bytes.len()),
    }
}

pub(crate) struct SqliteSqlResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub truncated: bool,
}

/// Run one read-only SQL statement against a SQLite file for `data_query`.
///
/// Defence in depth: read-only connection, `query_only`, defensive config, an
/// authorizer that only allows SELECT/READ/FUNCTION/RECURSIVE, and a progress
/// handler that interrupts runaway statements at the deadline or 5 s.
pub(crate) fn run_sqlite_query(
    call: &Call,
    raw_path: &str,
    sql: &str,
) -> std::result::Result<SqliteSqlResult, Result> {
    const TOOL: &str = "data_query";
    let bad = |detail: String| Result::error(ERR_BAD_ARGS, format!("{TOOL}: {detail}"));
    let sql = sql.trim();
    if sql.is_empty() {
        return Err(bad("sql is empty".into()));
    }
    if !single_statement(sql) {
        return Err(bad("sql must contain exactly one statement".into()));
    }
    let absolute = resolve_existing_file(call, raw_path, TOOL)?;
    let mut magic = [0u8; SQLITE_MAGIC.len()];
    let mut file = fs::File::open(&absolute).map_err(|error| {
        Result::error(
            CODE_IO_ERROR,
            format!("{TOOL}: cannot open {:?}: {error}", raw_path),
        )
    })?;
    if file.read_exact(&mut magic).is_err() || magic != SQLITE_MAGIC {
        return Err(Result::error(
            CODE_DATA_UNSUPPORTED,
            format!(
                "{TOOL}: {:?} is not a SQLite database; sql is only valid for SQLite files",
                raw_path
            ),
        ));
    }
    let mut connection = rusqlite::Connection::open_with_flags(
        &absolute,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        Result::error(
            CODE_DATA_MALFORMED,
            format!("{TOOL}: cannot open SQLite database {raw_path:?}: {error}"),
        )
    })?;
    let _ = connection.pragma_update(None, "query_only", "ON");
    let _ = connection.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
    let _ = connection.busy_timeout(Duration::from_secs(2));
    let deadline = call
        .deadline
        .unwrap_or_else(|| Instant::now() + SQLITE_SQL_TIMEOUT);
    connection
        .progress_handler(10_000, Some(move || Instant::now() >= deadline))
        .map_err(|error| bad(format!("cannot arm SQL time limit: {error}")))?;
    {
        use rusqlite::hooks::{AuthAction, Authorization};
        connection
            .authorizer(Some(|ctx: rusqlite::hooks::AuthContext<'_>| {
                match ctx.action {
                    AuthAction::Select
                    | AuthAction::Read { .. }
                    | AuthAction::Function { .. }
                    | AuthAction::Recursive => Authorization::Allow,
                    _ => Authorization::Deny,
                }
            }))
            .map_err(|error| bad(format!("cannot arm read-only policy: {error}")))?;
    }
    let mut statement = connection.prepare(sql).map_err(|error| {
        let text = error.to_string();
        if text.contains("not authorized") {
            bad("sql is read-only: only SELECT/WITH queries are allowed (writes, PRAGMA and ATTACH are denied)".into())
        } else {
            bad(format!("SQL error: {text}"))
        }
    })?;
    let column_names: Vec<String> = statement.column_names().map(str::to_string).collect();
    let map_read_error = |error: rusqlite::Error| {
        if Instant::now() >= deadline {
            bad(format!(
                "SQL exceeded the {} s time limit; narrow the query or add an index",
                SQLITE_SQL_TIMEOUT.as_secs()
            ))
        } else {
            bad(format!("SQL error: {error}"))
        }
    };
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut truncated = false;
    let mut cursor = statement.query([]).map_err(map_read_error)?;
    while let Some(row) = cursor.next().map_err(map_read_error)? {
        if rows.len() >= MAX_SQLITE_ROWS {
            truncated = true;
            break;
        }
        let mut cells = Vec::with_capacity(column_names.len());
        for index in 0..column_names.len() {
            let value = row
                .get_ref(index)
                .map_err(|error| bad(format!("cannot decode SQLite cell: {error}")))?;
            cells.push(sqlite_cell(value));
        }
        rows.push(cells);
    }
    Ok(SqliteSqlResult {
        columns: column_names,
        rows,
        truncated,
    })
}

/// True when `sql` has at most one top-level statement: a single optional
/// trailing semicolon followed only by whitespace or comments.
fn single_statement(sql: &str) -> bool {
    let chars: Vec<char> = sql.chars().collect();
    let mut index = 0;
    let mut ended = false;
    let skip_quoted = |start: usize, quote: char| -> usize {
        let mut i = start + 1;
        while i < chars.len() {
            if chars[i] == quote {
                if quote != ']' && chars.get(i + 1) == Some(&quote) {
                    i += 2;
                    continue;
                }
                return i + 1;
            }
            i += 1;
        }
        i
    };
    while index < chars.len() {
        let ch = chars[index];
        if ch == '-' && chars.get(index + 1) == Some(&'-') {
            index += 2;
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
        } else if ch == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < chars.len() && !(chars[index] == '*' && chars[index + 1] == '/') {
                index += 1;
            }
            index = (index + 2).min(chars.len());
        } else if ch == '\'' || ch == '"' || ch == '`' {
            index = skip_quoted(index, ch);
        } else if ch == '[' {
            index = skip_quoted(index, ']');
        } else if ch == ';' {
            if ended {
                return false;
            }
            ended = true;
            index += 1;
        } else {
            if ended && !ch.is_whitespace() {
                return false;
            }
            index += 1;
        }
    }
    true
}

pub(crate) struct Table {
    pub(crate) format: &'static str,
    pub(crate) rows: usize,
    pub(crate) columns: Vec<Column>,
    pub(crate) sample: Vec<Vec<String>>,
    pub(crate) notes: Vec<String>,
}

fn inspect(path: &Path, text: &str) -> std::result::Result<Table, String> {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if extension == "jsonl" || extension == "ndjson" {
        return inspect_jsonl(trimmed);
    }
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
        Value::Array(items) => Ok(table_from_array(items, "json-array")),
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

fn inspect_jsonl(text: &str) -> std::result::Result<Table, String> {
    let mut items = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line).map_err(|error| {
            format!(
                "data_inspect: JSONL line {}: invalid JSON: {error}",
                index + 1
            )
        })?;
        items.push(value);
    }
    if items.is_empty() {
        return Err("data_inspect: a JSONL file needs at least one JSON value".into());
    }
    let mut table = table_from_array(items, "jsonl");
    table.notes.push("one JSON value per line".into());
    Ok(table)
}

fn table_from_array(items: Vec<Value>, format: &'static str) -> Table {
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
        return Table {
            format,
            rows: objects.len(),
            columns,
            sample,
            notes: Vec::new(),
        };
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
    Table {
        format,
        rows: cells.len(),
        columns,
        sample: cells,
        notes: vec!["array items were not objects; columns are positional".into()],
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

struct Outliers {
    low: f64,
    high: f64,
    count: usize,
    examples: Vec<String>,
}

fn quantile(sorted: &[f64], fraction: f64) -> f64 {
    let last = sorted.len().saturating_sub(1);
    let position = fraction * last as f64;
    let lower = position.floor() as usize;
    let upper = (lower + 1).min(last);
    let weight = position - lower as f64;
    sorted[lower] + (sorted[upper] - sorted[lower]) * weight
}

fn fmt_stat(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    let rounded = (value * 1e6).round() / 1e6;
    format!("{rounded}")
}

/// Tukey IQR fences over one numeric column. None when fewer than four
/// finite numeric cells exist, because quartiles are meaningless there.
fn outliers_for_column(rows: &[Vec<String>], index: usize) -> Option<Outliers> {
    let mut values: Vec<(f64, String)> = rows
        .iter()
        .filter_map(|row| {
            let text = row.get(index)?.trim();
            if text.is_empty() {
                return None;
            }
            let value = text.parse::<f64>().ok().filter(|value| value.is_finite())?;
            Some((value, text.to_string()))
        })
        .collect();
    if values.len() < 4 {
        return None;
    }
    values.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    let numbers: Vec<f64> = values.iter().map(|(value, _)| *value).collect();
    let q1 = quantile(&numbers, 0.25);
    let q3 = quantile(&numbers, 0.75);
    let iqr = q3 - q1;
    let low = q1 - 1.5 * iqr;
    let high = q3 + 1.5 * iqr;
    let flagged: Vec<&(f64, String)> = values
        .iter()
        .filter(|(value, _)| *value < low || *value > high)
        .collect();
    let mut examples: Vec<String> = Vec::new();
    for item in flagged.iter().take(2).chain(flagged.iter().rev().take(2)) {
        if examples.len() >= 3 {
            break;
        }
        if !examples.iter().any(|known| known == &item.1) {
            examples.push(item.1.clone());
        }
    }
    Some(Outliers {
        low,
        high,
        count: flagged.len(),
        examples,
    })
}

fn outlier_meta(table: &Table) -> Value {
    let mut map = serde_json::Map::new();
    for (index, column) in table.columns.iter().enumerate() {
        if !column.kind.is_numeric() {
            continue;
        }
        let Some(outliers) = outliers_for_column(&table.sample, index) else {
            continue;
        };
        map.insert(
            column.name.clone(),
            json!({
                "count": outliers.count,
                "low": outliers.low.is_finite().then_some(outliers.low),
                "high": outliers.high.is_finite().then_some(outliers.high),
                "examples": outliers.examples,
            }),
        );
    }
    Value::Object(map)
}

fn render(path: &str, table: &Table, budget: usize) -> (String, usize) {
    let mut out = String::new();
    out.push_str(&format!("data: {path}\n"));
    out.push_str(&format!("format: {}\n", table.format));
    out.push_str(&format!("rows: {}\n", table.rows));
    out.push_str(&format!("columns: {}\n\n", table.columns.len()));
    for (index, column) in table.columns.iter().enumerate() {
        out.push_str(&format!(
            "- {}: {}; {} null(s)",
            column.name,
            column.kind.as_str(),
            column.nulls
        ));
        if !column.examples.is_empty() {
            out.push_str(&format!("; e.g. {}", column.examples.join(" | ")));
        }
        if column.kind.is_numeric() {
            if let Some(outliers) = outliers_for_column(&table.sample, index) {
                out.push_str(&format!(
                    "; outliers: {} (IQR fence {}..{})",
                    outliers.count,
                    fmt_stat(outliers.low),
                    fmt_stat(outliers.high)
                ));
                if !outliers.examples.is_empty() {
                    out.push_str(&format!("; outlier e.g. {}", outliers.examples.join(" | ")));
                }
            }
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
            "agent-data-{name}-{}-{}",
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

    #[test]
    fn describes_jsonl_objects_with_heterogeneous_keys_and_rejects_bad_lines() {
        let dir = scratch("jsonl");
        fs::write(
            dir.join("events.jsonl"),
            concat!(
                "{\"id\":1,\"name\":\"Ada\"}\n",
                "{\"id\":2,\"city\":\"Lyon\"}\n",
                "\n",
                "{\"id\":3,\"name\":\"Cy\",\"city\":\"Oslo\"}\n"
            ),
        )
        .expect("write");
        let result = DataInspectTool.call(call(&dir, json!({"path":"events.jsonl"})));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta["format"], "jsonl");
        assert_eq!(result.meta["rows"], 3);
        assert!(result.output.contains("format: jsonl"), "{}", result.output);
        assert!(
            result.output.contains("name: text; 1 null(s)"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("city: text; 1 null(s)"),
            "{}",
            result.output
        );
        assert!(result.output.contains("one JSON value per line"));

        fs::write(dir.join("bad.jsonl"), "{\"id\":1}\nnot json\n").expect("write");
        let bad = DataInspectTool.call(call(&dir, json!({"path":"bad.jsonl"})));
        assert!(bad.is_error);
        assert_eq!(bad.code, CODE_DATA_MALFORMED);
        assert!(bad.output.contains("JSONL line 2"), "{}", bad.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn summarizes_numeric_outliers_with_iqr_fences() {
        let dir = scratch("outliers");
        fs::write(
            dir.join("sample.csv"),
            "id,amount,small\n1,1,1\n2,2,2\n3,3,3\n4,4,\n5,100,\n",
        )
        .expect("write");
        let result = DataInspectTool.call(call(&dir, json!({"path":"sample.csv","rows":2})));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("amount: integer"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("outliers: 1 (IQR fence -1..7)"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("outlier e.g. 100"),
            "{}",
            result.output
        );
        assert_eq!(result.meta["outliers"]["amount"]["count"], 1);
        assert_eq!(result.meta["outliers"]["amount"]["low"], -1.0);
        assert_eq!(result.meta["outliers"]["amount"]["high"], 7.0);
        assert_eq!(result.meta["outliers"]["amount"]["examples"][0], "100");
        // Fewer than four numeric cells: no fence summary is invented.
        assert!(result.meta["outliers"].get("small").is_none());
        assert!(
            !result
                .output
                .contains("small: integer; 1 null(s); outliers"),
            "{}",
            result.output
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn streams_large_csv_and_jsonl_with_quotes_and_row_cap() {
        let csv = "id,note\n1,\"a, b\"\n2,\"line1\nline2\"\n3,plain\n";
        let (table, truncated) =
            stream_delimited(csv.as_bytes(), b',', "csv", 2).expect("stream csv");
        assert!(truncated);
        assert_eq!(table.rows, 2);
        assert_eq!(table.sample[0][1], "a, b");
        assert_eq!(table.sample[1][1], "line1\nline2");
        let (all, truncated) =
            stream_delimited(csv.as_bytes(), b',', "csv", 10).expect("stream csv all");
        assert!(!truncated);
        assert_eq!(all.rows, 3);
        assert_eq!(all.sample[2][1], "plain");

        let jsonl = "{\"id\":1}\n\n{\"id\":2,\"extra\":\"x\"}\n{\"id\":3}\n";
        let (table, truncated) = stream_jsonl(jsonl.as_bytes(), 2).expect("stream jsonl");
        assert!(truncated);
        assert_eq!(table.rows, 2);
        assert_eq!(table.columns.len(), 2);
        assert!(table.sample[1][1].contains("x"));
        let (all, truncated) = stream_jsonl(jsonl.as_bytes(), 10).expect("stream jsonl all");
        assert!(!truncated);
        assert_eq!(all.rows, 3);

        let error = match stream_jsonl("{\"id\":1}\nnot json\n".as_bytes(), 10) {
            Err(error) => error,
            Ok(_) => panic!("bad line should fail"),
        };
        assert_eq!(error.0, CODE_DATA_MALFORMED);
        assert!(error.1.contains("JSONL line 2"), "{error:?}");
    }

    #[test]
    fn describes_sqlite_tables_read_only_and_selects_by_name() {
        let dir = scratch("sqlite");
        let path = dir.join("shop.sqlite");
        let connection = rusqlite::Connection::open(&path).expect("create sqlite");
        connection
            .execute_batch(
                "CREATE TABLE orders (id INTEGER, region TEXT, total REAL);\
                 INSERT INTO orders VALUES (1, 'north', 12.5), (2, 'south', 7.0);\
                 CREATE VIEW paid AS SELECT id, total FROM orders WHERE total > 10;",
            )
            .expect("schema");
        drop(connection);
        let original = fs::read(&path).expect("read bytes");

        let result = DataInspectTool.call(call(&dir, json!({"path":"shop.sqlite"})));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta["format"], "sqlite");
        assert_eq!(result.meta["rows"], 2);
        assert!(
            result.output.contains("format: sqlite"),
            "{}",
            result.output
        );
        assert!(result.output.contains("id: integer"), "{}", result.output);
        assert!(result.output.contains("total: number"), "{}", result.output);
        assert!(
            result
                .output
                .contains("SQLite table \"orders\"; available: orders, paid"),
            "{}",
            result.output
        );

        let view = DataInspectTool.call(call(
            &dir,
            json!({"path":"shop.sqlite","table":"paid","rows":5}),
        ));
        assert!(!view.is_error, "{}", view.output);
        assert_eq!(view.meta["rows"], 1);
        assert!(view.output.contains("12.5"), "{}", view.output);

        let missing =
            DataInspectTool.call(call(&dir, json!({"path":"shop.sqlite","table":"nope"})));
        assert!(missing.is_error);
        assert_eq!(missing.code, CODE_DATA_UNSUPPORTED);
        assert!(missing.output.contains("available: orders, paid"));
        assert_eq!(fs::read(&path).expect("read bytes"), original);
        let _ = fs::remove_dir_all(&dir);
    }
}
