//! The single `skill` tool: one registry entry for every installed skill.
//!
//! Loading happens at call time, not wiring time, so an edited `SKILL.md` is
//! picked up by the next call and a large skill set costs no file reads at
//! startup. The containment check on an auxiliary file is a security boundary:
//! a skill is third-party content, and a prompt-injected model must not turn a
//! relative path into a read outside the skill directory.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use h_agent_llm::ToolSpec;
use h_agent_skill::{Set as SkillSet, Skill};
use h_agent_tool::{
    decode_args, effective_limits, resolve, truncate, Call, Limits, Result as ToolResult, Tool,
    CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE, ERR_BAD_ARGS,
};
use serde::Deserialize;
use serde_json::json;

use super::{MAX_SKILLS_IN_DESCRIPTION, SKILL_TOOL_NAME};

#[derive(Deserialize)]
struct SkillToolArgs {
    #[serde(default)]
    name: String,
    #[serde(default)]
    file: String,
    #[serde(default)]
    list: bool,
}

/// The single tool for a scanned skill set.
pub(super) struct SkillTool {
    by_name: BTreeMap<String, Skill>,
    /// Sorted, so the description and every "available skills" list is stable.
    pub(super) names: Vec<String>,
    pub(super) description: String,
    limits: Limits,
}

/// The schema is built once from a JSON literal; building it directly (rather
/// than parsing a string) means there is no parse failure to handle. `ToolSpec`
/// owns a `Value`, so the clone is the only per-call cost left.
static SKILL_SCHEMA: OnceLock<serde_json::Value> = OnceLock::new();

fn skill_schema() -> &'static serde_json::Value {
    SKILL_SCHEMA.get_or_init(|| {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Name of the skill to load."},
                "file": {
                    "type": "string",
                    "description": "Optional relative path of an auxiliary file inside that skill's directory (for example \"references/guide.md\"). The loaded skill names its directory and lists its files. Omit to get the skill body."
                },
                "list": {"type": "boolean", "description": "List the installed skills and their descriptions without loading one. When true, name is optional."}
            },
            "anyOf": [
                {"required": ["name"]},
                {"properties": {"list": {"const": true}}, "required": ["list"]}
            ],
            "additionalProperties": false
        })
    })
}

impl Tool for SkillTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SKILL_TOOL_NAME.to_string(),
            description: self.description.clone(),
            schema: skill_schema().clone(),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: SkillToolArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(fail) => return fail,
        };
        if args.list {
            return self.list();
        }
        let name = args.name.trim();
        if name.is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "{SKILL_TOOL_NAME}: \"name\" is required; available skills: {}",
                    self.available()
                ),
            );
        }
        let Some(skill) = self.by_name.get(name) else {
            // not_found rather than bad_args: the name was well formed, the
            // skill simply is not installed, and the list is the recovery hint.
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!(
                    "{SKILL_TOOL_NAME}: no skill named {name:?}; available skills: {}",
                    self.available()
                ),
            );
        };

        let want = args.file.trim();
        if !want.is_empty() {
            return self.read_file(skill, want);
        }

        // Built-in skills carry their body inline (`path` is empty); scanned
        // skills are loaded at call time so an edited SKILL.md is picked up by
        // the next call instead of after a restart.
        let loaded = if skill.path.trim().is_empty() && !skill.body.trim().is_empty() {
            Ok(skill.clone())
        } else {
            skill.load()
        };
        let loaded = match loaded {
            Ok(loaded) => loaded,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{SKILL_TOOL_NAME}: load skill {name:?}: {err}"),
                )
            }
        };
        let mut out = loaded.body.trim().to_string();
        if out.is_empty() && loaded.files.is_empty() {
            out = format!("Skill {name:?} has an empty body.");
        }
        out = append_skill_footer(out, &loaded.dir, &loaded.files);
        let (text, cut) = truncate(&out, effective_limits(self.limits));
        let mut result = ToolResult::ok(text);
        result.truncated = cut;
        result.meta.insert("skill".into(), json!(name));
        result
            .meta
            .insert("files".into(), json!(loaded.files.len()));
        if !loaded.dir.trim().is_empty() {
            result.meta.insert("dir".into(), json!(loaded.dir));
        }
        result
    }
}

