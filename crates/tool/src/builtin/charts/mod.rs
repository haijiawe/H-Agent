//! `chart`: render a chart or a flow diagram to a standalone SVG or PNG file.
//!
//! Everything here is pure Rust: SVG output is built as a string, PNG output is
//! painted by the sibling `raster` module (built-in 5x7 ASCII font plus a
//! zlib/CRC encoder over existing `flate2`). No browser, no plotting library,
//! no external command. The layout arithmetic (nice axis ticks, label
//! skipping, pie arc angles, flow wrapping) is the reason this lives in the
//! tool crate instead of being a prompt that asks a shell to draw: the output
//! is deterministic for the same numbers on every machine, and both formats
//! open in any browser or image viewer without a network round trip. PNG text
//! is limited to the built-in ASCII font; CJK labels need SVG.
//!
//! Input comes either inline (`labels` + `values`/`series`) or from a table
//! file (`file` + `x`/`y`), parsed by the same reader `data_inspect` and
//! `data_query` use. `chart` writes exactly one new file; an existing file is
//! refused unless `overwrite` is true, the same contract as `office_write`.

use std::fmt::Write as _;
use std::fs;

use serde::Deserialize;
use serde_json::json;

use crate::contract::{decode_args, Call, Result, CODE_IO_ERROR};
use crate::Tool;

use crate::builtin::data::{load, Column};

mod raster;

pub const CODE_CHART_EXISTS: &str = "chart_exists";

const DEFAULT_WIDTH: u32 = 720;
const DEFAULT_HEIGHT: u32 = 420;
const MIN_SIDE: u32 = 240;
const MAX_SIDE: u32 = 2000;
const MAX_FLOW_STEPS: usize = 20;
const PALETTE: [&str; 8] = [
    "#2563eb", "#dc2626", "#16a34a", "#d97706", "#7c3aed", "#0891b2", "#db2777", "#65a30d",
];

pub struct ChartTool;

#[derive(Deserialize)]
struct ChartArgs {
    path: String,
    kind: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    x: Option<String>,
    #[serde(default)]
    y: Option<OneOrMany>,
    #[serde(default)]
    labels: Option<Vec<String>>,
    #[serde(default)]
    values: Option<Vec<Option<f64>>>,
    #[serde(default)]
    series: Option<Vec<SeriesArg>>,
    #[serde(default)]
    steps: Option<Vec<String>>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, Clone)]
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

type SeriesData = (Vec<String>, Vec<Series>);

#[derive(Deserialize)]
struct SeriesArg {
    #[serde(default)]
    name: Option<String>,
    values: Vec<Option<f64>>,
}

struct Series {
    name: String,
    values: Vec<Option<f64>>,
}

enum Data {
    Series {
        labels: Vec<String>,
        series: Vec<Series>,
    },
    Flow {
        steps: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bar,
    Line,
    Area,
    Pie,
    Flow,
}

impl Kind {
    fn parse(raw: &str) -> Option<Kind> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bar" | "column" => Some(Kind::Bar),
            "line" => Some(Kind::Line),
            "area" => Some(Kind::Area),
            "pie" | "donut" => Some(Kind::Pie),
            "flow" | "diagram" => Some(Kind::Flow),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Bar => "bar",
            Kind::Line => "line",
            Kind::Area => "area",
            Kind::Pie => "pie",
            Kind::Flow => "flow",
        }
    }
}

impl Tool for ChartTool {
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "chart".into(),
            description: "Render a chart or flow diagram to a standalone SVG or PNG file (no \
                browser, no network). Kinds: bar, line, area, pie take labels + values or \
                series, or a table file with x and y columns; flow takes ordered steps drawn \
                as boxes joined by arrows. Choose .svg (full Unicode text) or .png (built-in \
                ASCII font; CJK labels fall back to placeholder boxes). Writes one new file; \
                refuses to replace an existing file unless overwrite is true. Example: \
                {\"path\":\"out/sales.png\",\"kind\":\"bar\",\"title\":\"Sales\",\
                \"labels\":[\"Q1\",\"Q2\"],\"values\":[12,18]}"
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Output .svg or .png path, relative to the workspace unless absolute."},
                    "kind": {"type": "string", "enum": ["bar", "line", "area", "pie", "flow"]},
                    "title": {"type": "string"},
                    "file": {"type": "string", "description": "CSV, TSV, JSON or Markdown table to chart instead of inline labels/values."},
                    "x": {"type": "string", "description": "Label column from file. Default: first column."},
                    "y": {
                        "description": "Numeric column or columns from file. Default: every numeric column except x.",
                        "oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]
                    },
                    "labels": {"type": "array", "items": {"type": "string"}},
                    "values": {"type": "array", "items": {"type": ["number", "null"]}, "description": "Single series values; null leaves a gap."},
                    "series": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string"},
                                "values": {"type": "array", "items": {"type": ["number", "null"]}}
                            },
                            "required": ["values"]
                        }
                    },
                    "steps": {"type": "array", "items": {"type": "string"}, "description": "flow only: ordered step labels."},
                    "width": {"type": "integer", "minimum": MIN_SIDE, "maximum": MAX_SIDE, "description": "Default 720."},
                    "height": {"type": "integer", "minimum": MIN_SIDE, "maximum": MAX_SIDE, "description": "Default 420."},
                    "overwrite": {"type": "boolean", "description": "Set true to replace an existing file. Defaults to false."},
                    "escalate": {"type": "boolean", "description": "Ask the operator to allow writing outside the workspace."}
                },
                "required": ["path", "kind"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ChartArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let Some(kind) = Kind::parse(&args.kind) else {
            return Result::error(
                crate::contract::ERR_BAD_ARGS,
                format!(
                    "chart: unknown kind {:?}; use bar, line, area, pie or flow",
                    args.kind
                ),
            );
        };
        if args.path.trim().is_empty() {
            return Result::error(crate::contract::ERR_BAD_ARGS, "chart: path is required");
        }
        let path = match crate::builtin::fs::resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("");
        let is_svg = extension.eq_ignore_ascii_case("svg");
        let is_png = extension.eq_ignore_ascii_case("png");
        if !is_svg && !is_png {
            return Result::error(
                crate::contract::ERR_BAD_ARGS,
                format!("chart: {:?} must end with .svg or .png", args.path),
            );
        }
        let width = args
            .width
            .unwrap_or(DEFAULT_WIDTH)
            .clamp(MIN_SIDE, MAX_SIDE);
        let height = args
            .height
            .unwrap_or(DEFAULT_HEIGHT)
            .clamp(MIN_SIDE, MAX_SIDE);

        let data = match resolve_data(&call, kind, args.file.as_deref(), &args) {
            Ok(data) => data,
            Err(message) => return Result::error(crate::contract::ERR_BAD_ARGS, message),
        };
        let title = args
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty());
        let summary = match &data {
            Data::Flow { steps } => format!("steps: {}", steps.len()),
            Data::Series { labels, series } => match kind {
                Kind::Pie => {
                    let slices = series.first().map(|item| item.values.len()).unwrap_or(0);
                    format!("labels: {}, slices: {slices}", labels.len())
                }
                _ => format!("labels: {}, series: {}", labels.len(), series.len()),
            },
        };
        let bytes: Vec<u8> = if is_png {
            match raster::render(width, height, title, kind, &data) {
                Ok(bytes) => bytes,
                Err(message) => {
                    return Result::error(crate::contract::ERR_BAD_ARGS, message);
                }
            }
        } else {
            let svg = match &data {
                Data::Flow { steps } => draw_flow(width, height, title, steps),
                Data::Series { labels, series } => match kind {
                    Kind::Pie => {
                        let empty: Vec<Option<f64>> = Vec::new();
                        let values = series.first().map(|item| &item.values).unwrap_or(&empty);
                        draw_pie(width, height, title, labels, values)
                    }
                    Kind::Flow => draw_flow(width, height, title, &[]),
                    _ => draw_cartesian(width, height, title, kind, labels, series),
                },
            };
            svg.into_bytes()
        };
        if path.exists() {
            if !args.overwrite {
                return Result::error(
                    CODE_CHART_EXISTS,
                    format!(
                        "chart: {} already exists; pass overwrite: true if replacing it is intended",
                        path.display()
                    ),
                );
            }
            if !path.is_file() {
                return Result::error(
                    CODE_IO_ERROR,
                    format!("chart: {} exists and is not a regular file", path.display()),
                );
            }
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(error) = fs::create_dir_all(parent) {
                    return Result::error(
                        CODE_IO_ERROR,
                        format!("chart: cannot create {}: {error}", parent.display()),
                    );
                }
            }
        }
        if let Err(error) = fs::write(&path, &bytes) {
            return Result::error(
                CODE_IO_ERROR,
                format!("chart: cannot write {}: {error}", path.display()),
            );
        }
        let format = if is_png { "png" } else { "svg" };
        let body = format!(
            "chart: {}\nfile: {}\nsize: {width}x{height}\n{summary}\n",
            kind.name(),
            args.path
        );
        Result::ok(body)
            .with_meta("path", json!(path.display().to_string()))
            .with_meta("kind", json!(kind.name()))
            .with_meta("format", json!(format))
            .with_meta("bytes", json!(bytes.len()))
    }
}

