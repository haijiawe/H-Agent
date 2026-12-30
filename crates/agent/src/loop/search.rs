//! A stable tool shell with on-demand long-tail loading.
//!
//! The model always sees a small set of core tools plus `tool_search`. A search
//! adds matching tools to the next step's tool list; the adapter delegates those
//! calls to the wrapped runner. The tool array therefore stays stable until the
//! model actually asks for something, instead of paying for every schema on
//! every request.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use h_agent_llm::{ToolCall, ToolSpec};
use serde_json::{json, Value};

use crate::tool::{ToolInterceptor, ToolResult, ToolRunner};

/// The one meta tool this adapter adds.
pub const SEARCH_TOOL: &str = "tool_search";

/// At most this many tools are loaded by one search.
const MAX_RESULTS: usize = 5;

/// Chinese capability words for the built-in tools. They are search aliases,
/// not wire names: the model still calls `repo_map`, but a query like
/// `仓库结构` can find it without relying on the model to translate first.
///
/// A table rather than a `match`, so the names can be read — and checked — as
/// data: `crates/runtime/src/wiring/tests.rs` holds every one of them to the
/// policy table, which is how a label stops outliving the tool it names.
pub const LABELS: &[(&str, &[&str])] = &[
    ("repo_map", &["仓库结构", "代码地图", "项目结构", "符号表"]),
    ("data_inspect", &["表格", "数据", "CSV", "Excel"]),
    (
        "data_query",
        &["查询", "过滤", "分组", "聚合", "统计", "汇总", "求和"],
    ),
    (
        "chart",
        &[
            "图表",
            "柱状图",
            "折线图",
            "饼图",
            "流程图",
            "示意图",
            "可视化",
            "SVG",
        ],
    ),
    ("fs_apply_patch", &["补丁", "批量改", "patch"]),
    ("read_image", &["看图", "图片", "截图", "图像"]),
    ("read_pdf", &["PDF", "PDF文档", "文档"]),
    (
        "office_read",
        &[
            "Office", "文档", "Word", "Excel", "PPT", "DOCX", "XLSX", "PPTX",
        ],
    ),
    (
        "office_write",
        &[
            "创建文档",
            "写文档",
            "Word",
            "Excel",
            "PPT",
            "DOCX",
            "XLSX",
            "PPTX",
        ],
    ),
    (
        "office_edit",
        &["修改文档", "编辑文档", "替换文本", "Office"],
    ),
    (
        "office_merge",
        &["合并文档", "合并", "DOCX", "XLSX", "PPTX", "Office"],
    ),
    ("office_split", &["拆分文档", "拆分", "DOCX", "Office"]),
    ("read_media", &["音视频", "媒体", "视频", "音频"]),
    (
        "video_understand",
        &["视频理解", "看懂视频", "视频内容", "抽帧", "视频"],
    ),
    ("web_fetch", &["抓网页", "网页内容", "读取网页", "链接"]),
    ("web_search", &["联网搜索", "网络搜索", "搜索", "查资料"]),
    (
        "research",
        &["调研", "研究", "研究报告", "查资料", "对比来源"],
    ),
    ("browser_check", &["浏览器", "打开网页", "网页检查", "截图"]),
    ("browser_session", &["浏览器会话", "浏览器", "网页"]),
    ("worktree", &["工作树", "隔离分支", "临时工作区"]),
    ("lsp", &["语言服务", "跳转定义", "查找引用", "代码补全"]),
    ("checkpoint", &["检查点", "快照", "回滚"]),
    ("computer", &["桌面", "截图", "鼠标", "键盘"]),
    ("job", &["后台任务", "作业"]),
    ("pty", &["终端", "伪终端"]),
    ("ask_user_question", &["问用户", "确认", "澄清"]),
    ("final_answer", &["最终回答", "提交答案"]),
    ("progress", &["进度", "进展"]),
    ("verify", &["验证", "测试", "门禁"]),
    ("present", &["交付", "展示", "文件"]),
    ("environment", &["环境", "初始化"]),
    ("todo_write", &["待办", "任务清单"]),
    ("shell", &["命令", "终端"]),
    ("fs_read", &["读文件"]),
    ("fs_write", &["写文件"]),
    ("fs_edit", &["改文件"]),
    ("fs_glob", &["找文件"]),
    ("fs_grep", &["搜内容"]),
    ("run_script", &["脚本", "批处理", "批量调用", "PTC", "程序"]),
];

fn aliases_for(name: &str) -> &'static [&'static str] {
    LABELS
        .iter()
        .find(|(tool, _)| *tool == name)
        .map(|(_, words)| *words)
        .unwrap_or(&[])
}

