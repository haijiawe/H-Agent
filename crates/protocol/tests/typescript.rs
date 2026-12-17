//! One TypeScript view of the wire types, generated from the Rust ones.
//!
//! `crates/protocol/src/protocol/mod.rs` is the only definition of the shapes the
//! server sends; the browser UI needs the same shapes in TypeScript. Keeping the
//! two by hand means a field added on one side is discovered by a user, not by
//! the gate. Keeping them by *generating* one from the other means the gate
//! notices the moment they disagree.
//!
//! This is a source-level reader, not a Rust parser: it walks the struct block
//! in the order the file already writes it and refuses anything it cannot map.
//! A refusal is the point — a silently skipped field is a client bug with extra
//! steps. When this test fails because a new shape arrived, the fix is: teach
//! `map_type` the new spelling, then rewrite the golden with
//!
//! ```text
//! UPDATE_GOLDEN=1 cargo test -p h-agent-protocol --test typescript
//! ```
//!
//! Why a test and not a build script: the output is a checked-in file the web
//! build reads, and a file written during `cargo build` would be a build that
//! mutates the source tree. A test that compares can fail; that is what we want.

use std::path::{Path, PathBuf};

/// The generated file, relative to the repository root.
///
/// It sits beside the UI's own hand-maintained `core/protocol.ts` on purpose:
/// that file carries the constants, the doc comments the UI renders and its
/// translation calls, and `scripts/checks/check-protocol.cjs` already keeps it in step
/// with the Rust structs. This one is for everybody who speaks the wire but does
/// not build the UI — a client author gets declared types instead of reading
/// JSON off a socket and guessing.
const GOLDEN: &str = "web/src/api/protocol.d.ts";

fn source_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("protocol")
        .join("mod.rs")
}

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(GOLDEN)
}

/// One field of one struct, already reduced to what TypeScript needs.
#[derive(Debug, Clone)]
struct Field {
    name: String,
    ty: String,
    optional: bool,
    flatten: bool,
}

#[derive(Debug, Clone)]
struct Shape {
    name: String,
    flatten_of: Option<String>,
    fields: Vec<Field>,
}

/// The pending `#[serde(...)]` text that belongs to the line after it.
#[derive(Debug, Default, Clone)]
struct Attrs {
    text: String,
    depth: usize,
}

impl Attrs {
    fn clear(&mut self) {
        self.text.clear();
        self.depth = 0;
    }
    fn is_open(&self) -> bool {
        self.depth > 0
    }
}