fn resolve_data(call: &Call, kind: Kind, file: Option<&str>, args: &ChartArgs) -> ResultData {
    if kind == Kind::Flow {
        if args.file.is_some() || args.values.is_some() || args.series.is_some() {
            return Err("chart: flow takes `steps` only, not file, values or series".into());
        }
        let steps: Vec<String> = args
            .steps
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|step| step.trim().to_string())
            .filter(|step| !step.is_empty())
            .collect();
        if steps.is_empty() {
            return Err("chart: flow needs at least one step in `steps`".into());
        }
        if steps.len() > MAX_FLOW_STEPS {
            return Err(format!(
                "chart: flow takes at most {MAX_FLOW_STEPS} steps, got {}",
                steps.len()
            ));
        }
        return Ok(Data::Flow { steps });
    }
    if args.steps.is_some() {
        return Err(format!(
            "chart: `steps` is for kind=flow; kind={} takes labels/values/series or file",
            kind.name()
        ));
    }
    let file = file.map(str::trim).filter(|file| !file.is_empty());
    let inline = args.labels.is_some() || args.values.is_some() || args.series.is_some();
    if file.is_some() && inline {
        return Err(
            "chart: give either `file` or inline `labels`/`values`/`series`, not both".into(),
        );
    }
    let (labels, series) = if let Some(file) = file {
        series_from_file(call, file, args.x.as_deref(), args.y.as_ref())?
    } else if inline {
        series_from_inline(args)?
    } else {
        return Err("chart: pass `file`, `labels`+`values`, or `series`".into());
    };
    if series.is_empty() {
        return Err("chart: at least one series is required".into());
    }
    if labels.is_empty() {
        return Err("chart: at least one label is required".into());
    }
    if kind == Kind::Pie && series.len() > 1 {
        return Err("chart: pie takes one series; use bar or line for several".into());
    }
    for item in &series {
        if item
            .values
            .iter()
            .any(|value| value.is_some_and(|v| !v.is_finite()))
        {
            return Err("chart: values must be finite numbers".into());
        }
    }
    if kind == Kind::Pie
        && series
            .iter()
            .any(|item| item.values.iter().flatten().any(|value| *value < 0.0))
    {
        return Err("chart: pie values must be non-negative".into());
    }
    let has_value = series
        .iter()
        .any(|item| item.values.iter().any(Option::is_some));
    if !has_value {
        return Err("chart: the data has no numeric values to plot".into());
    }
    Ok(Data::Series { labels, series })
}

type ResultData = std::result::Result<Data, String>;

fn series_from_inline(args: &ChartArgs) -> std::result::Result<SeriesData, String> {
    let mut series: Vec<Series> = Vec::new();
    if let Some(values) = &args.values {
        series.push(Series {
            name: "value".into(),
            values: values.clone(),
        });
    }
    for (index, item) in args.series.as_deref().unwrap_or(&[]).iter().enumerate() {
        let name = item
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("series {}", index + 1));
        series.push(Series {
            name,
            values: item.values.clone(),
        });
    }
    let longest = series
        .iter()
        .map(|item| item.values.len())
        .max()
        .unwrap_or(0);
    let labels: Vec<String> = match &args.labels {
        Some(labels) => labels
            .iter()
            .map(|label| label.trim().to_string())
            .collect(),
        None => (1..=longest).map(|index| index.to_string()).collect(),
    };
    if let Some(labels) = &args.labels {
        if labels.len() != longest {
            return Err(format!(
                "chart: labels has {} entries but the series have {longest} values",
                labels.len()
            ));
        }
    }
    for item in &mut series {
        if item.values.len() < labels.len() {
            item.values.resize(labels.len(), None);
        }
    }
    Ok((labels, series))
}

