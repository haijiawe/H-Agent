//! The `knowledge_search` tool: what the model can ask the project knowledge
//! index.
//!
//! The search itself lives beside the other knowledge readers
//! (`h_agent_server::knowledge_index`) so the ranking and the citation anchor
//! have one definition. This file is only the model-facing adapter: it owns
//! skill discovery (through the same `h_agent_skill::scan` and
//! `Config::skill_roots_for` the `skill` tool uses) and argument validation,
//! and it never writes anything.

use std::fs;
use std::path::{Path, PathBuf};

use h_agent_config::Config;
use h_agent_llm::ToolSpec;
use h_agent_server::knowledge_index::{self, KnowledgeSource, Request, SkillDoc};
use h_agent_tool::{Call, Meta, Result, Tool};
use serde_json::{json, Value};

pub const NAME: &str = "knowledge_search";
/// A `SKILL.md` larger than this is skipped with a note; skills are
/// instructions, not data stores.
const MAX_SKILL_BYTES: u64 = 512 * 1024;
/// Longest error fragment kept in a note.
const SHORT_CHARS: usize = 240;

/// The tool's argument schema, built directly as JSON so there is no text to
/// parse (and therefore no parse failure to handle).
fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {"type": "string", "description": "Keywords to look up: Latin words and Chinese phrases (two or more characters)."},
            "sources": {
                "type": "array",
                "items": {"type": "string", "enum": ["docs", "skills", "sessions"]},
                "description": "Which collections to search: workspace docs (md/mdx/markdown/txt/rst), skill SKILL.md files, and past session transcripts. Default: all three."
            },
            "limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum hits to return (default 8)."}
        },
        "required": ["query"]
    })
}

pub struct KnowledgeTool {
    data_dir: PathBuf,
    /// The session workspace. Docs and skills are scoped to it; the model
    /// cannot point the tool at another directory.
    workspace: String,
    cfg: Config,
}

impl KnowledgeTool {
    pub fn new(data_dir: PathBuf, workspace: String, cfg: Config) -> Self {
        Self {
            data_dir,
            workspace,
            cfg,
        }
    }

    /// Discover skills for `workspace` and read each `SKILL.md` once.
    ///
    /// A skill root that cannot be scanned is a note, not a tool error: docs
    /// and sessions still answer. Oversized or unreadable `SKILL.md` files are
    /// skipped and counted for the same reason.
    fn skill_docs(&self, workspace: &Path) -> (Vec<SkillDoc>, Vec<String>) {
        let roots: Vec<PathBuf> = self
            .cfg
            .skill_roots_for(workspace)
            .into_iter()
            .map(PathBuf::from)
            .collect();
        if roots.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let set = match h_agent_skill::scan(&roots) {
            Ok(set) => set,
            Err(error) => {
                return (
                    Vec::new(),
                    vec![format!(
                        "skills: could not scan skill roots: {}",
                        short(&error.to_string())
                    )],
                )
            }
        };
        let mut docs = Vec::new();
        let mut skipped = 0u64;
        for skill in set.skills {
            let path = Path::new(&skill.path);
            let size = fs::metadata(path)
                .map(|meta| meta.len())
                .unwrap_or(u64::MAX);
            if size > MAX_SKILL_BYTES {
                skipped += 1;
                continue;
            }
            match fs::read_to_string(path) {
                Ok(text) => docs.push(SkillDoc {
                    name: skill.name,
                    path: skill.path,
                    text,
                }),
                Err(_) => skipped += 1,
            }
        }
        let mut notes = Vec::new();
        if skipped > 0 {
            notes.push(format!(
                "skills: skipped {skipped} SKILL.md file(s) over {MAX_SKILL_BYTES} bytes or unreadable"
            ));
        }
        (docs, notes)
    }
}