/// A runner that advertises `core` plus [`SEARCH_TOOL`] up front, and grows the
/// advertised set when a search finds a long-tail tool.
pub struct SearchingRunner {
    inner: Arc<dyn ToolRunner>,
    core: Vec<String>,
    catalog: Vec<ToolSpec>,
    loaded: Arc<Mutex<Vec<String>>>,
}

impl SearchingRunner {
    /// Wrap `inner`. `core` names the tools that stay advertised every step.
    ///
    /// Names that the wrapped runner does not provide are kept in the list but
    /// omitted from `specs`; a pack can then move between builds without
    /// panicking on a tool that this build lacks.
    pub fn new(inner: Arc<dyn ToolRunner>, core: Vec<String>) -> Self {
        let mut seen = HashSet::new();
        let core: Vec<String> = core
            .into_iter()
            .filter(|name| !name.is_empty() && name != SEARCH_TOOL)
            .filter(|name| seen.insert(name.clone()))
            .collect();
        let catalog = inner
            .specs()
            .into_iter()
            .filter(|spec| spec.name != SEARCH_TOOL && spec.name != "batch")
            .collect();
        Self {
            inner,
            core,
            catalog,
            loaded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn loaded(&self) -> Vec<String> {
        self.loaded
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn mark_loaded(&self, names: &[String]) {
        let mut loaded = self
            .loaded
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for name in names {
            if !loaded.iter().any(|have| have == name) {
                loaded.push(name.clone());
            }
        }
    }

    fn is_advertised(&self, name: &str) -> bool {
        name == SEARCH_TOOL
            || self.core.iter().any(|core| core == name)
            || self.loaded().iter().any(|loaded| loaded == name)
    }

    fn list(&self) -> h_agent_core::Result<ToolResult> {
        let mut rows: Vec<Value> = self
            .catalog
            .iter()
            .filter(|spec| !self.core.iter().any(|core| core == &spec.name))
            .map(|spec| {
                json!({
                    "name": spec.name,
                    "description": clip(&spec.description, 80),
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            a.get("name")
                .and_then(Value::as_str)
                .cmp(&b.get("name").and_then(Value::as_str))
        });
        let output = json!({
            "tools": rows,
            "note": "names only; nothing is loaded. Call tool_search with a query or an exact name to load one.",
        });
        Ok(ToolResult {
            output: serde_json::to_string_pretty(&output).unwrap_or_default(),
            ..ToolResult::default()
        })
    }

    fn search(&self, call: &ToolCall) -> h_agent_core::Result<ToolResult> {
        if call
            .args
            .get("list")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return self.list();
        }
        let query = call
            .args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if query.is_empty() {
            return Ok(tool_error(
                "bad_args",
                "tool_search needs a non-empty `query` string",
            ));
        }
        let limit = call
            .args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(MAX_RESULTS as u64)
            .clamp(1, MAX_RESULTS as u64) as usize;
        let terms: Vec<&str> = query.split_whitespace().collect();

        let mut matches: Vec<(usize, &ToolSpec)> = self
            .catalog
            .iter()
            .filter(|spec| !self.core.iter().any(|core| core == &spec.name))
            .filter_map(|spec| {
                let name = spec.name.to_lowercase();
                let description = spec.description.to_lowercase();
                let score: usize = terms
                    .iter()
                    .map(|term| {
                        let mut score = 0;
                        if name == *term {
                            score += 8;
                        } else if name.contains(term) {
                            score += 4;
                        }
                        let alias_score = aliases_for(&spec.name)
                            .iter()
                            .map(|alias| {
                                let alias = alias.to_lowercase();
                                if alias == *term {
                                    6
                                } else if alias.contains(*term) || term.contains(alias.as_str()) {
                                    4
                                } else {
                                    0
                                }
                            })
                            .max()
                            .unwrap_or(0);
                        score += alias_score;
                        if description.contains(term) {
                            score += 2;
                        }
                        score
                    })
                    .sum();
                (score > 0).then_some((score, spec))
            })
            .collect();
        matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        // A name hit is a stronger signal than a description hit. When there is
        // one, keep only the name-level matches; a query like "repo map" should
        // not also load every tool whose prose happens to contain "repository".
        if matches.first().is_some_and(|(score, _)| *score >= 4) {
            matches.retain(|(score, _)| *score >= 4);
        }
        let picked: Vec<&ToolSpec> = matches
            .into_iter()
            .take(limit)
            .map(|(_, spec)| spec)
            .collect();

        if picked.is_empty() {
            let output = json!({
                "loaded": [],
                "note": format!("no tool matched {query:?}; try a shorter name or a capability word"),
            });
            return Ok(ToolResult {
                output: serde_json::to_string_pretty(&output).unwrap_or_default(),
                ..ToolResult::default()
            });
        }

        let names: Vec<String> = picked.iter().map(|spec| spec.name.clone()).collect();
        self.mark_loaded(&names);
        let rows: Vec<Value> = picked
            .iter()
            .map(|spec| {
                json!({
                    "name": spec.name,
                    "description": clip(&spec.description, 240),
                })
            })
            .collect();
        let output = json!({
            "loaded": rows,
            "note": "these tools are in your tool list on the next step; call them directly",
        });
        Ok(ToolResult {
            output: serde_json::to_string_pretty(&output).unwrap_or_default(),
            ..ToolResult::default()
        })
    }
}

impl SearchingRunner {
    /// Handle the search tool and the not-advertised refusal that both entry
    /// points share; `None` means the wrapped tool owns the call.
    fn intercept(&self, call: &ToolCall) -> Option<h_agent_core::Result<ToolResult>> {
        if call.name == SEARCH_TOOL {
            return Some(self.search(call));
        }
        if !self.is_advertised(&call.name) {
            return Some(Ok(tool_error(
                "tool_not_advertised",
                format!(
                    "tool {:?} is not loaded; call tool_search first, then call a tool it returns",
                    call.name
                ),
            )));
        }
        None
    }
}

impl ToolRunner for SearchingRunner {
    fn supports_tool_interceptor(&self) -> bool {
        self.inner.supports_tool_interceptor()
    }

    fn with_tool_interceptor(
        &self,
        interceptor: Arc<dyn ToolInterceptor>,
    ) -> Option<Arc<dyn ToolRunner>> {
        let inner = self.inner.with_tool_interceptor(interceptor)?;
        Some(Arc::new(SearchingRunner {
            inner,
            core: self.core.clone(),
            catalog: self.catalog.clone(),
            loaded: Arc::clone(&self.loaded),
        }))
    }

    fn specs(&self) -> Vec<ToolSpec> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for name in &self.core {
            if let Some(spec) = self.catalog.iter().find(|spec| &spec.name == name) {
                if seen.insert(spec.name.clone()) {
                    out.push(spec.clone());
                }
            }
        }
        if seen.insert(SEARCH_TOOL.to_string()) {
            out.push(search_spec());
        }
        for name in self.loaded() {
            if seen.contains(&name) {
                continue;
            }
            if let Some(spec) = self.catalog.iter().find(|spec| spec.name == name) {
                if seen.insert(spec.name.clone()) {
                    out.push(spec.clone());
                }
            }
        }
        out
    }

    fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
        if let Some(result) = self.intercept(&call) {
            return result;
        }
        self.inner.run(call)
    }

    fn run_in(&self, call: ToolCall, workspace: &str) -> h_agent_core::Result<ToolResult> {
        if let Some(result) = self.intercept(&call) {
            return result;
        }
        self.inner.run_in(call, workspace)
    }

    fn auto_verify(&self) -> Option<String> {
        self.inner.auto_verify()
    }

    fn parallel_safe(&self, name: &str) -> bool {
        name != SEARCH_TOOL && self.is_advertised(name) && self.inner.parallel_safe(name)
    }
}

fn search_spec() -> ToolSpec {
    ToolSpec {
        name: SEARCH_TOOL.to_string(),
        description:
            "Search the long-tail tool catalog by keyword, or list it. Matching tools are added \
                      to your tool list on the next step; call them directly then. Core tools are \
                      already available and do not need a search. Built-in tools also accept \
                      Chinese capability words such as 仓库结构, 看图 or 联网搜索."
                .to_string(),
        schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Capability words, English or Chinese, e.g. \"repo map\", \"仓库结构\", \"browser\", \"pdf\". Required unless `list` is true."
                },
                "list": {
                    "type": "boolean",
                    "description": "Return every long-tail tool name with a one-line description, without loading anything. Does not need `query`."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_RESULTS,
                    "description": "How many matches to load (default 5)"
                }
            },
            "anyOf": [
                { "required": ["query"] },
                { "properties": { "list": { "const": true } }, "required": ["list"] }
            ],
            "additionalProperties": false
        }),
    }
}

