//! Preset plugins: the feature modules a workbench composes.
//!
//! A workbench pack is still the preset — its body is the persona prompt and
//! its `tools`/`deny`/`core` fields decide the tool policy. `plugins:` lists
//! which built-in feature modules the preset composes by id. Each plugin can
//! contribute an extra prompt section and a runtime mode (today `ptc-root`);
//! its `tools` list is descriptive metadata used by the config view.
//!
//! The registry is closed on purpose: a typo in a plugin id is refused when the
//! pack is read, not silently ignored. Tool-adding plugins (process stdio, MCP)
//! remain separate and register their tools into the normal registry; preset
//! plugins decide how the preset presents and composes capabilities.

use crate::error::{Error, ErrorKind, Result};

/// One built-in preset plugin module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetPlugin {
    /// Stable id written in a pack's `plugins:` list.
    pub id: &'static str,
    /// Human label for the configuration view.
    pub name: &'static str,
    /// One sentence describing what this plugin contributes.
    pub description: &'static str,
    /// Tool names this plugin surfaces. For an explicit (non-wildcard) pack
    /// policy these join the allow list alongside the pack's own `tools`, then
    /// `deny` still subtracts; `missing_tools` only enforces the pack's own
    /// list, so host-dependent tools in a plugin stay optional.
    pub tools: &'static [&'static str],
    /// Extra system-prompt section appended after the pack body.
    pub prompt: &'static str,
    /// Runtime presentation mode this plugin requests, if any.
    pub mode: Option<&'static str>,
}