impl Tool for KnowledgeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME.to_string(),
            description: "Search this project's own knowledge instead of guessing or reading whole \
                          trees: workspace documentation (Markdown/plain text/rst), skill instructions \
                          (SKILL.md), and past session transcripts. Returns ranked passages with their \
                          source (`docs`, `skills` or `sessions`), `reference` (workspace-relative path, \
                          SKILL.md path, or session id), `title`, 1-based `line`, `snippet`, `score` and \
                          `matchedTerms`. When you use a hit, cite it by source, reference and line, \
                          for example [docs:docs/guide.md:12] or [sessions:<session-id>:7]. Read-only; \
                          do not put secrets or tokens into `query`."
                .to_string(),
            schema: schema(),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args = &call.args;
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if query.is_empty() {
            return Result::error("bad_args", "query must be a non-empty string".to_string());
        }
        let mut sources: Vec<KnowledgeSource> = Vec::new();
        match args.get("sources") {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                for item in items {
                    let Some(name) = item.as_str() else {
                        return Result::error(
                            "bad_args",
                            "sources must be an array of \"docs\", \"skills\" or \"sessions\""
                                .to_string(),
                        );
                    };
                    match KnowledgeSource::parse(name) {
                        Some(source) => {
                            if !sources.contains(&source) {
                                sources.push(source);
                            }
                        }
                        None => {
                            return Result::error(
                                "bad_args",
                                format!(
                                "unknown source {name:?}; use \"docs\", \"skills\" or \"sessions\""
                            ),
                            )
                        }
                    }
                }
                if sources.is_empty() {
                    return Result::error(
                        "bad_args",
                        "sources must name at least one of \"docs\", \"skills\" or \"sessions\""
                            .to_string(),
                    );
                }
            }
            Some(_) => {
                return Result::error(
                    "bad_args",
                    "sources must be an array of \"docs\", \"skills\" or \"sessions\"".to_string(),
                )
            }
        }
        let limit = match args.get("limit") {
            None | Some(Value::Null) => knowledge_index::DEFAULT_LIMIT,
            Some(value) => match value.as_u64() {
                Some(number) if (1..=knowledge_index::MAX_LIMIT as u64).contains(&number) => {
                    number as usize
                }
                _ => {
                    return Result::error(
                        "bad_args",
                        format!(
                            "limit must be an integer between 1 and {}",
                            knowledge_index::MAX_LIMIT
                        ),
                    )
                }
            },
        };
        let workspace = if self.workspace.trim().is_empty() {
            call.workspace.trim().to_string()
        } else {
            self.workspace.trim().to_string()
        };
        let workspace_path = PathBuf::from(&workspace);
        let want_skills = sources.is_empty() || sources.contains(&KnowledgeSource::Skills);
        let (skills, skill_notes) = if want_skills {
            self.skill_docs(&workspace_path)
        } else {
            (Vec::new(), Vec::new())
        };
        let mut report = knowledge_index::search(
            &Request {
                workspace: &workspace_path,
                data_dir: &self.data_dir,
                skills: &skills,
                sources: &sources,
                limit,
            },
            query,
        );
        report.notes.extend(skill_notes);
        match serde_json::to_string(&report) {
            Ok(text) => {
                let mut meta = Meta::new();
                meta.insert("hitCount".into(), json!(report.hits.len()));
                meta.insert("sources".into(), json!(report.sources));
                let mut result = Result::ok(text);
                result.meta = meta;
                result
            }
            Err(error) => Result::error("knowledge_encode", format!("knowledge report: {error}")),
        }
    }
}