fn tool_error(code: &str, message: impl Into<String>) -> ToolResult {
    ToolResult {
        output: message.into(),
        is_error: true,
        code: code.to_string(),
        ..ToolResult::default()
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        specs: Vec<ToolSpec>,
        calls: Mutex<Vec<String>>,
    }

    impl ToolRunner for Fake {
        fn specs(&self) -> Vec<ToolSpec> {
            self.specs.clone()
        }

        fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
            self.calls
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(call.name.clone());
            Ok(ToolResult {
                output: format!("ran {}", call.name),
                ..ToolResult::default()
            })
        }
    }

    fn spec(name: &str, description: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: description.to_string(),
            schema: json!({"type": "object"}),
        }
    }

    fn fake() -> Arc<Fake> {
        Arc::new(Fake {
            specs: vec![
                spec("fs_read", "read a file"),
                spec("shell", "run a command"),
                spec("browser_session", "open and drive a browser page"),
                spec("read_pdf", "read a PDF"),
                spec("repo_map", "map repository definitions"),
                spec("batch", "executor batch wrapper"),
            ],
            calls: Mutex::new(Vec::new()),
        })
    }

    #[test]
    fn a_search_loads_the_match_and_leaves_batch_out() {
        let fake = fake();
        let runner = SearchingRunner::new(fake.clone(), vec!["fs_read".into(), "shell".into()]);
        let names: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
        assert_eq!(names, ["fs_read", "shell", SEARCH_TOOL]);

        let result = runner
            .run(ToolCall {
                id: "s1".into(),
                name: SEARCH_TOOL.into(),
                args: json!({"query": "browser"}),
            })
            .expect("search");
        assert!(!result.is_error, "{}", result.output);

        let names: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
        assert_eq!(names, ["fs_read", "shell", SEARCH_TOOL, "browser_session"]);

        let result = runner
            .run(ToolCall {
                id: "s2".into(),
                name: "browser_session".into(),
                args: json!({}),
            })
            .expect("loaded tool");
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            fake.calls
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .as_slice(),
            ["browser_session"]
        );
    }

    #[test]
    fn a_chinese_alias_finds_the_tool_without_changing_its_wire_name() {
        let runner = SearchingRunner::new(fake(), vec!["fs_read".into()]);
        let result = runner
            .run(ToolCall {
                id: "s1".into(),
                name: SEARCH_TOOL.into(),
                args: json!({"query": "看仓库结构"}),
            })
            .expect("search");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("repo_map"), "{}", result.output);
        let names: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
        assert_eq!(names, ["fs_read", SEARCH_TOOL, "repo_map"]);
    }

    #[test]
    fn a_list_returns_the_catalog_without_loading_anything() {
        let runner = SearchingRunner::new(fake(), vec!["fs_read".into()]);
        let result = runner
            .run(ToolCall {
                id: "s1".into(),
                name: SEARCH_TOOL.into(),
                args: json!({"list": true}),
            })
            .expect("list");
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("repo_map"), "{}", result.output);
        assert!(
            result.output.contains("browser_session"),
            "{}",
            result.output
        );
        let names: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
        assert_eq!(names, ["fs_read", SEARCH_TOOL]);

        let result = runner
            .run(ToolCall {
                id: "s2".into(),
                name: SEARCH_TOOL.into(),
                args: json!({"query": "repo_map"}),
            })
            .expect("search");
        assert!(!result.is_error, "{}", result.output);
        let names: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
        assert_eq!(names, ["fs_read", SEARCH_TOOL, "repo_map"]);
    }

    #[test]
    fn an_unloaded_tool_is_refused_with_a_pointer_to_search() {
        let runner = SearchingRunner::new(fake(), vec!["fs_read".into()]);
        let result = runner
            .run(ToolCall {
                id: "s1".into(),
                name: "shell".into(),
                args: json!({}),
            })
            .expect("refusal is a tool result");
        assert!(result.is_error);
        assert_eq!(result.code, "tool_not_advertised");
        assert!(result.output.contains("tool_search"), "{}", result.output);
    }

    #[test]
    fn a_query_with_no_match_loads_nothing() {
        let runner = SearchingRunner::new(fake(), vec!["fs_read".into()]);
        let result = runner
            .run(ToolCall {
                id: "s1".into(),
                name: SEARCH_TOOL.into(),
                args: json!({"query": "quantum"}),
            })
            .expect("search");
        assert!(!result.is_error);
        assert_eq!(
            runner
                .specs()
                .into_iter()
                .map(|spec| spec.name)
                .collect::<Vec<_>>(),
            ["fs_read", SEARCH_TOOL]
        );
    }

    #[test]
    fn search_does_not_load_the_core_tools_again() {
        let runner = SearchingRunner::new(fake(), vec!["fs_read".into(), "shell".into()]);
        let result = runner
            .run(ToolCall {
                id: "s1".into(),
                name: SEARCH_TOOL.into(),
                args: json!({"query": "shell"}),
            })
            .expect("search");
        assert!(!result.is_error);
        assert_eq!(
            runner
                .specs()
                .into_iter()
                .map(|spec| spec.name)
                .collect::<Vec<_>>(),
            ["fs_read", "shell", SEARCH_TOOL]
        );
    }
}
