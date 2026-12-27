//! `data_query`: filter, group, aggregate, project and sort one CSV/TSV/JSON,
//! JSONL or Markdown table (or one SQLite table/view) with a bounded,
//! deterministic engine.
//!
//! The parser is `data_inspect`'s (`super::load`), so the columns and inferred
//! types the model sees when it inspects a file are the ones this tool reads.
//! The engine is deliberately small: whole-file, in memory, capped by the same
//! 32 MiB input limit, and it returns at most 500 rows per call. It does not
//! join files, evaluate expressions, or write anything.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::contract::{decode_args, Call, Result, ERR_BAD_ARGS};
use crate::Tool;

use super::{load, Table, MAX_SQLITE_ROWS};

pub const DEFAULT_QUERY_ROWS: usize = 50;
pub const MAX_QUERY_ROWS: usize = 500;

pub struct DataQueryTool;

#[derive(Deserialize)]
struct QueryArgs {
    path: String,
    #[serde(default)]
    table: Option<String>,
    #[serde(default)]
    sql: Option<String>,
    #[serde(default, rename = "where")]
    filters: Vec<FilterArg>,
    #[serde(default, rename = "groupBy")]
    group_by: Option<OneOrMany>,
    #[serde(default)]
    aggregates: Vec<AggregateArg>,
    #[serde(default)]
    select: Option<Vec<String>>,
    #[serde(default)]
    sort: Vec<SortArg>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    format: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            OneOrMany::One(value) => vec![value],
            OneOrMany::Many(values) => values,
        }
    }
}

#[derive(Deserialize)]
struct FilterArg {
    column: String,
    op: String,
    #[serde(default)]
    value: Option<Value>,
}

#[derive(Deserialize)]
struct AggregateArg {
    op: String,
    #[serde(default)]
    column: Option<String>,
    #[serde(default, rename = "as")]
    alias: Option<String>,
}

#[derive(Deserialize)]
struct SortArg {
    column: String,
    #[serde(default)]
    desc: bool,
}

impl Tool for DataQueryTool {
    fn untrusted(&self) -> bool {
        true
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "data_query".into(),
            description: "Query a CSV, TSV, JSON, JSONL or Markdown table, or a SQLite table: filter (`where`), `groupBy` + \
                `aggregates` (count, count_distinct, sum, avg, min, max, median), `select`, \
                `sort`, `limit`/`offset`; or pass `sql` (SQLite only) for one read-only SELECT. \
                Operators: = != < <= > >= contains in empty not_empty. \
                Aggregates replace select and yield group keys plus one column each. \
                Default: aligned text table; format=json gives a JSON array. \
                Example: {\"path\":\"orders.csv\",\"where\":[{\"column\":\"status\",\
                \"op\":\"=\",\"value\":\"paid\"}],\"groupBy\":\"region\",\"aggregates\":\
                [{\"column\":\"total\",\"op\":\"sum\",\"as\":\"revenue\"}],\"limit\":10}"
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "CSV, TSV, JSON, JSONL, Markdown or SQLite path, workspace-relative."},
                    "table": {"type": "string", "description": "SQLite table/view; default first."},
                    "sql": {"type": "string", "description": "One read-only SELECT/WITH on a SQLite file; replaces the structured query options."},
                    "where": {
                        "type": "array",
                        "description": "Row filters, combined with AND.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "column": {"type": "string"},
                                "op": {"type": "string"},
                                "value": {"description": "Literal; list or comma-separated string for `in`; omit for `empty`/`not_empty`."}
                            },
                            "required": ["column", "op"]
                        }
                    },
                    "groupBy": {
                        "description": "Column name(s) to group by.",
                        "oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]
                    },
                    "aggregates": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "column": {"type": "string", "description": "Omit for a row count."},
                                "op": {"type": "string", "enum": ["count", "count_distinct", "sum", "avg", "min", "max", "median"]},
                                "as": {"type": "string", "description": "Output name; defaults to op(column)."}
                            },
                            "required": ["op"]
                        }
                    },
                    "select": {"type": "array", "items": {"type": "string"}, "description": "Columns to keep, in order; not with aggregates."},
                    "sort": {
                        "type": "array",
                        "description": "Keys in order; empty cells last.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "column": {"type": "string"},
                                "desc": {"type": "boolean"}
                            },
                            "required": ["column"]
                        }
                    },
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_QUERY_ROWS, "description": "Default 50, max 500."},
                    "offset": {"type": "integer", "minimum": 0, "description": "Rows to skip. Default 0."},
                    "format": {"type": "string", "enum": ["text", "json", "csv", "markdown"], "description": "Default text."},
                    "escalate": {"type": "boolean", "description": "Allow this one read outside the workspace."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: QueryArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.sql.is_some() {
            return query_sql(&call, &args);
        }
        let (_, table) = match load(&call, &args.path, "data_query", args.table.as_deref()) {
            Ok(loaded) => loaded,
            Err(result) => return result,
        };
        match execute(&table, args) {
            Ok((body, meta)) => Result::ok(body)
                .with_meta("rowsMatched", json!(meta.matched))
                .with_meta("rowsReturned", json!(meta.returned))
                .with_meta("totalRows", json!(meta.total))
                .with_meta("columns", json!(meta.columns)),
            Err(message) => Result::error(ERR_BAD_ARGS, format!("data_query: {message}")),
        }
    }
}