impl SkillTool {
    /// The explicit `{"list": true}` action. A bare `{}` stays an error: a
    /// caller that forgot the name should learn the required argument, while a
    /// caller that wants the roster has a documented, discoverable shape.
    fn list(&self) -> ToolResult {
        if self.names.is_empty() {
            return ToolResult::ok("No skills are installed in this session.".to_string());
        }
        let mut out = String::from("Installed skills:\n");
        for name in &self.names {
            let description = self
                .by_name
                .get(name)
                .map(|skill| {
                    skill
                        .description
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            if description.is_empty() {
                out.push_str(&format!("- {name}\n"));
            } else {
                out.push_str(&format!("- {name} — {description}\n"));
            }
        }
        let (text, cut) = truncate(&out, effective_limits(self.limits));
        let mut result = ToolResult::ok(text);
        result.truncated = cut;
        result.meta.insert("skills".into(), json!(self.names.len()));
        result
    }

    fn available(&self) -> String {
        if self.names.is_empty() {
            return "none".to_string();
        }
        self.names.join(", ")
    }

    /// Reads one auxiliary file from inside the skill directory.
    ///
    /// The containment check is a security boundary, not a convenience: a skill
    /// is third-party content, and a prompt-injected model must not be able to
    /// turn `{"name":"x","file":"../../config.json"}` into a read of the user's
    /// configuration. `resolve` cleans the path and rechecks it after resolving
    /// symlinks, so both `..` and a symlink out of the directory are refused.
    fn read_file(&self, skill: &Skill, want: &str) -> ToolResult {
        if skill.dir.trim().is_empty() {
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!(
                    "{SKILL_TOOL_NAME}: skill {:?} has no directory on disk",
                    skill.name
                ),
            );
        }
        let path = match resolve(&skill.dir, want) {
            Ok(path) => path,
            Err(err) => {
                if h_agent_tool::is_outside(&err) {
                    return ToolResult::error(
                        CODE_OUTSIDE_WORKSPACE,
                        format!(
                            "{SKILL_TOOL_NAME}: {want:?} is outside the skill directory of {:?}; only files inside it can be read",
                            skill.name
                        ),
                    );
                }
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!("{SKILL_TOOL_NAME}: {}", describe(&err)),
                );
            }
        };
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!("{SKILL_TOOL_NAME}: {want:?}: {err}"),
                )
            }
        };
        if meta.is_dir() {
            let under = files_under(&skill.files, want);
            let listed = if under.is_empty() {
                skill.files.clone()
            } else {
                under
            };
            return ToolResult::error(
                CODE_IO_ERROR,
                format!(
                    "{SKILL_TOOL_NAME}: {want:?} is a directory in skill {:?}, not a file; its files are: {}",
                    skill.name,
                    if listed.is_empty() {
                        "none".to_string()
                    } else {
                        listed.join(", ")
                    }
                ),
            );
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{SKILL_TOOL_NAME}: read {want:?}: {err}"),
                )
            }
        };
        let text = String::from_utf8_lossy(&bytes).to_string();
        let (output, cut) = truncate(&text, effective_limits(self.limits));
        let mut result = ToolResult::ok(output);
        result.truncated = cut;
        result.meta.insert("skill".into(), json!(skill.name));
        result.meta.insert("file".into(), json!(want));
        result.meta.insert("bytes".into(), json!(bytes.len()));
        result
    }
}

/// Appends where the skill lives on disk and the relative paths of the files
/// inside it. The directory is what lets a script shipped with a skill run by
/// absolute path (the session's working directory is the workspace, not the
/// skill); the file list is relative to that directory, `/`-joined on every OS.
fn append_skill_footer(body: String, dir: &str, files: &[String]) -> String {
    let dir = dir.trim();
    let mut lines: Vec<String> = Vec::new();
    if !dir.is_empty() {
        lines.push(format!("Skill directory: {dir}"));
    }
    if !files.is_empty() {
        lines.push(format!(
            "Files in this skill's directory: {}",
            files.join(", ")
        ));
    }
    if lines.is_empty() {
        return body;
    }
    let mut out = body;
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&lines.join("\n"));
    out
}

/// The listed files below `dir` when the caller named a subdirectory of the
/// skill (`references`, `references/`, `references\\methods`). Both separators
/// are accepted because the model may write either; the scan stores `/`.
fn files_under(files: &[String], dir: &str) -> Vec<String> {
    let normalized = dir.trim().trim_matches(|ch| ch == '/' || ch == '\\');
    if normalized.is_empty() || normalized == "." {
        return files.to_vec();
    }
    let prefix = format!("{}/", normalized.replace('\\', "/"));
    files
        .iter()
        .filter(|file| file.starts_with(&prefix))
        .cloned()
        .collect()
}

fn describe(err: &h_agent_tool::PathError) -> String {
    format!("{err}")
}