fn main_generate(source: &str) -> Vec<Shape> {
    let mut shapes: Vec<Shape> = Vec::new();
    let mut attrs = Attrs::default();
    let mut struct_attrs = String::new();
    let mut current: Option<Shape> = None;
    let mut in_struct = false;

    for raw in source.lines() {
        let line = raw.trim();
        if in_struct {
            if attrs.is_open() || line.starts_with("#[") {
                attrs.text.push_str(line);
                attrs.text.push(' ');
                attrs.depth += line.matches('(').count();
                attrs.depth -= line.matches(')').count();
                continue;
            }
            if let Some(rest) = line.strip_prefix("pub ") {
                let Some((name, ty)) = rest.split_once(':') else {
                    panic!("typescript: cannot read field line {line:?}");
                };
                let name = name.trim().to_string();
                let ty = ty.trim().trim_end_matches(',').trim().to_string();
                let text = std::mem::take(&mut attrs.text);
                attrs.clear();
                let flatten = text.contains("flatten");
                let wire_name = rename_of(&text).unwrap_or_else(|| {
                    if struct_attrs.contains("camelCase") {
                        camel(&name)
                    } else {
                        name.clone()
                    }
                });
                let optional = ty.starts_with("Option<") || omitted(&text);
                let mut shape = current
                    .take()
                    .expect("typescript: a field outside a struct");
                shape.fields.push(Field {
                    name: wire_name,
                    ty: map_type(&ty),
                    optional,
                    flatten,
                });
                current = Some(shape);
                continue;
            }
            if line.starts_with("///") || line.is_empty() {
                continue;
            }
            if line.starts_with('}') {
                let mut shape = current
                    .take()
                    .expect("typescript: a closing brace with no struct");
                let flatten: Vec<&Field> = shape.fields.iter().filter(|f| f.flatten).collect();
                if flatten.len() > 1 {
                    panic!(
                        "typescript: {} flattens more than one member; one is what the reader \
                         supports and two would need an intersection list",
                        shape.name
                    );
                }
                if let Some(field) = flatten.first() {
                    shape.flatten_of = Some(field.ty.clone());
                }
                shapes.push(shape);
                in_struct = false;
                struct_attrs.clear();
                continue;
            }
            panic!("typescript: unexpected line inside a struct: {line:?}");
        }

        if line.starts_with("#[") {
            attrs.text.push_str(line);
            attrs.text.push(' ');
            attrs.depth += line.matches('(').count();
            attrs.depth -= line.matches(')').count();
            if !attrs.is_open() {
                // A non-serde attribute (`#[derive(..)]`) is simply dropped.
                struct_attrs.push_str(&attrs.text);
                attrs.clear();
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("pub struct ") {
            let name = rest
                .split(['{', '<'])
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
            if name.is_empty() {
                panic!("typescript: cannot read struct header {line:?}");
            }
            current = Some(Shape {
                name,
                flatten_of: None,
                fields: Vec::new(),
            });
            in_struct = true;
            attrs.clear();
            continue;
        }
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        // Anything else at top level (`pub const`, `pub mod`, `use`) carries no
        // shape and is skipped on purpose.
        attrs.clear();
    }
    shapes
}

/// `rename = "x"` from a serde attribute blob, if present.
fn rename_of(attrs: &str) -> Option<String> {
    let at = attrs.find("rename = ")?;
    let rest = &attrs[at + "rename = ".len()..];
    let rest = rest.trim_start().strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// True when the field may be absent on the wire.
fn omitted(attrs: &str) -> bool {
    attrs.contains("Option::is_none")
        || attrs.contains("is_empty")
        || attrs.contains("Not::not")
        || attrs.contains("skip_serializing")
}

/// snake_case to camelCase, the only renaming this protocol uses.
fn camel(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for ch in name.chars() {
        if ch == '_' {
            upper = true;
            continue;
        }
        if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Rust wire type to TypeScript type. Unknown spellings are a hard failure.
fn map_type(ty: &str) -> String {
    let ty = ty.trim();
    if let Some(inner) = unwrap_generic(ty, "Option") {
        // The protocol omits an absent member instead of sending null, so the
        // TypeScript side reads `?` and not `| null`.
        return map_type(inner);
    }
    if let Some(inner) = unwrap_generic(ty, "Vec") {
        let inner = map_type(inner);
        return if inner.contains(' ') {
            format!("({inner})[]")
        } else {
            format!("{inner}[]")
        };
    }
    if let Some(inner) = unwrap_generic(ty, "BTreeMap").or_else(|| unwrap_generic(ty, "HashMap")) {
        let (_, value) = inner
            .split_once(',')
            .unwrap_or_else(|| panic!("typescript: a map without a value type: {ty:?}"));
        return format!("Record<string, {}>", map_type(value));
    }
    match ty {
        "String" | "&str" => "string".to_string(),
        "bool" => "boolean".to_string(),
        "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64" => {
            "number".to_string()
        }
        "Value" | "serde_json::Value" => "unknown".to_string(),
        "()" => "null".to_string(),
        other => {
            let ok = other
                .chars()
                .next()
                .map(|c| c.is_ascii_uppercase())
                .unwrap_or(false)
                && other.chars().all(|c| c.is_ascii_alphanumeric());
            if ok {
                other.to_string()
            } else {
                panic!("typescript: no TypeScript spelling for Rust type {other:?}")
            }
        }
    }
}

fn unwrap_generic<'a>(ty: &'a str, name: &str) -> Option<&'a str> {
    let rest = ty.strip_prefix(name)?.trim_start();
    let rest = rest.strip_prefix('<')?;
    let rest = rest.strip_suffix('>')?;
    Some(rest.trim())
}

fn render(shapes: &[Shape]) -> String {
    let mut out = String::new();
    out.push_str("// Generated from crates/protocol/src/protocol/mod.rs — do not edit by hand.\n");
    out.push_str("// Regenerate:\n");
    out.push_str("//   UPDATE_GOLDEN=1 cargo test -p h-agent-protocol --test typescript\n");
    out.push_str("//\n");
    out.push_str(
        "// The Rust file is the definition; this is its TypeScript view. `?` means the\n",
    );
    out.push_str(
        "// field is omitted rather than sent as null, per the protocol header comment.\n\n",
    );
    for shape in shapes {
        if let Some(parent) = &shape.flatten_of {
            out.push_str(&format!(
                "export interface {} extends {} {{\n",
                shape.name, parent
            ));
        } else {
            out.push_str(&format!("export interface {} {{\n", shape.name));
        }
        for field in shape.fields.iter().filter(|f| !f.flatten) {
            let mark = if field.optional { "?" } else { "" };
            out.push_str(&format!("  {}{}: {};\n", field.name, mark, field.ty));
        }
        out.push_str("}\n\n");
    }
    out
}

fn generate() -> String {
    let source =
        std::fs::read_to_string(source_path()).expect("read crates/protocol/src/protocol/mod.rs");
    let shapes = main_generate(&source);
    render(&shapes)
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[test]
fn every_struct_in_the_protocol_has_a_typescript_shape() {
    let source = std::fs::read_to_string(source_path()).expect("read protocol/mod.rs");
    let declared = source
        .lines()
        .filter_map(|line| line.trim().strip_prefix("pub struct "))
        .filter_map(|rest| rest.split(['{', '<']).next())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .count();
    let shapes = main_generate(&source);
    assert_eq!(
        shapes.len(),
        declared,
        "the reader missed {} struct(s); it reads one struct block at a time and must not skip any",
        declared.saturating_sub(shapes.len())
    );
    assert!(shapes.len() >= 60, "only {} shapes read", shapes.len());
}

#[test]
fn a_shape_it_cannot_map_is_refused_rather_than_dropped() {
    let source = "pub struct Odd {\n    pub thing: SomeUnknownType<u8>,\n}\n";
    let mut caught = false;
    let result = std::panic::catch_unwind(|| main_generate(source));
    if result.is_err() {
        caught = true;
    }
    assert!(caught, "an unmappable field must stop the generator");
}

#[test]
fn the_checked_in_view_matches_the_rust_shapes() {
    let generated = generate();
    let path = golden_path();
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        std::fs::write(&path, &generated).expect("write the generated view");
        return;
    }
    let actual = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "{} is missing ({err}); regenerate with UPDATE_GOLDEN=1",
            path.display()
        )
    });
    assert_eq!(
        normalize(&actual),
        normalize(&generated),
        "{} is stale; regenerate with UPDATE_GOLDEN=1 cargo test -p h-agent-protocol --test typescript",
        GOLDEN
    );
}