struct Meta {
    matched: usize,
    returned: usize,
    total: usize,
    columns: usize,
}

struct ResolvedFilter {
    index: usize,
    op: &'static str,
    value: String,
    list: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AggOp {
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
    Median,
}

impl AggOp {
    fn parse(raw: &str) -> Option<AggOp> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "count" => Some(AggOp::Count),
            "count_distinct" | "distinct" => Some(AggOp::CountDistinct),
            "sum" => Some(AggOp::Sum),
            "avg" | "mean" => Some(AggOp::Avg),
            "min" => Some(AggOp::Min),
            "max" => Some(AggOp::Max),
            "median" => Some(AggOp::Median),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            AggOp::Count => "count",
            AggOp::CountDistinct => "count_distinct",
            AggOp::Sum => "sum",
            AggOp::Avg => "avg",
            AggOp::Min => "min",
            AggOp::Max => "max",
            AggOp::Median => "median",
        }
    }
}

struct AggSpec {
    op: AggOp,
    column: Option<usize>,
    alias: String,
    numeric_output: bool,
}

fn find_column(columns: &[super::Column], wanted: &str) -> Option<usize> {
    let wanted = wanted.trim();
    if let Some(index) = columns.iter().position(|column| column.name == wanted) {
        return Some(index);
    }
    let lower = wanted.to_lowercase();
    let matches: Vec<usize> = columns
        .iter()
        .enumerate()
        .filter(|(_, column)| column.name.trim().to_lowercase() == lower)
        .map(|(index, _)| index)
        .collect();
    if matches.len() == 1 {
        matches.first().copied()
    } else {
        None
    }
}