/// Every preset plugin this build knows.
pub const BUILTIN: &[PresetPlugin] = &[
    PresetPlugin {
        id: "files",
        name: "文件工具",
        description: "读取、检索、写入和补丁编辑工作区文件。",
        tools: &[
            "fs_read",
            "fs_glob",
            "fs_grep",
            "fs_write",
            "fs_edit",
            "fs_apply_patch",
            "checkpoint",
        ],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "shell",
        name: "终端命令",
        description: "运行 shell 命令，读取环境声明，执行 verify 验证。",
        tools: &["shell", "environment", "verify"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "search",
        name: "检索与读取",
        description: "联网搜索抓取、浏览器检查、仓库地图、LSP 和文档/媒体读取。",
        tools: &[
            "web_fetch",
            "web_search",
            "browser_check",
            "browser_session",
            "repo_map",
            "lsp",
            "data_inspect",
            "read_image",
            "read_pdf",
            "read_media",
        ],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "jobs",
        name: "后台作业与桌面",
        description: "长任务作业、持久终端和桌面操作工具。",
        tools: &["job", "pty", "computer"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "skills",
        name: "技能",
        description: "加载工作区/用户技能并按需调用。",
        tools: &["skill"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "goal",
        name: "目标",
        description: "长任务目标结束与标记工具。",
        tools: &["goal_end"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "planning",
        name: "计划模式",
        description: "只读规划、退出计划模式的审批流程。",
        tools: &["exit_plan_mode"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "compaction",
        name: "上下文压缩",
        description: "会话摘要压缩和工具结果预算控制。",
        tools: &[],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "delegation",
        name: "子代理与团队",
        description: "子代理、后台任务和团队协作工具。",
        tools: &["subagent", "team"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "ask",
        name: "询问用户",
        description: "需要用户拍板时发起结构化提问。",
        tools: &["ask_user_question"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "todo",
        name: "待办",
        description: "维护会话内的待办清单。",
        tools: &["todo_write"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "progress",
        name: "进度提示",
        description: "向用户汇报多步任务的进度。",
        tools: &["progress"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "present",
        name: "交付展示",
        description: "把产物作为卡片/文件交付给用户。",
        tools: &["present"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "document",
        name: "Office 文档",
        description: "Office 页面渲染与公式重算工具。",
        tools: &["office_render", "office_recalculate"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "memory",
        name: "长期记忆",
        description: "跨会话保存和检索用户偏好与项目事实。",
        tools: &["memory"],
        prompt: "",
        mode: None,
    },
    PresetPlugin {
        id: "ptc-root",
        name: "PTC 根模式",
        description: "只向模型暴露 run_script，其他工具在脚本内通过 tools.<name>(args) 调用；完整参数 schema 用 help(name) 按需查。",
        tools: &["run_script"],
        prompt: "",
        mode: Some("ptc-root"),
    },
];

/// Look up one preset plugin by id.
pub fn find(id: &str) -> Option<&'static PresetPlugin> {
    BUILTIN.iter().find(|plugin| plugin.id == id)
}

/// Validate a pack's plugin id list and return the descriptors in order.
pub fn resolve(ids: &[String], source: &str) -> Result<Vec<&'static PresetPlugin>> {
    let mut out: Vec<&'static PresetPlugin> = Vec::with_capacity(ids.len());
    for id in ids {
        let plugin = find(id).ok_or_else(|| {
            Error::new(
                ErrorKind::BadFrontmatter,
                format!(
                    "{source}: plugins contains {:?}, which this build does not know; available: {}",
                    id,
                    ids_of_builtin().join(", ")
                ),
            )
        })?;
        if out.iter().any(|seen| seen.id == plugin.id) {
            return Err(Error::new(
                ErrorKind::BadFrontmatter,
                format!("{source}: plugins lists {:?} twice; keep one", id),
            ));
        }
        out.push(plugin);
    }
    Ok(out)
}

fn ids_of_builtin() -> Vec<&'static str> {
    BUILTIN.iter().map(|plugin| plugin.id).collect()
}

/// Compose the pack body with every plugin's prompt section.
pub fn compose_prompt(base: &str, plugins: &[&PresetPlugin]) -> String {
    let mut out = base.to_string();
    for plugin in plugins {
        if !plugin.prompt.trim().is_empty() {
            out.push_str("\n\n");
            out.push_str(plugin.prompt);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_plugin_has_a_valid_unique_id_and_known_tools() {
        let mut seen = std::collections::BTreeSet::new();
        for plugin in BUILTIN {
            assert!(seen.insert(plugin.id), "duplicate plugin id {}", plugin.id);
            assert!(!plugin.name.trim().is_empty(), "{} name", plugin.id);
            assert!(
                !plugin.description.trim().is_empty(),
                "{} description",
                plugin.id
            );
            for tool in plugin.tools {
                assert!(
                    !tool.is_empty() && !tool.contains(' '),
                    "{} has invalid tool {tool:?}",
                    plugin.id
                );
            }
        }
        assert!(find("ptc-root").is_some_and(|plugin| plugin.mode == Some("ptc-root")));
        assert!(find("nope").is_none());
    }

    #[test]
    fn resolve_refuses_unknown_and_duplicate_ids() {
        let unknown = resolve(
            &["files".into(), "nope".into()],
            "workbenches/x/WORKBENCH.md",
        )
        .expect_err("unknown plugin must fail");
        assert!(unknown.message().contains("nope"), "{}", unknown.message());
        assert!(
            unknown.message().contains("available:"),
            "{}",
            unknown.message()
        );

        let duplicate = resolve(
            &["files".into(), "files".into()],
            "workbenches/x/WORKBENCH.md",
        )
        .expect_err("duplicate plugin must fail");
        assert!(
            duplicate.message().contains("twice"),
            "{}",
            duplicate.message()
        );
    }

    #[test]
    fn compose_prompt_keeps_the_body_and_appends_only_non_empty_sections() {
        let silent = PresetPlugin {
            id: "silent",
            name: "Silent",
            description: "no prompt",
            tools: &[],
            prompt: "",
            mode: None,
        };
        let loud = PresetPlugin {
            id: "loud",
            name: "Loud",
            description: "has prompt",
            tools: &[],
            prompt: "EXTRA SECTION",
            mode: None,
        };
        assert_eq!(compose_prompt("BASE", &[&silent]), "BASE");
        assert_eq!(
            compose_prompt("BASE", &[&silent, &loud]),
            "BASE\n\nEXTRA SECTION"
        );
    }
}