fn skill_description(names: &[String], by_name: &BTreeMap<String, Skill>) -> String {
    let mut out = String::from(
        "Load an installed skill: the full instructions for a task, kept in a skill directory. Call with {\"name\": ...}; the result names the skill's directory on disk and lists its files (relative paths), and pass \"file\" to read one of them. Call with {\"list\": true} to list the installed skills without loading one.",
    );
    if names.is_empty() {
        out.push_str(" No skills are installed in this session.");
        return out;
    }
    out.push_str(" Available skills:");
    for (index, name) in names.iter().enumerate() {
        if index == MAX_SKILLS_IN_DESCRIPTION {
            // Sorted order makes the truncation stable across runs.
            out.push_str(&format!(
                " …and {} more (call with a name to use one).",
                names.len() - index
            ));
            break;
        }
        let description = by_name
            .get(name)
            .map(|skill| skill.description.trim().to_string())
            .unwrap_or_default();
        if description.is_empty() {
            out.push_str(&format!(" {name}."));
        } else {
            out.push_str(&format!(" {name} ({description})."));
        }
    }
    out
}

/// Keep only the skills a workbench named, and return the names it asked for
/// that this machine does not have.
///
/// An empty `requested` list is "no opinion", not "none": a pack that does not
/// mention skills keeps the whole scanned set. The order of the returned missing
/// names follows the pack so diagnostics read like the file the operator wrote.
pub(super) fn restrict_skills(set: &mut SkillSet, requested: &[String]) -> Vec<String> {
    use std::collections::BTreeSet;

    let wanted: BTreeSet<&str> = requested
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let missing: Vec<String> = wanted
        .iter()
        .filter(|name| !set.skills.iter().any(|skill| skill.name == **name))
        .map(|name| (*name).to_string())
        .collect();
    set.skills
        .retain(|skill| wanted.contains(skill.name.as_str()));
    missing
}

#[cfg(test)]
pub(super) fn skill_tool(set: SkillSet, limits: Limits) -> SkillTool {
    skill_tool_with_builtins(set, limits, Vec::new())
}

/// The provider's own `computer-use` skill, offered whenever the desktop tool
/// is registered. A scanned skill with the same name wins so an operator can
/// override the wording without editing the binary.
pub(super) fn builtin_computer_use_skill() -> Skill {
    const BODY: &str = "\
# Computer use

Use the `computer` tool to observe and drive the Windows desktop. It only exists in
full-access mode, so every action affects the real desktop.

1. Call `action: \"monitors\"` to see every display with its index, primary flag and
   virtual-desktop rectangle, and `action: \"windows\"` to see visible top-level windows
   with their handles and rectangles.
2. Call `action: \"focus\"` with a handle before typing. If Windows refuses, say so; do not
   pretend the window is focused.
3. Call `action: \"screenshot\"` (with `monitor` for a secondary display) and then
   `read_image` on the returned path before acting.
4. Act in small steps: `move`, `click`, `drag`, `scroll`, `type`, `key`. Coordinates are
   physical virtual-desktop pixels; pass `monitor` with x/y to use coordinates relative to
   that display's top-left. Wait briefly and take another screenshot after each
   state-changing action instead of chaining blind inputs.
5. Prefer keyboard shortcuts and visible controls over coordinates when possible. Stop and
   report the error when a call returns `computer_failed` or `computer_unavailable`.

Never use the desktop to bypass a tool's approval or to touch credentials, payment pages,
or system security settings without the user's explicit instruction for that action.";
    Skill {
        name: "computer-use".into(),
        description: "Drive the Windows desktop with the computer tool: list/focus windows, screenshot, click, drag, scroll, type and key safely.".into(),
        dir: String::new(),
        path: String::new(),
        body: BODY.into(),
        files: Vec::new(),
    }
}

pub(super) fn skill_tool_with_builtins(
    set: SkillSet,
    limits: Limits,
    builtins: Vec<Skill>,
) -> SkillTool {
    let mut by_name = BTreeMap::new();
    let mut names = Vec::new();
    for skill in set.skills {
        if skill.name.trim().is_empty() {
            continue;
        }
        // `scan` already resolves duplicates (first root wins); this only stops
        // a hand-built set from silently shadowing one.
        if by_name.contains_key(&skill.name) {
            continue;
        }
        names.push(skill.name.clone());
        by_name.insert(skill.name.clone(), skill);
    }
    for skill in builtins {
        let name = skill.name.trim().to_string();
        if name.is_empty() || by_name.contains_key(&name) {
            continue;
        }
        names.push(name.clone());
        by_name.insert(name, skill);
    }
    names.sort();
    let description = skill_description(&names, &by_name);
    SkillTool {
        by_name,
        names,
        description,
        limits,
    }
}