fn column_names(columns: &[super::Column]) -> String {
    columns
        .iter()
        .map(|column| column.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn resolve_filter(
    table: &Table,
    filter: &FilterArg,
) -> std::result::Result<ResolvedFilter, String> {
    let index = find_column(&table.columns, &filter.column).ok_or_else(|| {
        format!(
            "where: no column {:?}; columns: {}",
            filter.column,
            column_names(&table.columns)
        )
    })?;
    let op = normalize_op(&filter.op).ok_or_else(|| {
        format!(
            "where: unknown operator {:?} on column {:?}; use = != < <= > >= contains in empty not_empty",
            filter.op, filter.column
        )
    })?;
    let value_text = filter.value.as_ref().map(value_as_text);
    let (value, list) = match op {
        "empty" | "not_empty" => (String::new(), Vec::new()),
        "in" => {
            let items: Vec<String> = match filter.value.as_ref() {
                Some(Value::Array(items)) => items.iter().map(value_as_text).collect(),
                Some(Value::String(text)) => text
                    .split(',')
                    .map(|item| item.trim().to_string())
                    .filter(|item| !item.is_empty())
                    .collect(),
                Some(other) => vec![value_as_text(other)],
                None => {
                    return Err(format!(
                        "where: operator `in` on column {:?} needs a value",
                        filter.column
                    ))
                }
            };
            (String::new(), items)
        }
        _ => {
            let Some(value) = value_text else {
                return Err(format!(
                    "where: operator {:?} on column {:?} needs a value",
                    filter.op, filter.column
                ));
            };
            (value, Vec::new())
        }
    };
    Ok(ResolvedFilter {
        index,
        op,
        value,
        list,
    })
}

fn normalize_op(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "=" | "==" | "eq" => Some("eq"),
        "!=" | "<>" | "ne" => Some("ne"),
        "<" | "lt" => Some("lt"),
        "<=" | "lte" => Some("lte"),
        ">" | "gt" => Some("gt"),
        ">=" | "gte" => Some("gte"),
        "contains" => Some("contains"),
        "in" => Some("in"),
        "empty" | "is_null" | "isnull" => Some("empty"),
        "not_empty" | "not_null" | "notnull" => Some("not_empty"),
        _ => None,
    }
}

fn value_as_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// Numeric when both sides are numbers, lexical otherwise. That one rule
/// covers numeric columns, `YYYY-MM-DD` dates (which sort lexically) and text.
fn compare_cells(left: &str, right: &str) -> Ordering {
    match (number(left), number(right)) {
        (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
        _ => left.cmp(right),
    }
}

fn cell(row: &[String], index: usize) -> &str {
    row.get(index).map(String::as_str).unwrap_or("")
}

fn matches_filter(row: &[String], filter: &ResolvedFilter) -> bool {
    let value = cell(row, filter.index).trim();
    match filter.op {
        "empty" => value.is_empty(),
        "not_empty" => !value.is_empty(),
        "contains" => value
            .to_lowercase()
            .contains(&filter.value.trim().to_lowercase()),
        "in" => filter
            .list
            .iter()
            .any(|item| compare_cells(value, item.trim()) == Ordering::Equal),
        _ => {
            if value.is_empty() {
                // An empty cell equals only an empty literal.
                return matches!(filter.op, "eq" | "lte" | "gte") && filter.value.trim().is_empty();
            }
            let order = compare_cells(value, &filter.value);
            match filter.op {
                "eq" => order == Ordering::Equal,
                "ne" => order != Ordering::Equal,
                "lt" => order == Ordering::Less,
                "lte" => order != Ordering::Greater,
                "gt" => order == Ordering::Greater,
                "gte" => order != Ordering::Less,
                _ => false,
            }
        }
    }
}

fn fmt_number(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    let rounded = (value * 1e6).round() / 1e6;
    let mut text = format!("{rounded:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

fn json_value(text: &str, numeric: bool) -> Value {
    if text.trim().is_empty() {
        return Value::Null;
    }
    if numeric {
        if let Some(value) = number(text) {
            if value.fract() == 0.0 && value.abs() < 9e15 {
                return json!(value as i64);
            }
            if let Some(number) = serde_json::Number::from_f64(value) {
                return Value::Number(number);
            }
        }
    }
    Value::String(text.to_string())
}

fn execute(table: &Table, args: QueryArgs) -> std::result::Result<(String, Meta), String> {
    let format = args
        .format
        .as_deref()
        .unwrap_or("text")
        .trim()
        .to_ascii_lowercase();
    if !matches!(format.as_str(), "text" | "json" | "csv" | "markdown") {
        return Err(format!(
            "format {:?} is not one of text, json, csv, markdown",
            format
        ));
    }

    let mut filters = Vec::with_capacity(args.filters.len());
    for filter in &args.filters {
        filters.push(resolve_filter(table, filter)?);
    }

    let source_rows = &table.sample;
    let rows: Vec<&Vec<String>> = source_rows
        .iter()
        .filter(|row| filters.iter().all(|filter| matches_filter(row, filter)))
        .collect();
    let matched = rows.len();

    let (out_columns, out_rows): (Vec<(String, bool)>, Vec<Vec<String>>) = if !args
        .aggregates
        .is_empty()
    {
        if args.select.is_some() {
            return Err(
                "select cannot be combined with aggregates; aggregates define the output columns"
                    .into(),
            );
        }
        let group_names = args.group_by.map(OneOrMany::into_vec).unwrap_or_default();
        let mut group_indices = Vec::with_capacity(group_names.len());
        for name in &group_names {
            let index = find_column(&table.columns, name).ok_or_else(|| {
                format!(
                    "groupBy: no column {:?}; columns: {}",
                    name,
                    column_names(&table.columns)
                )
            })?;
            group_indices.push(index);
        }
        let mut aggs = Vec::with_capacity(args.aggregates.len());
        for aggregate in &args.aggregates {
            let op = AggOp::parse(&aggregate.op).ok_or_else(|| {
                    format!(
                        "aggregates: unknown op {:?}; use count, count_distinct, sum, avg, min, max, median",
                        aggregate.op
                    )
                })?;
            let column = match aggregate.column.as_deref().map(str::trim) {
                Some(name) if !name.is_empty() => {
                    let index = find_column(&table.columns, name).ok_or_else(|| {
                        format!(
                            "aggregates: no column {:?}; columns: {}",
                            name,
                            column_names(&table.columns)
                        )
                    })?;
                    Some(index)
                }
                _ => None,
            };
            if column.is_none() && op != AggOp::Count {
                return Err(format!("aggregates: op {:?} needs a column", aggregate.op));
            }
            let alias = aggregate
                .alias
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| match column {
                    Some(index) => format!("{}({})", op.name(), table.columns[index].name),
                    None => op.name().to_string(),
                });
            let numeric_output = match op {
                AggOp::Count | AggOp::CountDistinct => true,
                AggOp::Min | AggOp::Max => {
                    column.is_some_and(|index| table.columns[index].kind.is_numeric())
                }
                _ => true,
            };
            aggs.push(AggSpec {
                op,
                column,
                alias,
                numeric_output,
            });
        }
        let mut columns: Vec<(String, bool)> = group_indices
            .iter()
            .map(|&index| {
                (
                    table.columns[index].name.clone(),
                    table.columns[index].kind.is_numeric(),
                )
            })
            .collect();
        for aggregate in &aggs {
            let mut alias = aggregate.alias.clone();
            let mut suffix = 2;
            while columns.iter().any(|(name, _)| name == &alias) {
                alias = format!("{}_{suffix}", aggregate.alias);
                suffix += 1;
            }
            columns.push((alias, aggregate.numeric_output));
        }

        let mut order: Vec<Vec<usize>> = Vec::new();
        let mut lookup: HashMap<String, usize> = HashMap::new();
        if group_indices.is_empty() {
            // SQL semantics: an aggregate without GROUP BY yields one row
            // even when no row matched the filters.
            order.push((0..rows.len()).collect());
        } else {
            for (row_index, row) in rows.iter().enumerate() {
                let key = group_indices
                    .iter()
                    .map(|&index| cell(row, index).trim().to_string())
                    .collect::<Vec<_>>()
                    .join("\u{1f}");
                match lookup.get(&key) {
                    Some(&bucket) => order[bucket].push(row_index),
                    None => {
                        lookup.insert(key, order.len());
                        order.push(vec![row_index]);
                    }
                }
            }
        }
        let mut output = Vec::with_capacity(order.len());
        for bucket in &order {
            let mut out_row = Vec::with_capacity(columns.len());
            let Some(first) = bucket.first().and_then(|&index| rows.get(index)) else {
                out_row.extend((0..group_indices.len()).map(|_| String::new()));
                for aggregate in &aggs {
                    out_row.push(if aggregate.op == AggOp::Count {
                        "0".into()
                    } else {
                        String::new()
                    });
                }
                output.push(out_row);
                continue;
            };
            for &index in &group_indices {
                out_row.push(cell(first, index).trim().to_string());
            }
            for aggregate in &aggs {
                out_row.push(aggregate_value(aggregate, bucket, &rows, table));
            }
            output.push(out_row);
        }
        (columns, output)
    } else {
        let projection: Vec<usize> = match &args.select {
            Some(names) if !names.is_empty() => {
                let mut indices = Vec::with_capacity(names.len());
                for name in names {
                    let index = find_column(&table.columns, name).ok_or_else(|| {
                        format!(
                            "select: no column {:?}; columns: {}",
                            name,
                            column_names(&table.columns)
                        )
                    })?;
                    indices.push(index);
                }
                indices
            }
            _ => (0..table.columns.len()).collect(),
        };
        let columns: Vec<(String, bool)> = projection
            .iter()
            .map(|&index| {
                (
                    table.columns[index].name.clone(),
                    table.columns[index].kind.is_numeric(),
                )
            })
            .collect();
        let output: Vec<Vec<String>> = rows
            .iter()
            .map(|row| {
                projection
                    .iter()
                    .map(|&index| cell(row, index).trim().to_string())
                    .collect()
            })
            .collect();
        (columns, output)
    };

    let mut out_rows = out_rows;
    let total = out_rows.len();
    let sort_keys: Vec<(usize, bool)> = args
        .sort
        .iter()
        .map(|key| {
            let index = out_columns
                .iter()
                .position(|(name, _)| name == key.column.trim())
                .or_else(|| {
                    let lower = key.column.trim().to_lowercase();
                    let matches: Vec<usize> = out_columns
                        .iter()
                        .enumerate()
                        .filter(|(_, (name, _))| name.to_lowercase() == lower)
                        .map(|(index, _)| index)
                        .collect();
                    if matches.len() == 1 {
                        matches.first().copied()
                    } else {
                        None
                    }
                })
                .ok_or_else(|| {
                    format!(
                        "sort: no output column {:?}; columns: {}",
                        key.column,
                        out_columns
                            .iter()
                            .map(|(name, _)| name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })?;
            Ok((index, key.desc))
        })
        .collect::<std::result::Result<Vec<_>, String>>()?;
    if !sort_keys.is_empty() {
        out_rows.sort_by(|left, right| {
            for &(index, desc) in &sort_keys {
                let a = left.get(index).map(String::as_str).unwrap_or("").trim();
                let b = right.get(index).map(String::as_str).unwrap_or("").trim();
                let order = match (a.is_empty(), b.is_empty()) {
                    (true, true) => Ordering::Equal,
                    // Empty cells stay last in both directions.
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) if desc => compare_cells(b, a),
                    (false, false) => compare_cells(a, b),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
            Ordering::Equal
        });
    }

    let offset = args.offset.unwrap_or(0).min(total);
    let limit = args
        .limit
        .unwrap_or(DEFAULT_QUERY_ROWS)
        .clamp(1, MAX_QUERY_ROWS);
    let end = (offset + limit).min(total);
    let page = &out_rows[offset..end];
    let returned = page.len();
    let columns: Vec<&str> = out_columns.iter().map(|(name, _)| name.as_str()).collect();
    let meta = Meta {
        matched,
        returned,
        total,
        columns: columns.len(),
    };
    let text_head = if args.aggregates.is_empty() {
        format!(
            "data: {}\nrows: {matched} of {} matched; showing {returned}\ncolumns: {}\n\n",
            args.path,
            table.rows,
            columns.join(", ")
        )
    } else {
        format!(
            "data: {}\naggregate: {total} row(s) from {matched} matched row(s); showing {returned}\ncolumns: {}\n\n",
            args.path,
            columns.join(", ")
        )
    };
    let text_foot = (offset > 0 || end < total)
        .then(|| format!("\npage: offset {offset}, limit {limit}, {total} row(s) in total\n"));
    let body = render_rows(
        &format,
        &out_columns,
        page,
        &text_head,
        text_foot.as_deref(),
    )?;
    Ok((body, meta))
}

fn query_sql(call: &Call, args: &QueryArgs) -> Result {
    let bad = |detail: String| Result::error(ERR_BAD_ARGS, format!("data_query: {detail}"));
    if !args.filters.is_empty()
        || args.group_by.is_some()
        || !args.aggregates.is_empty()
        || args.select.is_some()
        || !args.sort.is_empty()
    {
        return bad(
            "sql cannot be combined with where/groupBy/aggregates/select/sort; express them in SQL"
                .into(),
        );
    }
    let format = args
        .format
        .as_deref()
        .unwrap_or("text")
        .trim()
        .to_ascii_lowercase();
    if !matches!(format.as_str(), "text" | "json" | "csv" | "markdown") {
        return bad(format!(
            "format {:?} is not one of text, json, csv, markdown",
            format
        ));
    }
    let sql = args.sql.as_deref().unwrap_or_default().trim();
    let result = match super::run_sqlite_query(call, &args.path, sql) {
        Ok(result) => result,
        Err(result) => return result,
    };
    let columns: Vec<(String, bool)> = result
        .columns
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let numeric = result.rows.iter().any(|row| {
                row.get(index)
                    .is_some_and(|cell| !cell.trim().is_empty() && number(cell).is_some())
            }) && result.rows.iter().all(|row| {
                row.get(index)
                    .map(|cell| cell.trim().is_empty() || number(cell).is_some())
                    .unwrap_or(true)
            });
            (name.clone(), numeric)
        })
        .collect();
    let total = result.rows.len();
    let offset = args.offset.unwrap_or(0).min(total);
    let limit = args
        .limit
        .unwrap_or(DEFAULT_QUERY_ROWS)
        .clamp(1, MAX_QUERY_ROWS);
    let end = (offset + limit).min(total);
    let page = &result.rows[offset..end];
    let returned = page.len();
    let names: Vec<&str> = columns.iter().map(|(name, _)| name.as_str()).collect();
    let mut text_head = format!(
        "data: {}\nsql: {sql}\nrows: {total} returned by query; showing {returned}\ncolumns: {}\n",
        args.path,
        names.join(", ")
    );
    if result.truncated {
        text_head.push_str(&format!(
            "note: only the first {MAX_SQLITE_ROWS} rows were read; add LIMIT/aggregates in SQL\n"
        ));
    }
    text_head.push('\n');
    let text_foot = (offset > 0 || end < total)
        .then(|| format!("\npage: offset {offset}, limit {limit}, {total} row(s) in total\n"));
    let body = match render_rows(&format, &columns, page, &text_head, text_foot.as_deref()) {
        Ok(body) => body,
        Err(message) => return bad(message),
    };
    Result::ok(body)
        .with_meta("rowsMatched", json!(total))
        .with_meta("rowsReturned", json!(returned))
        .with_meta("totalRows", json!(total))
        .with_meta("columns", json!(columns.len()))
        .with_meta("truncated", json!(result.truncated))
        .with_meta("sql", json!(sql))
}

fn render_rows(
    format: &str,
    out_columns: &[(String, bool)],
    page: &[Vec<String>],
    text_head: &str,
    text_foot: Option<&str>,
) -> std::result::Result<String, String> {
    let columns: Vec<&str> = out_columns.iter().map(|(name, _)| name.as_str()).collect();
    let body = match format {
        "json" => {
            let rows_json: Vec<Value> = page
                .iter()
                .map(|row| {
                    let mut object = serde_json::Map::new();
                    for (index, (name, numeric)) in out_columns.iter().enumerate() {
                        let text = row.get(index).map(String::as_str).unwrap_or("");
                        object.insert(name.clone(), json_value(text, *numeric));
                    }
                    Value::Object(object)
                })
                .collect();
            serde_json::to_string(&Value::Array(rows_json))
                .map_err(|error| format!("cannot encode JSON: {error}"))?
        }
        "csv" => {
            let mut out = String::new();
            out.push_str(&csv_line(&columns));
            for row in page {
                let cells: Vec<&str> = row.iter().map(String::as_str).collect();
                out.push_str(&csv_line(&cells));
            }
            out
        }
        "markdown" => {
            let mut out = String::new();
            out.push_str(&format!("| {} |\n", columns.join(" | ")));
            out.push_str(&format!(
                "| {} |\n",
                columns
                    .iter()
                    .map(|_| "---")
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
            for row in page {
                let cells: Vec<String> = row
                    .iter()
                    .map(|cell| cell.replace('|', "\\|").replace('\n', " "))
                    .collect();
                out.push_str(&format!("| {} |\n", cells.join(" | ")));
            }
            out
        }
        _ => {
            let mut out = String::new();
            out.push_str(text_head);
            if page.is_empty() {
                out.push_str("(no rows)\n");
            } else {
                out.push_str(&text_table(&columns, page));
            }
            if let Some(foot) = text_foot {
                out.push_str(foot);
            }
            out
        }
    };
    Ok(body)
}

fn aggregate_value(
    aggregate: &AggSpec,
    bucket: &[usize],
    rows: &[&Vec<String>],
    table: &Table,
) -> String {
    let cells = || {
        bucket
            .iter()
            .filter_map(|&index| rows.get(index))
            .map(move |row| match aggregate.column {
                Some(column) => cell(row, column).trim().to_string(),
                None => String::new(),
            })
            .filter(|text| !text.is_empty())
    };
    match aggregate.op {
        AggOp::Count => {
            let count = match aggregate.column {
                Some(_) => cells().count(),
                None => bucket.len(),
            };
            count.to_string()
        }
        AggOp::CountDistinct => {
            let distinct: HashSet<String> = cells().collect();
            distinct.len().to_string()
        }
        AggOp::Sum | AggOp::Avg | AggOp::Median => {
            let mut values: Vec<f64> = cells().filter_map(|text| number(&text)).collect();
            if values.is_empty() {
                return String::new();
            }
            match aggregate.op {
                AggOp::Sum => fmt_number(values.iter().sum()),
                AggOp::Avg => fmt_number(values.iter().sum::<f64>() / values.len() as f64),
                AggOp::Median => {
                    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
                    let middle = values.len() / 2;
                    let median = if values.len().is_multiple_of(2) {
                        (values[middle - 1] + values[middle]) / 2.0
                    } else {
                        values[middle]
                    };
                    fmt_number(median)
                }
                _ => unreachable!(),
            }
        }
        AggOp::Min | AggOp::Max => {
            let numeric = aggregate
                .column
                .is_some_and(|index| table.columns[index].kind.is_numeric());
            if numeric {
                let values: Vec<f64> = cells().filter_map(|text| number(&text)).collect();
                let Some((first, rest)) = values.split_first() else {
                    return String::new();
                };
                let mut best = *first;
                for value in rest {
                    let better = if aggregate.op == AggOp::Min {
                        *value < best
                    } else {
                        *value > best
                    };
                    if better {
                        best = *value;
                    }
                }
                fmt_number(best)
            } else {
                let mut best: Option<String> = None;
                for text in cells() {
                    let better = match &best {
                        None => true,
                        Some(current) => {
                            let order = compare_cells(&text, current);
                            if aggregate.op == AggOp::Min {
                                order == Ordering::Less
                            } else {
                                order == Ordering::Greater
                            }
                        }
                    };
                    if better {
                        best = Some(text);
                    }
                }
                best.unwrap_or_default()
            }
        }
    }
}

fn csv_line(cells: &[&str]) -> String {
    let mut line = String::new();
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            line.push(',');
        }
        if cell.contains(',') || cell.contains('"') || cell.contains('\n') || cell.contains('\r') {
            line.push('"');
            line.push_str(&cell.replace('"', "\"\""));
            line.push('"');
        } else {
            line.push_str(cell);
        }
    }
    line.push('\n');
    line
}

fn text_table(columns: &[&str], rows: &[Vec<String>]) -> String {
    const MAX_CELL: usize = 40;
    let clip = |text: &str| -> String {
        let flat = text.replace(['\n', '\r', '\t'], " ");
        flat.chars().take(MAX_CELL).collect()
    };
    let headers: Vec<String> = columns.iter().map(|name| clip(name)).collect();
    let body: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.iter().map(|cell| clip(cell)).collect())
        .collect();
    let mut widths: Vec<usize> = headers.iter().map(|name| name.chars().count()).collect();
    for row in &body {
        for (index, cell) in row.iter().enumerate() {
            if let Some(width) = widths.get_mut(index) {
                *width = (*width).max(cell.chars().count());
            }
        }
    }
    let mut out = String::new();
    let line = |cells: &[String]| -> String {
        let mut line = String::new();
        for (index, cell) in cells.iter().enumerate() {
            let width = widths.get(index).copied().unwrap_or(0);
            let pad = width.saturating_sub(cell.chars().count());
            line.push_str(cell);
            for _ in 0..pad {
                line.push(' ');
            }
            line.push_str("  ");
        }
        line.push('\n');
        line
    };
    out.push_str(&line(&headers));
    for row in &body {
        out.push_str(&line(row));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn call(dir: &Path, args: Value) -> Call {
        Call {
            id: "q-1".into(),
            name: "data_query".into(),
            args,
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-data-query-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    const ORDERS: &str = "id,region,status,total,rep\n\
        1,north,paid,12.5,Ada\n\
        2,north,paid,7.5,Ada\n\
        3,south,paid,20,Bob\n\
        4,south,open,5,Bob\n\
        5,east,paid,,Cy\n";

    #[test]
    fn filters_groups_aggregates_sorts_and_pages() {
        let dir = scratch("agg");
        std::fs::write(dir.join("orders.csv"), ORDERS).expect("write");
        let result = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "orders.csv",
                "where": [{"column": "status", "op": "=", "value": "paid"}],
                "groupBy": "region",
                "aggregates": [
                    {"column": "total", "op": "sum", "as": "revenue"},
                    {"op": "count", "as": "orders"},
                    {"column": "rep", "op": "count_distinct"}
                ],
                "sort": [{"column": "revenue", "desc": true}]
            }),
        ));
        assert!(!result.is_error, "{}", result.output);
        let text = &result.output;
        assert!(
            text.contains("aggregate: 3 row(s) from 4 matched row(s); showing 3"),
            "{text}"
        );
        let lines: Vec<&str> = text.lines().collect();
        let header = lines
            .iter()
            .position(|line| line.starts_with("region"))
            .expect("header");
        assert!(lines[header].contains("revenue") && lines[header].contains("orders"));
        // north sums to 20, south 20, east has no numeric total (empty).
        let north = lines[header + 1];
        let south = lines[header + 2];
        assert!(
            north.starts_with("north") && north.contains("20"),
            "{north}"
        );
        assert!(
            south.starts_with("south") && south.contains("20"),
            "{south}"
        );
        assert!(
            lines[header + 3].starts_with("east"),
            "{}",
            lines[header + 3]
        );
        // Empty sort cells stay last even in descending order.
        assert_eq!(result.meta["rowsMatched"], 4);
        assert_eq!(result.meta["rowsReturned"], 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn where_operators_cover_numeric_contains_in_and_empty() {
        let dir = scratch("where");
        std::fs::write(dir.join("orders.csv"), ORDERS).expect("write");
        let result = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "orders.csv",
                "where": [
                    {"column": "total", "op": ">=", "value": 7.5},
                    {"column": "rep", "op": "contains", "value": "a"},
                    {"column": "region", "op": "in", "value": ["north", "east"]},
                    {"column": "status", "op": "=", "value": "paid"}
                ],
                "select": ["id", "rep"]
            }),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("2 of 5 matched"),
            "{}",
            result.output
        );
        assert!(result.output.contains("Ada"), "{}", result.output);
        assert!(!result.output.contains("Bob"), "{}", result.output);

        let empty = DataQueryTool.call(call(
            &dir,
            json!({"path": "orders.csv", "where": [{"column": "total", "op": "empty"}], "select": ["id"]}),
        ));
        assert!(!empty.is_error, "{}", empty.output);
        assert!(empty.output.contains("1 of 5 matched"), "{}", empty.output);

        let json_out = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "orders.csv",
                "where": [{"column": "id", "op": "<=", "value": 2}],
                "select": ["id", "total"],
                "format": "json"
            }),
        ));
        assert!(!json_out.is_error, "{}", json_out.output);
        let rows: Value = serde_json::from_str(&json_out.output).expect("json array");
        assert_eq!(rows[0]["id"], json!(1));
        assert_eq!(rows[0]["total"], json!(12.5));
        assert_eq!(rows[1]["total"], json!(7.5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aggregates_handle_median_min_max_and_empty_input() {
        let dir = scratch("stats");
        std::fs::write(
            dir.join("scores.json"),
            r#"[{"team":"a","score":10},{"team":"a","score":30},{"team":"a","score":20},{"team":"b","score":5}]"#,
        )
        .expect("write");
        let result = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "scores.json",
                "groupBy": "team",
                "aggregates": [
                    {"column": "score", "op": "median", "as": "mid"},
                    {"column": "score", "op": "avg", "as": "mean"},
                    {"column": "score", "op": "min", "as": "low"},
                    {"column": "score", "op": "max", "as": "high"}
                ],
                "sort": [{"column": "team"}],
                "format": "json"
            }),
        ));
        assert!(!result.is_error, "{}", result.output);
        let rows: Value = serde_json::from_str(&result.output).expect("json");
        assert_eq!(rows[0]["mid"], json!(20));
        assert_eq!(rows[0]["mean"], json!(20));
        assert_eq!(rows[0]["low"], json!(10));
        assert_eq!(rows[0]["high"], json!(30));
        assert_eq!(rows[1]["mid"], json!(5));

        let none = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "scores.json",
                "where": [{"column": "team", "op": "=", "value": "zzz"}],
                "aggregates": [{"op": "count"}]
            }),
        ));
        assert!(!none.is_error, "{}", none.output);
        assert!(
            none.output
                .contains("aggregate: 1 row(s) from 0 matched row(s)"),
            "{}",
            none.output
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn markdown_input_and_csv_output_round_trip() {
        let dir = scratch("markdown");
        std::fs::write(
            dir.join("table.md"),
            "| name | qty |\n| --- | --- |\n| bolt | 4 |\n| nut | 6 |\n",
        )
        .expect("write");
        let result = DataQueryTool.call(call(
            &dir,
            json!({"path": "table.md", "sort": [{"column": "qty", "desc": true}], "format": "csv"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "name,qty\nnut,6\nbolt,4\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queries_jsonl_and_sqlite_tables_with_the_same_engine() {
        let dir = scratch("jsonl-sqlite");
        std::fs::write(
            dir.join("orders.jsonl"),
            concat!(
                "{\"region\":\"north\",\"total\":10}\n",
                "{\"region\":\"north\",\"total\":5.5}\n",
                "{\"region\":\"south\",\"total\":4}\n"
            ),
        )
        .expect("write jsonl");
        let jsonl = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "orders.jsonl",
                "groupBy": "region",
                "aggregates": [{"column": "total", "op": "sum", "as": "revenue"}],
                "sort": [{"column": "revenue", "desc": true}],
                "format": "json"
            }),
        ));
        assert!(!jsonl.is_error, "{}", jsonl.output);
        let rows: Value = serde_json::from_str(&jsonl.output).expect("json");
        assert_eq!(rows[0]["region"], "north");
        assert_eq!(rows[0]["revenue"], 15.5);
        assert_eq!(rows[1]["revenue"], 4);

        let path = dir.join("shop.sqlite");
        let connection = rusqlite::Connection::open(&path).expect("create sqlite");
        connection
            .execute_batch(
                "CREATE TABLE orders (id INTEGER, region TEXT, total REAL);\
                 INSERT INTO orders VALUES (1, 'north', 12.5), (2, 'north', 7.5), (3, 'south', 5);\
                 CREATE TABLE other (x TEXT); INSERT INTO other VALUES ('a');",
            )
            .expect("schema");
        drop(connection);
        let sqlite = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "shop.sqlite",
                "where": [{"column": "region", "op": "=", "value": "north"}],
                "aggregates": [{"column": "total", "op": "sum", "as": "revenue"}],
                "format": "json"
            }),
        ));
        assert!(!sqlite.is_error, "{}", sqlite.output);
        let rows: Value = serde_json::from_str(&sqlite.output).expect("json");
        assert_eq!(rows[0]["revenue"], 20);
        assert_eq!(sqlite.meta["rowsMatched"], 2);

        let other = DataQueryTool.call(call(
            &dir,
            json!({"path": "shop.sqlite", "table": "other", "select": ["x"]}),
        ));
        assert!(!other.is_error, "{}", other.output);
        assert!(other.output.contains("1 of 1 matched"), "{}", other.output);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runs_raw_readonly_sqlite_sql_and_paginates() {
        let dir = scratch("sqlite-sql");
        let path = dir.join("shop.sqlite");
        let connection = rusqlite::Connection::open(&path).expect("create sqlite");
        connection
            .execute_batch(
                "CREATE TABLE orders (id INTEGER, region TEXT, total REAL);\
                 INSERT INTO orders VALUES (1, 'north', 12.5), (2, 'north', 7.5), (3, 'south', 5);",
            )
            .expect("schema");
        drop(connection);
        let grouped = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "shop.sqlite",
                "sql": "SELECT region, SUM(total) AS revenue, COUNT(*) AS n FROM orders GROUP BY region ORDER BY revenue DESC",
                "format": "json"
            }),
        ));
        assert!(!grouped.is_error, "{}", grouped.output);
        let rows: Value = serde_json::from_str(&grouped.output).expect("json");
        assert_eq!(rows[0]["region"], "north");
        assert_eq!(rows[0]["revenue"], 20);
        assert_eq!(rows[0]["n"], 2);
        assert_eq!(rows[1]["revenue"], 5);
        assert_eq!(grouped.meta["rowsReturned"], 2);
        assert_eq!(grouped.meta["truncated"], false);
        assert!(grouped.meta["sql"]
            .as_str()
            .unwrap()
            .starts_with("SELECT region"));

        let paged = DataQueryTool.call(call(
            &dir,
            json!({
                "path": "shop.sqlite",
                "sql": "SELECT id FROM orders ORDER BY id",
                "limit": 1,
                "offset": 1,
                "format": "json"
            }),
        ));
        assert!(!paged.is_error, "{}", paged.output);
        let page: Value = serde_json::from_str(&paged.output).expect("json");
        assert_eq!(page.as_array().unwrap().len(), 1);
        assert_eq!(page[0]["id"], 2);
        assert_eq!(paged.meta["rowsMatched"], 3);
        assert_eq!(paged.meta["rowsReturned"], 1);

        let literal = DataQueryTool.call(call(
            &dir,
            json!({"path": "shop.sqlite", "sql": "SELECT 'a;b' AS v; -- trailing comment"}),
        ));
        assert!(!literal.is_error, "{}", literal.output);
        assert!(literal.output.contains("a;b"), "{}", literal.output);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_writes_multiple_statements_and_non_sqlite_sql() {
        let dir = scratch("sqlite-sql-deny");
        let path = dir.join("shop.sqlite");
        let connection = rusqlite::Connection::open(&path).expect("create sqlite");
        connection
            .execute_batch(
                "CREATE TABLE orders (id INTEGER, total REAL);\
                 INSERT INTO orders VALUES (1, 10), (2, 20);",
            )
            .expect("schema");
        drop(connection);
        for sql in [
            "DELETE FROM orders",
            "UPDATE orders SET total = 0",
            "INSERT INTO orders VALUES (3, 30)",
            "PRAGMA table_info(orders)",
            "ATTACH ':memory:' AS m",
            "SELECT 1; SELECT 2",
            "SELEC broken",
        ] {
            let refused =
                DataQueryTool.call(call(&dir, json!({"path": "shop.sqlite", "sql": sql})));
            assert!(refused.is_error, "{sql} should be refused");
            assert_eq!(refused.code, ERR_BAD_ARGS, "{sql}: {}", refused.output);
        }
        let intact = DataQueryTool.call(call(
            &dir,
            json!({"path": "shop.sqlite", "sql": "SELECT COUNT(*) AS n FROM orders", "format": "json"}),
        ));
        assert!(!intact.is_error, "{}", intact.output);
        let rows: Value = serde_json::from_str(&intact.output).expect("json");
        assert_eq!(rows[0]["n"], 2);

        std::fs::write(dir.join("orders.csv"), ORDERS).expect("write csv");
        let not_sqlite = DataQueryTool.call(call(
            &dir,
            json!({"path": "orders.csv", "sql": "SELECT * FROM orders"}),
        ));
        assert!(not_sqlite.is_error);
        assert_eq!(not_sqlite.code, "data_unsupported");

        let conflict = DataQueryTool.call(call(
            &dir,
            json!({"path": "shop.sqlite", "sql": "SELECT * FROM orders", "select": ["id"]}),
        ));
        assert!(conflict.is_error);
        assert!(
            conflict.output.contains("cannot be combined"),
            "{}",
            conflict.output
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_unknown_columns_and_bad_requests() {
        let dir = scratch("errors");
        std::fs::write(dir.join("orders.csv"), ORDERS).expect("write");
        let unknown = DataQueryTool.call(call(
            &dir,
            json!({"path": "orders.csv", "where": [{"column": "nope", "op": "=", "value": 1}]}),
        ));
        assert!(unknown.is_error);
        assert_eq!(unknown.code, ERR_BAD_ARGS);
        assert!(
            unknown.output.contains("no column \"nope\""),
            "{}",
            unknown.output
        );
        assert!(unknown.output.contains("region"), "{}", unknown.output);

        let bad_op = DataQueryTool.call(call(
            &dir,
            json!({"path": "orders.csv", "where": [{"column": "id", "op": "~=", "value": 1}]}),
        ));
        assert!(bad_op.is_error);
        assert!(
            bad_op.output.contains("unknown operator"),
            "{}",
            bad_op.output
        );

        let select_with_agg = DataQueryTool.call(call(
            &dir,
            json!({"path": "orders.csv", "select": ["id"], "aggregates": [{"op": "count"}]}),
        ));
        assert!(select_with_agg.is_error);
        assert!(
            select_with_agg.output.contains("select cannot be combined"),
            "{}",
            select_with_agg.output
        );

        let missing = DataQueryTool.call(call(&dir, json!({"path": "gone.csv"})));
        assert!(missing.is_error);
        assert!(
            missing.output.contains("does not exist"),
            "{}",
            missing.output
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