fn find_column(columns: &[Column], wanted: &str) -> Option<usize> {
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

fn series_from_file(
    call: &Call,
    file: &str,
    x: Option<&str>,
    y: Option<&OneOrMany>,
) -> std::result::Result<SeriesData, String> {
    let (_, table) = load(call, file, "chart", None).map_err(|result| {
        // `load` already chose the right code (not found, malformed, ...); the
        // caller wraps errors as bad arguments, so strip nothing and keep the
        // text — it already names the tool and the path.
        result.output.replacen("chart: ", "", 1)
    })?;
    let x_index = match x.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => Some(find_column(&table.columns, name).ok_or_else(|| {
            format!(
                "chart: x column {:?} not found; columns: {}",
                name,
                table
                    .columns
                    .iter()
                    .map(|column| column.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?),
        None => Some(0),
    };
    let y_indices: Vec<usize> = match y {
        Some(columns) => {
            let mut indices = Vec::new();
            for name in columns.clone().into_vec() {
                let index = find_column(&table.columns, &name).ok_or_else(|| {
                    format!(
                        "chart: y column {:?} not found; columns: {}",
                        name,
                        table
                            .columns
                            .iter()
                            .map(|column| column.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })?;
                indices.push(index);
            }
            indices
        }
        None => (0..table.columns.len())
            .filter(|&index| Some(index) != x_index && table.columns[index].kind.is_numeric())
            .collect(),
    };
    if y_indices.is_empty() {
        return Err(
            "chart: no numeric column to plot; name one with `y` or pass labels/values".into(),
        );
    }
    let labels: Vec<String> = table
        .sample
        .iter()
        .map(|row| {
            x_index
                .and_then(|index| row.get(index))
                .map(|cell| cell.trim().to_string())
                .unwrap_or_default()
        })
        .collect();
    let mut series = Vec::with_capacity(y_indices.len());
    for index in y_indices {
        let values: Vec<Option<f64>> = table
            .sample
            .iter()
            .map(|row| {
                row.get(index)
                    .map(|cell| cell.trim())
                    .filter(|cell| !cell.is_empty())
                    .and_then(|cell| cell.parse::<f64>().ok())
                    .filter(|value| value.is_finite())
            })
            .collect();
        let name = table.columns[index].name.clone();
        if values.iter().any(Option::is_some) {
            series.push(Series { name, values });
        }
    }
    if series.is_empty() {
        return Err(format!(
            "chart: column(s) {:?} hold no numbers",
            table
                .columns
                .iter()
                .skip(x_index.map(|index| index + 1).unwrap_or(0))
                .map(|column| column.name.as_str())
                .collect::<Vec<_>>()
        ));
    }
    Ok((labels, series))
}

// ---------------------------------------------------------------------------
// SVG primitives and layout arithmetic
// ---------------------------------------------------------------------------

fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// One decimal place, trailing `.0` dropped: SVG coordinates stay short and
/// byte-identical across runs for the same numbers.
fn n(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if rounded == 0.0 {
        return "0".into();
    }
    if rounded.fract() == 0.0 {
        return format!("{}", rounded as i64);
    }
    format!("{rounded:.1}")
}

fn fmt_value(value: f64) -> String {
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

fn fmt_tick(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let abs = value.abs();
    if abs >= 1e7 || abs < 1e-3 {
        return format!("{value:.2e}");
    }
    fmt_value(value)
}

struct Frame {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Frame {
    fn right(&self) -> f64 {
        self.x + self.w
    }

    fn bottom(&self) -> f64 {
        self.y + self.h
    }
}

fn svg_open(width: u32, height: u32) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"0 0 {width} {height}\" font-family=\"system-ui, -apple-system, 'Segoe UI', \
         'Microsoft YaHei', sans-serif\" font-size=\"12\">\n"
    )
}

/// One `<text>` element: position, anchor, colour, size, weight and content.
#[allow(clippy::too_many_arguments)]
fn text_at(
    out: &mut String,
    x: f64,
    y: f64,
    anchor: &str,
    fill: &str,
    size: u32,
    weight: &str,
    content: &str,
) {
    let _ = write!(
        out,
        "<text x=\"{}\" y=\"{}\" text-anchor=\"{anchor}\" fill=\"{fill}\" font-size=\"{size}\"",
        n(x),
        n(y)
    );
    if !weight.is_empty() {
        let _ = write!(out, " font-weight=\"{weight}\"");
    }
    let _ = writeln!(out, ">{}</text>", esc(content));
}

fn truncate_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    if max <= 1 {
        return text.chars().take(max).collect();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// "Nice" axis bounds and tick values (1/2/2.5/5/10 × 10^k steps).
fn nice_ticks(min: f64, max: f64, target: usize) -> (f64, f64, Vec<f64>) {
    let mut lo = min.min(max);
    let mut hi = max.max(min);
    if !lo.is_finite() || !hi.is_finite() {
        lo = 0.0;
        hi = 1.0;
    }
    if (hi - lo).abs() < 1e-12 {
        if hi == 0.0 {
            hi = 1.0;
        } else if hi > 0.0 {
            lo = 0.0;
        } else {
            hi = 0.0;
        }
    }
    let raw = (hi - lo) / target.max(1) as f64;
    let magnitude = 10f64.powf(raw.log10().floor());
    let normalized = raw / magnitude;
    let step = magnitude
        * if normalized <= 1.0 {
            1.0
        } else if normalized <= 2.0 {
            2.0
        } else if normalized <= 2.5 {
            2.5
        } else if normalized <= 5.0 {
            5.0
        } else {
            10.0
        };
    let start = (lo / step).floor() * step;
    let end = (hi / step).ceil() * step;
    let count = (((end - start) / step).round() as usize + 1).min(24);
    let mut ticks = Vec::with_capacity(count);
    for index in 0..count {
        let value = start + step * index as f64;
        ticks.push(if value.abs() < step * 1e-9 {
            0.0
        } else {
            value
        });
    }
    (start, end, ticks)
}

fn legend_width(series: &[Series]) -> f64 {
    series
        .iter()
        .map(|item| 24.0 + item.name.chars().count() as f64 * 7.0 + 16.0)
        .sum()
}

fn draw_legend(out: &mut String, series: &[Series], x: f64, y: f64) {
    let mut cursor = x;
    for (index, item) in series.iter().enumerate() {
        let color = PALETTE[index % PALETTE.len()];
        let _ = writeln!(
            out,
            "<rect x=\"{}\" y=\"{}\" width=\"12\" height=\"12\" rx=\"2\" fill=\"{color}\"/>",
            n(cursor),
            n(y - 10.0)
        );
        text_at(
            out,
            cursor + 17.0,
            y,
            "start",
            "#374151",
            12,
            "",
            &item.name,
        );
        cursor += 24.0 + item.name.chars().count() as f64 * 7.0 + 16.0;
    }
}

fn draw_cartesian(
    width: u32,
    height: u32,
    title: Option<&str>,
    kind: Kind,
    labels: &[String],
    series: &[Series],
) -> String {
    let mut out = svg_open(width, height);
    let w = width as f64;
    let h = height as f64;
    let mut top = if title.is_some() { 44.0 } else { 16.0 };
    if let Some(title) = title {
        text_at(
            &mut out,
            w / 2.0,
            26.0,
            "middle",
            "#111827",
            17,
            "600",
            title,
        );
    }
    if series.len() > 1 {
        let lw = legend_width(series);
        let lx = (w - 24.0 - lw).max(64.0);
        draw_legend(&mut out, series, lx, top + 6.0);
        top += 20.0;
    }
    let left = 64.0;
    let right_pad = 24.0;
    let bottom_pad = 54.0;
    let frame = Frame {
        x: left,
        y: top + 8.0,
        w: (w - left - right_pad).max(40.0),
        h: (h - top - 8.0 - bottom_pad).max(40.0),
    };

    let mut data_min = f64::INFINITY;
    let mut data_max = f64::NEG_INFINITY;
    for item in series {
        for value in item.values.iter().flatten() {
            data_min = data_min.min(*value);
            data_max = data_max.max(*value);
        }
    }
    let (min, max) = if kind == Kind::Bar {
        (0.0f64.min(data_min), 0.0f64.max(data_max))
    } else {
        (data_min, data_max)
    };
    let (lo, hi, ticks) = nice_ticks(min, max, 5);
    let y_of = |value: f64| -> f64 {
        let span = (hi - lo).max(f64::EPSILON);
        frame.bottom() - (value - lo) / span * frame.h
    };

    // Y grid, tick labels and zero baseline.
    for tick in &ticks {
        let y = y_of(*tick);
        let _ = writeln!(
            out,
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#e5e7eb\" stroke-width=\"1\"/>",
            n(frame.x),
            n(y),
            n(frame.right()),
            n(y)
        );
        text_at(
            &mut out,
            frame.x - 8.0,
            y + 4.0,
            "end",
            "#4b5563",
            11,
            "",
            &fmt_tick(*tick),
        );
    }
    let zero_y = if lo <= 0.0 && hi >= 0.0 {
        y_of(0.0)
    } else {
        frame.bottom()
    };
    let _ = writeln!(
        out,
        "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#9ca3af\" stroke-width=\"1.2\"/>",
        n(frame.x),
        n(frame.bottom()),
        n(frame.right()),
        n(frame.bottom())
    );
    if (zero_y - frame.bottom()).abs() > 0.5 {
        let _ = writeln!(
            out,
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#9ca3af\" stroke-width=\"1.2\"/>",
            n(frame.x),
            n(zero_y),
            n(frame.right()),
            n(zero_y)
        );
    }

    let count = labels.len().max(1);
    match kind {
        Kind::Bar => {
            let slot = frame.w / count as f64;
            let inner_pad = slot * 0.18;
            let usable = (slot - inner_pad).max(1.0);
            let bar_w = (usable / series.len() as f64).max(1.0);
            let show_values = count * series.len() <= 16;
            for (category, label) in labels.iter().enumerate() {
                for (s, item) in series.iter().enumerate() {
                    let Some(Some(value)) = item.values.get(category) else {
                        continue;
                    };
                    let x = frame.x + slot * category as f64 + inner_pad / 2.0 + bar_w * s as f64;
                    let y_value = y_of(*value);
                    let y = y_value.min(zero_y);
                    let bar_h = (y_value - zero_y).abs().max(0.5);
                    let _ = writeln!(
                        out,
                        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"3\" fill=\"{}\"/>",
                        n(x),
                        n(y),
                        n((bar_w - 1.0).max(0.5)),
                        n(bar_h),
                        PALETTE[s % PALETTE.len()]
                    );
                    if show_values {
                        let label_y = if *value >= 0.0 {
                            y - 4.0
                        } else {
                            y + bar_h + 11.0
                        };
                        text_at(
                            &mut out,
                            x + bar_w / 2.0,
                            label_y,
                            "middle",
                            "#374151",
                            10,
                            "",
                            &fmt_value(*value),
                        );
                    }
                }
                let step = label_step(slot);
                if category % step == 0 {
                    let max_chars = (((slot * step as f64) / 7.0).floor() as usize).clamp(3, 40);
                    text_at(
                        &mut out,
                        frame.x + slot * (category as f64 + 0.5),
                        frame.bottom() + 18.0,
                        "middle",
                        "#374151",
                        11,
                        "",
                        &truncate_chars(label, max_chars),
                    );
                }
            }
        }
        Kind::Line | Kind::Area => {
            let x_of = |index: usize| -> f64 {
                if count == 1 {
                    frame.x + frame.w / 2.0
                } else {
                    frame.x + frame.w * index as f64 / (count - 1) as f64
                }
            };
            let step = label_step(frame.w / count as f64);
            for (index, label) in labels.iter().enumerate() {
                if index % step == 0 {
                    let max_chars = (((frame.w / count as f64) * step as f64 / 7.0).floor()
                        as usize)
                        .clamp(3, 40);
                    text_at(
                        &mut out,
                        x_of(index),
                        frame.bottom() + 18.0,
                        "middle",
                        "#374151",
                        11,
                        "",
                        &truncate_chars(label, max_chars),
                    );
                }
            }
            for (s, item) in series.iter().enumerate() {
                let color = PALETTE[s % PALETTE.len()];
                // Split into contiguous runs so a null leaves a gap instead of
                // drawing a line through it.
                let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
                let mut current: Vec<(f64, f64)> = Vec::new();
                for index in 0..count {
                    match item.values.get(index).copied().flatten() {
                        Some(value) => current.push((x_of(index), y_of(value))),
                        None => {
                            if !current.is_empty() {
                                runs.push(std::mem::take(&mut current));
                            }
                        }
                    }
                }
                if !current.is_empty() {
                    runs.push(current);
                }
                for run in &runs {
                    let points: Vec<String> = run
                        .iter()
                        .map(|(x, y)| format!("{} {}", n(*x), n(*y)))
                        .collect();
                    if kind == Kind::Area && run.len() >= 2 {
                        let first_x = run.first().map(|point| point.0).unwrap_or(frame.x);
                        let last_x = run.last().map(|point| point.0).unwrap_or(frame.x);
                        let _ = writeln!(
                            out,
                            "<path d=\"M {} {} L {} L {} {} Z\" fill=\"{color}\" fill-opacity=\"0.16\" stroke=\"none\"/>",
                            n(first_x),
                            n(frame.bottom()),
                            points.join(" L "),
                            n(last_x),
                            n(frame.bottom())
                        );
                    }
                    if run.len() >= 2 {
                        let _ = writeln!(
                            out,
                            "<polyline points=\"{}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2.5\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/>",
                            points.join(" ")
                        );
                    }
                    for (x, y) in run {
                        let _ = writeln!(
                            out,
                            "<circle cx=\"{}\" cy=\"{}\" r=\"3.5\" fill=\"{color}\" stroke=\"#ffffff\" stroke-width=\"1.2\"/>",
                            n(*x),
                            n(*y)
                        );
                    }
                }
            }
        }
        Kind::Pie | Kind::Flow => {}
    }
    out.push_str("</svg>\n");
    out
}

fn label_step(slot: f64) -> usize {
    if slot >= 42.0 || slot <= 0.0 {
        1
    } else {
        (42.0 / slot).ceil() as usize
    }
}

fn draw_pie(
    width: u32,
    height: u32,
    title: Option<&str>,
    labels: &[String],
    values: &[Option<f64>],
) -> String {
    let mut out = svg_open(width, height);
    let w = width as f64;
    let h = height as f64;
    let top = if title.is_some() { 44.0 } else { 16.0 };
    if let Some(title) = title {
        text_at(
            &mut out,
            w / 2.0,
            26.0,
            "middle",
            "#111827",
            17,
            "600",
            title,
        );
    }
    let legend_w = 170.0f64.min(w * 0.35);
    let frame = Frame {
        x: 16.0,
        y: top + 8.0,
        w: w - 32.0,
        h: h - top - 24.0,
    };
    let pie_w = (frame.w - legend_w).max(40.0);
    let cx = frame.x + pie_w / 2.0;
    let cy = frame.y + frame.h / 2.0;
    let radius = (pie_w / 2.0).min(frame.h / 2.0) - 8.0;
    let cleaned: Vec<(String, f64)> = labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let value = values.get(index).copied().flatten().unwrap_or(0.0);
            (label.clone(), value.max(0.0))
        })
        .collect();
    // Negative inputs are rejected before drawing; the clamp above keeps the
    // geometry total even if that check is ever bypassed.
    let total: f64 = cleaned.iter().map(|(_, value)| value).sum();
    let positive: Vec<usize> = cleaned
        .iter()
        .enumerate()
        .filter(|(_, (_, value))| *value > 0.0)
        .map(|(index, _)| index)
        .collect();
    let mut angle = -std::f64::consts::FRAC_PI_2;
    if positive.len() == 1 {
        let index = positive[0];
        let _ = writeln!(
            out,
            "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{}\"/>",
            n(cx),
            n(cy),
            n(radius),
            PALETTE[index % PALETTE.len()]
        );
    } else {
        for &index in &positive {
            let value = cleaned[index].1;
            let sweep = std::f64::consts::TAU * value / total;
            let end = angle + sweep;
            let x1 = cx + radius * angle.cos();
            let y1 = cy + radius * angle.sin();
            let x2 = cx + radius * end.cos();
            let y2 = cy + radius * end.sin();
            let large = if sweep > std::f64::consts::PI { 1 } else { 0 };
            let _ = writeln!(
                out,
                "<path d=\"M {} {} L {} {} A {} {} 0 {large} 1 {} {} Z\" fill=\"{}\" stroke=\"#ffffff\" stroke-width=\"1.5\"/>",
                n(cx),
                n(cy),
                n(x1),
                n(y1),
                n(radius),
                n(radius),
                n(x2),
                n(y2),
                PALETTE[index % PALETTE.len()]
            );
            let pct = value / total * 100.0;
            if pct >= 7.0 && radius > 40.0 {
                let middle = angle + sweep / 2.0;
                let lx = cx + radius * 0.62 * middle.cos();
                let ly = cy + radius * 0.62 * middle.sin() + 4.0;
                text_at(
                    &mut out,
                    lx,
                    ly,
                    "middle",
                    "#ffffff",
                    11,
                    "600",
                    &format!("{pct:.0}%"),
                );
            }
            angle = end;
        }
    }
    // Legend with label, value and share.
    let legend_x = frame.x + pie_w + 8.0;
    let row_h = 20.0;
    let entries: Vec<usize> = cleaned
        .iter()
        .enumerate()
        .filter(|(_, (_, value))| *value > 0.0)
        .map(|(index, _)| index)
        .take(12)
        .collect();
    let legend_h = entries.len() as f64 * row_h;
    let mut y = frame.y + ((frame.h - legend_h) / 2.0).max(0.0) + 12.0;
    for index in entries {
        let (label, value) = &cleaned[index];
        let color = PALETTE[index % PALETTE.len()];
        let _ = writeln!(
            out,
            "<rect x=\"{}\" y=\"{}\" width=\"12\" height=\"12\" rx=\"2\" fill=\"{color}\"/>",
            n(legend_x),
            n(y - 10.0)
        );
        let pct = value / total * 100.0;
        let max_chars = (((legend_w - 26.0) / 7.0).floor() as usize).clamp(4, 24);
        let text = format!(
            "{} {:.0}% ({})",
            truncate_chars(label, max_chars.saturating_sub(8).max(4)),
            pct,
            fmt_value(*value)
        );
        text_at(
            &mut out,
            legend_x + 17.0,
            y,
            "start",
            "#374151",
            11,
            "",
            &text,
        );
        y += row_h;
    }
    out.push_str("</svg>\n");
    out
}

fn char_px(ch: char) -> f64 {
    if ch.is_ascii() {
        7.0
    } else {
        13.0
    }
}

fn text_px(text: &str) -> f64 {
    text.chars().map(char_px).sum()
}

/// Wrap a label into at most two lines that fit `max_px`, ellipsizing the rest.
fn wrap_label(label: &str, max_px: f64) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut width = 0.0;
    for ch in label.chars() {
        let px = char_px(ch);
        if width + px > max_px && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            width = 0.0;
            if lines.len() == 2 {
                break;
            }
        }
        current.push(ch);
        width += px;
    }
    if lines.len() < 2 && !current.is_empty() {
        lines.push(current);
    }
    if lines.len() == 2 {
        // Whatever is left after two lines is cut with an ellipsis.
        let consumed: usize = lines.iter().map(|line| line.chars().count()).sum();
        if consumed < label.chars().count() {
            let second = lines[1].clone();
            let mut shortened: String = second.chars().collect();
            while !shortened.is_empty() && text_px(&shortened) + 13.0 > max_px {
                shortened.pop();
            }
            shortened.push('…');
            lines[1] = shortened;
        }
    }
    lines
}

fn draw_flow(width: u32, height: u32, title: Option<&str>, steps: &[String]) -> String {
    let mut out = svg_open(width, height);
    let w = width as f64;
    let h = height as f64;
    let top = if title.is_some() { 44.0 } else { 16.0 };
    if let Some(title) = title {
        text_at(
            &mut out,
            w / 2.0,
            26.0,
            "middle",
            "#111827",
            17,
            "600",
            title,
        );
    }
    let frame = Frame {
        x: 24.0,
        y: top + 12.0,
        w: w - 48.0,
        h: h - top - 32.0,
    };
    let gap_x = 34.0;
    let gap_y = 36.0;
    let min_box = 96.0;
    let count = steps.len();
    let cols = (((frame.w + gap_x) / (min_box + gap_x)).floor() as usize)
        .max(1)
        .min(count);
    let rows = count.div_ceil(cols);
    let box_w = ((frame.w - gap_x * (cols.saturating_sub(1)) as f64) / cols as f64).min(220.0);
    let box_h = 52.0;
    let row_w = cols as f64 * box_w + (cols.saturating_sub(1)) as f64 * gap_x;
    let x0 = frame.x + ((frame.w - row_w) / 2.0).max(0.0);
    let total_h = rows as f64 * box_h + (rows.saturating_sub(1)) as f64 * gap_y;
    let y0 = frame.y + ((frame.h - total_h) / 2.0).max(0.0);

    let position = |index: usize| -> (f64, f64) {
        let row = index / cols;
        let col = index % cols;
        (
            x0 + col as f64 * (box_w + gap_x),
            y0 + row as f64 * (box_h + gap_y),
        )
    };
    // Connectors first so boxes cover their ends.
    for index in 0..count.saturating_sub(1) {
        let (bx, by) = position(index);
        let (nx, ny) = position(index + 1);
        let stroke = "#64748b";
        if (by - ny).abs() < 0.5 {
            let start_x = bx + box_w + 2.0;
            let end_x = nx - 10.0;
            let mid_y = by + box_h / 2.0;
            let _ = writeln!(
                out,
                "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{stroke}\" stroke-width=\"1.6\"/>",
                n(start_x),
                n(mid_y),
                n(end_x),
                n(mid_y)
            );
            let _ = writeln!(
                out,
                "<polygon points=\"{},{} {},{} {},{}\" fill=\"{stroke}\"/>",
                n(nx - 2.0),
                n(mid_y),
                n(nx - 11.0),
                n(mid_y - 5.0),
                n(nx - 11.0),
                n(mid_y + 5.0)
            );
        } else {
            let sx = bx + box_w / 2.0;
            let sy = by + box_h + 2.0;
            let tx = nx + box_w / 2.0;
            let ty = ny - 4.0;
            let mid_y = by + box_h + gap_y / 2.0;
            let _ = writeln!(
                out,
                "<path d=\"M {} {} L {} {} L {} {} L {} {}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"1.6\" stroke-linejoin=\"round\"/>",
                n(sx),
                n(sy),
                n(sx),
                n(mid_y),
                n(tx),
                n(mid_y),
                n(tx),
                n(ty)
            );
            let _ = writeln!(
                out,
                "<polygon points=\"{},{} {},{} {},{}\" fill=\"{stroke}\"/>",
                n(tx),
                n(ty + 6.0),
                n(tx - 5.0),
                n(ty - 2.0),
                n(tx + 5.0),
                n(ty - 2.0)
            );
        }
    }
    for (index, step) in steps.iter().enumerate() {
        let (x, y) = position(index);
        let _ = writeln!(
            out,
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"10\" fill=\"#eff6ff\" stroke=\"#2563eb\" stroke-width=\"1.6\"/>",
            n(x),
            n(y),
            n(box_w),
            n(box_h)
        );
        let lines = wrap_label(step, (box_w - 16.0).max(24.0));
        let line_h = 15.0;
        let start_y = y + box_h / 2.0 - (lines.len().saturating_sub(1) as f64 * line_h) / 2.0 + 4.0;
        for (line_index, line) in lines.iter().enumerate() {
            text_at(
                &mut out,
                x + box_w / 2.0,
                start_y + line_index as f64 * line_h,
                "middle",
                "#1e3a8a",
                12,
                "500",
                line,
            );
        }
    }
    out.push_str("</svg>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::CODE_OUTSIDE_WORKSPACE;
    use serde_json::Value as Json;
    use std::path::{Path, PathBuf};

    fn call(dir: &Path, args: Json) -> Call {
        Call {
            id: "chart-1".into(),
            name: "chart".into(),
            args,
            workspace: dir.to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-chart-{name}-{}-{}",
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
    fn nice_ticks_cover_the_range_with_round_steps() {
        let (lo, hi, ticks) = nice_ticks(0.0, 97.0, 5);
        assert!(lo <= 0.0 && hi >= 97.0, "{lo}..{hi}");
        assert_eq!(ticks.first().copied(), Some(lo));
        assert_eq!(ticks.last().copied(), Some(hi));
        let (a, b, ticks) = nice_ticks(-3.0, 3.0, 5);
        assert!(a <= -3.0 && b >= 3.0);
        assert!(ticks.contains(&0.0));
        let (_, _, ticks) = nice_ticks(0.0, 0.0, 5);
        assert!(ticks.len() >= 2);
    }

    #[test]
    fn bar_chart_writes_a_complete_svg_and_respects_overwrite() {
        let dir = scratch("bar");
        let result = ChartTool.call(call(
            &dir,
            json!({
                "path": "out/sales.svg",
                "kind": "bar",
                "title": "Quarterly <sales> & more",
                "labels": ["Q1", "Q2", "Q3"],
                "series": [
                    {"name": "2025", "values": [12, 18, 9]},
                    {"name": "2026", "values": [15, 22, 14]}
                ]
            }),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("chart: bar"));
        assert!(result.output.contains("labels: 3, series: 2"));
        let svg = fs::read_to_string(dir.join("out/sales.svg")).expect("svg file");
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.trim_end().ends_with("</svg>"));
        assert!(svg.contains("Quarterly &lt;sales&gt; &amp; more"));
        assert!(svg.contains("2025") && svg.contains("2026"));
        // 3 categories × 2 series = 6 bars (rx="3"); legend swatches use rx="2".
        assert_eq!(svg.matches("rx=\"3\"").count(), 6);
        // Value labels are drawn for a small chart.
        assert!(svg.contains(">22</text>"));
        assert_eq!(result.meta["kind"], json!("bar"));
        assert!(result.meta["bytes"].as_u64().unwrap_or(0) > 500);

        let again = ChartTool.call(call(
            &dir,
            json!({"path": "out/sales.svg", "kind": "bar", "labels": ["a"], "values": [1]}),
        ));
        assert!(again.is_error);
        assert_eq!(again.code, CODE_CHART_EXISTS);
        let forced = ChartTool.call(call(
            &dir,
            json!({"path": "out/sales.svg", "kind": "bar", "labels": ["a"], "values": [1], "overwrite": true}),
        ));
        assert!(!forced.is_error, "{}", forced.output);
        let svg = fs::read_to_string(dir.join("out/sales.svg")).expect("svg file");
        assert!(svg.contains(">a</text>"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn line_and_area_charts_break_on_null_gaps() {
        let dir = scratch("line");
        let result = ChartTool.call(call(
            &dir,
            json!({
                "path": "trend.svg",
                "kind": "line",
                "labels": ["Jan", "Feb", "Mar", "Apr", "May"],
                "series": [{"name": "latency", "values": [10, 12, null, 9, 11]}]
            }),
        ));
        assert!(!result.is_error, "{}", result.output);
        let svg = fs::read_to_string(dir.join("trend.svg")).expect("svg");
        // Two runs: [Jan,Feb] and [Mar..May] → two polylines, four circles.
        assert_eq!(svg.matches("<polyline").count(), 2);
        assert_eq!(svg.matches("<circle").count(), 4);
        assert!(svg.contains(">Jan</text>") && svg.contains(">May</text>"));

        let area = ChartTool.call(call(
            &dir,
            json!({
                "path": "area.svg",
                "kind": "area",
                "labels": ["a", "b", "c"],
                "values": [1, 2, 3]
            }),
        ));
        assert!(!area.is_error, "{}", area.output);
        let svg = fs::read_to_string(dir.join("area.svg")).expect("svg");
        assert!(svg.contains("fill-opacity=\"0.16\""));
        assert_eq!(svg.matches("<polyline").count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pie_chart_sums_shares_and_handles_a_single_slice() {
        let dir = scratch("pie");
        let result = ChartTool.call(call(
            &dir,
            json!({
                "path": "share.svg",
                "kind": "pie",
                "labels": ["Chrome", "Firefox", "Other"],
                "values": [60, 25, 15]
            }),
        ));
        assert!(!result.is_error, "{}", result.output);
        let svg = fs::read_to_string(dir.join("share.svg")).expect("svg");
        assert_eq!(svg.matches("<path d=\"M ").count(), 3);
        assert!(svg.contains(">60%</text>"));
        assert!(svg.contains(">25%</text>"));
        assert!(svg.contains(">15%</text>"));

        let single = ChartTool.call(call(
            &dir,
            json!({"path": "one.svg", "kind": "pie", "labels": ["only"], "values": [5]}),
        ));
        assert!(!single.is_error, "{}", single.output);
        let svg = fs::read_to_string(dir.join("one.svg")).expect("svg");
        assert!(svg.contains("<circle"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flow_diagram_wraps_steps_and_draws_arrows() {
        let dir = scratch("flow");
        let steps: Vec<String> = (1..=5).map(|i| format!("Step {i}")).collect();
        let result = ChartTool.call(call(
            &dir,
            json!({"path": "flow.svg", "kind": "flow", "title": "Pipeline", "steps": steps, "width": 380}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("steps: 5"));
        let svg = fs::read_to_string(dir.join("flow.svg")).expect("svg");
        assert_eq!(svg.matches("<rect x=").count(), 5);
        assert_eq!(svg.matches("<polygon").count(), 4);
        assert!(svg.contains("Pipeline"));
        assert!(svg.contains("Step 5"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn charts_a_numeric_column_from_a_csv() {
        let dir = scratch("csv");
        fs::write(
            dir.join("sales.csv"),
            "month,revenue,cost\nJan,120,80\nFeb,150,90\nMar,130,70\n",
        )
        .expect("write");
        let result = ChartTool.call(call(
            &dir,
            json!({"path": "sales.svg", "kind": "bar", "file": "sales.csv", "title": "Monthly"}),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("labels: 3, series: 2"));
        let svg = fs::read_to_string(dir.join("sales.svg")).expect("svg");
        assert!(svg.contains("revenue") && svg.contains("cost"));
        assert!(svg.contains("Jan") && svg.contains("Mar"));

        // Naming one y column narrows the chart to that series.
        let one = ChartTool.call(call(
            &dir,
            json!({"path": "one.svg", "kind": "line", "file": "sales.csv", "x": "month", "y": "revenue"}),
        ));
        assert!(!one.is_error, "{}", one.output);
        assert!(one.output.contains("series: 1"));

        // A non-numeric y column is an explained error, not an empty chart.
        let bad = ChartTool.call(call(
            &dir,
            json!({"path": "bad.svg", "kind": "bar", "file": "sales.csv", "y": "month"}),
        ));
        assert!(bad.is_error);
        assert!(
            bad.output.contains("hold no numbers") || bad.output.contains("no numeric"),
            "{}",
            bad.output
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_invalid_requests_without_writing() {
        let dir = scratch("errors");
        let bad_kind = ChartTool.call(call(
            &dir,
            json!({"path": "x.svg", "kind": "radar", "labels": ["a"], "values": [1]}),
        ));
        assert!(bad_kind.is_error);
        assert!(bad_kind.output.contains("unknown kind"));

        let not_supported = ChartTool.call(call(
            &dir,
            json!({"path": "x.jpg", "kind": "bar", "labels": ["a"], "values": [1]}),
        ));
        assert!(not_supported.is_error);
        assert!(not_supported.output.contains(".svg or .png"));
        assert!(!dir.join("x.jpg").exists());

        let mismatch = ChartTool.call(call(
            &dir,
            json!({"path": "x.svg", "kind": "bar", "labels": ["a", "b"], "values": [1]}),
        ));
        assert!(mismatch.is_error);
        assert!(
            mismatch.output.contains("labels has 2 entries"),
            "{}",
            mismatch.output
        );

        let both = ChartTool.call(call(
            &dir,
            json!({"path": "x.svg", "kind": "bar", "file": "a.csv", "labels": ["a"], "values": [1]}),
        ));
        assert!(both.is_error);
        assert!(both.output.contains("not both"), "{}", both.output);

        let negative_pie = ChartTool.call(call(
            &dir,
            json!({"path": "x.svg", "kind": "pie", "labels": ["a", "b"], "values": [-1, 3]}),
        ));
        assert!(negative_pie.is_error);
        assert!(
            negative_pie.output.contains("non-negative") || negative_pie.output.contains("pie"),
            "{}",
            negative_pie.output
        );

        let escape = ChartTool.call(call(
            &dir,
            json!({"path": "../outside.svg", "kind": "bar", "labels": ["a"], "values": [1]}),
        ));
        assert!(escape.is_error);
        assert_eq!(escape.code, CODE_OUTSIDE_WORKSPACE);
        assert!(!dir.join("x.svg").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    fn decode_png(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        assert_eq!(
            &bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
        );
        let mut offset = 8usize;
        let mut width = 0u32;
        let mut height = 0u32;
        let mut color_type = 0u8;
        let mut idat = Vec::new();
        let mut saw_end = false;
        while offset + 8 <= bytes.len() {
            let len = u32::from_be_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]) as usize;
            let kind = &bytes[offset + 4..offset + 8];
            let start = offset + 8;
            let end = start + len;
            assert!(end + 4 <= bytes.len(), "truncated chunk");
            if kind == b"IHDR" {
                width = u32::from_be_bytes([
                    bytes[start],
                    bytes[start + 1],
                    bytes[start + 2],
                    bytes[start + 3],
                ]);
                height = u32::from_be_bytes([
                    bytes[start + 4],
                    bytes[start + 5],
                    bytes[start + 6],
                    bytes[start + 7],
                ]);
                color_type = bytes[start + 9];
            } else if kind == b"IDAT" {
                idat.extend_from_slice(&bytes[start..end]);
            } else if kind == b"IEND" {
                saw_end = true;
            }
            offset = end + 4;
        }
        assert!(saw_end, "PNG must end with IEND");
        assert_eq!(color_type, 2, "8-bit RGB PNG expected");
        let mut decoder = flate2::read::ZlibDecoder::new(idat.as_slice());
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut raw).expect("inflate PNG pixels");
        (width, height, raw)
    }

    #[test]
    fn png_charts_render_every_kind_and_decode_to_non_blank_pixels() {
        let dir = scratch("png");
        let cases = [
            (
                "bar.png",
                json!({
                    "path": "bar.png", "kind": "bar", "title": "Sales Q1",
                    "labels": ["Q1", "Q2", "Q3"],
                    "series": [
                        {"name": "2025", "values": [12, 18, 9]},
                        {"name": "2026", "values": [15, 22, 14]}
                    ]
                }),
            ),
            (
                "line.png",
                json!({
                    "path": "line.png", "kind": "line", "width": 480, "height": 300,
                    "labels": ["Jan", "Feb", "Mar"], "values": [3, null, 7]
                }),
            ),
            (
                "area.png",
                json!({
                    "path": "area.png", "kind": "area", "labels": ["A", "B", "C"],
                    "values": [2, 5, 4]
                }),
            ),
            (
                "pie.png",
                json!({
                    "path": "pie.png", "kind": "pie", "title": "Share",
                    "labels": ["直接访问", "Search", "Other"], "values": [50, 30, 20]
                }),
            ),
            (
                "flow.png",
                json!({
                    "path": "flow.png", "kind": "flow", "title": "Pipeline",
                    "steps": ["Plan", "Build", "Verify", "Ship"]
                }),
            ),
        ];
        for (name, args) in cases {
            let result = ChartTool.call(call(&dir, args));
            assert!(!result.is_error, "{name}: {}", result.output);
            assert_eq!(result.meta["format"], json!("png"), "{name}");
            assert!(result.meta["kind"].is_string(), "{name}");
            let bytes = fs::read(dir.join(name)).expect("png file");
            assert_eq!(result.meta["bytes"], json!(bytes.len()));
            let (width, height, raw) = decode_png(&bytes);
            if name == "line.png" {
                assert_eq!(width, 480);
                assert_eq!(height, 300);
            } else {
                assert_eq!(width, 720);
                assert_eq!(height, 420);
            }
            assert_eq!(raw.len(), (width as usize * 3 + 1) * height as usize);
            let mut colored = 0usize;
            for row in 0..height as usize {
                let start = row * (width as usize * 3 + 1) + 1;
                for pixel in raw[start..start + width as usize * 3].as_chunks::<3>().0 {
                    if *pixel != [255, 255, 255] {
                        colored += 1;
                    }
                }
            }
            assert!(colored > 500, "{name}: only {colored} colored pixels");
            assert!(bytes.len() > 1000, "{name}: PNG unexpectedly tiny");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_chart_respects_overwrite_and_keeps_svg_behavior() {
        let dir = scratch("png-overwrite");
        let first = ChartTool.call(call(
            &dir,
            json!({"path": "one.png", "kind": "bar", "labels": ["A"], "values": [1]}),
        ));
        assert!(!first.is_error, "{}", first.output);
        let original = fs::read(dir.join("one.png")).expect("first png");
        let again = ChartTool.call(call(
            &dir,
            json!({"path": "one.png", "kind": "bar", "labels": ["A", "B"], "values": [1, 2]}),
        ));
        assert!(again.is_error);
        assert_eq!(again.code, CODE_CHART_EXISTS);
        assert_eq!(fs::read(dir.join("one.png")).expect("unchanged"), original);
        let replaced = ChartTool.call(call(
            &dir,
            json!({
                "path": "one.png", "kind": "bar", "labels": ["A", "B"], "values": [1, 2],
                "overwrite": true
            }),
        ));
        assert!(!replaced.is_error, "{}", replaced.output);
        assert_ne!(fs::read(dir.join("one.png")).expect("new png"), original);

        let svg = ChartTool.call(call(
            &dir,
            json!({"path": "one.svg", "kind": "bar", "labels": ["A"], "values": [1]}),
        ));
        assert!(!svg.is_error, "{}", svg.output);
        assert_eq!(svg.meta["format"], json!("svg"));
        let body = fs::read_to_string(dir.join("one.svg")).expect("svg");
        assert!(body.starts_with("<svg "));
        let _ = fs::remove_dir_all(&dir);
    }
}