fn short(text: &str) -> String {
    if text.chars().count() <= SHORT_CHARS {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(SHORT_CHARS).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-knowledge-tool-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn config(data_dir: &Path, skill_root: &Path) -> Config {
        Config {
            data_dir: data_dir.to_string_lossy().into_owned(),
            skills: h_agent_config::SkillsConfig {
                roots: vec![skill_root.to_string_lossy().into_owned()],
                ..h_agent_config::SkillsConfig::default()
            },
            ..Config::default()
        }
    }

    fn write_session(data_dir: &Path, id: &str) {
        let sessions = data_dir.join("sessions");
        fs::create_dir_all(&sessions).expect("sessions dir");
        let records = [
            json!({"v": 1, "seq": 1, "id": "00000000000000000000000000000001", "ts": 1_794_787_200_000i64, "session": id, "turn": 1, "type": "user/message", "payload": {"text": "the release freeze ends Monday"}}),
            json!({"v": 1, "seq": 2, "id": "00000000000000000000000000000002", "ts": 1_794_787_200_001i64, "session": id, "turn": 1, "type": "assistant/message", "payload": {"text": "noted: no deploys during the freeze"}}),
        ];
        let mut text = String::new();
        for record in records {
            text.push_str(&serde_json::to_string(&record).expect("encode"));
            text.push('\n');
        }
        fs::write(sessions.join(format!("{id}.jsonl")), text).expect("write log");
    }

    #[test]
    fn searches_docs_skills_and_sessions_and_returns_citations() {
        let dir = scratch("all");
        let workspace = dir.join("project");
        let data_dir = dir.join("data");
        let skill_root = dir.join("skills");
        fs::create_dir_all(workspace.join("docs")).expect("workspace");
        fs::write(
            workspace.join("docs/release.md"),
            "# Release\n\nDeploys freeze during the holiday.\n",
        )
        .expect("doc");
        fs::create_dir_all(skill_root.join("release-helper")).expect("skill dir");
        fs::write(
            skill_root.join("release-helper/SKILL.md"),
            "---\nname: release-helper\ndescription: Release checklist\n---\n# Steps\n\nCheck the release freeze first.\n",
        )
        .expect("skill");
        write_session(&data_dir, "session-a");
        let tool = KnowledgeTool::new(
            data_dir.clone(),
            workspace.to_string_lossy().into_owned(),
            config(&data_dir, &skill_root),
        );
        let result = tool.call(Call::new(
            "c1",
            NAME,
            json!({"query": "release freeze"}),
            workspace.to_string_lossy().into_owned(),
        ));
        assert!(!result.is_error, "{}", result.output);
        let report: Value = serde_json::from_str(&result.output).expect("report");
        let hits = report["hits"].as_array().expect("hits");
        assert!(hits
            .iter()
            .any(|hit| hit["source"] == "docs" && hit["reference"] == "docs/release.md"));
        assert!(hits.iter().any(|hit| hit["source"] == "skills"
            && hit["title"]
                .as_str()
                .unwrap_or("")
                .contains("release-helper")));
        assert!(hits
            .iter()
            .any(|hit| hit["source"] == "sessions" && hit["reference"] == "session-a"));
        assert_eq!(report["scanned"]["sessions"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_arguments_are_tool_errors_not_empty_answers() {
        let dir = scratch("args");
        let tool = KnowledgeTool::new(dir.clone(), String::new(), config(&dir, &dir));
        let blank = tool.call(Call::new(
            "c1",
            NAME,
            json!({"query": "   "}),
            String::new(),
        ));
        assert!(blank.is_error);
        assert!(blank.output.contains("query"));
        let unknown = tool.call(Call::new(
            "c2",
            NAME,
            json!({"query": "build", "sources": ["docs", "wiki"]}),
            String::new(),
        ));
        assert!(unknown.is_error);
        assert!(unknown.output.contains("wiki"));
        let too_many = tool.call(Call::new(
            "c3",
            NAME,
            json!({"query": "build", "limit": 50}),
            String::new(),
        ));
        assert!(too_many.is_error);
        let empty_sources = tool.call(Call::new(
            "c4",
            NAME,
            json!({"query": "build", "sources": []}),
            String::new(),
        ));
        assert!(empty_sources.is_error);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sources_argument_narrows_a_search() {
        let dir = scratch("narrow");
        let workspace = dir.join("project");
        let data_dir = dir.join("data");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("notes.txt"), "the build flag is --release\n").expect("notes");
        write_session(&data_dir, "session-b");
        let tool = KnowledgeTool::new(
            data_dir.clone(),
            workspace.to_string_lossy().into_owned(),
            config(&data_dir, &dir.join("no-skills")),
        );
        let result = tool.call(Call::new(
            "c1",
            NAME,
            json!({"query": "build", "sources": ["docs"]}),
            workspace.to_string_lossy().into_owned(),
        ));
        assert!(!result.is_error, "{}", result.output);
        let report: Value = serde_json::from_str(&result.output).expect("report");
        assert_eq!(report["sources"], json!(["docs"]));
        assert!(report["hits"]
            .as_array()
            .expect("hits")
            .iter()
            .all(|hit| hit["source"] == "docs"));
        assert_eq!(report["scanned"]["sessions"], 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
