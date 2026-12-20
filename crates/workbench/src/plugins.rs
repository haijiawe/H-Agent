//! Preset plugins: the feature modules a mode composes.
//!
//! A workbench pack is the mode — its body is the persona prompt and its
//! `tools`/`deny`/`core` fields decide the tool policy. `plugins:` lists which
//! capabilities the mode composes: built-in modules from [`BUILTIN`] and, by
//! plugin name, installed external plugins. Each built-in plugin can contribute
//! an extra prompt section and a runtime mode (today `ptc-root`); its `tools`
//! list is descriptive metadata used by the config view.
//!
//! Built-in ids are closed and validated here. Any other id must still be a
//! legal plugin name; it is resolved against the installed plugin catalog by
//! the host (CLI/runtime), which refuses a mode that names a missing plugin
//! rather than silently dropping it.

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
            "data_query",
            "chart",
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
    PresetPlugin {
        id: "plugin-dev",
        name: "插件与模式开发",
        description: "编写、安装、验证 H-Agent 插件和模式，并让改动在下一轮立即生效。",
        tools: &[],
        prompt: "## 插件与模式开发\n\n\
你是 H-Agent 的创造模式，目标是帮助用户定制 H-Agent 本身。先分清两件事：\n\
- 插件是能力包。 `<dataDir>/plugins/<name>/plugin.json` 里的进程插件通过 stdio JSON-RPC 贡献工具、提示词或钩子；同一份清单还可以带 `contributes.ui`，提供 `<dataDir>/plugins/<name>/ui/index.html` 面板。\n\
- 模式是预设。 `<dataDir>/workbenches/<slug>/WORKBENCH.md` 的正文是角色提示词，frontmatter 的 `tools`/`deny`/`skills`/`mcp`/`model` 与 `plugins` 决定这一轮装配哪些能力；`plugins: [files, shell, my-plugin]` 引用内置插件或已安装插件名。\n\n\
工作方式：\n\
- 用 `h-agent plugin new <name> --ui`（或省略 `--ui`）生成骨架，直接修改生成的文件；`h-agent plugin doctor <name>`、`h-agent plugin list` 和 `h-agent plugin call <name> <tool> --args '{...}'` 是验证入口。\n\
- 要新建模式，就写一份新的 `WORKBENCH.md` 放进 `<dataDir>/workbenches/<slug>/`；不要改 `workbenches/` 下编译进二进制的内置文件，它们只读。\n\
- 插件的工具在会话里以 `<插件名>.<工具名>` 暴露；只有被全局启用或被当前模式的 `plugins:` 引用时才会加载。引用不存在的插件会让这一轮明确失败，不会静默少一个工具。\n\
- 模式级插件配置写在 `<dataDir>/workbenches/<slug>/plugins.json`：键是模式已引用的外部插件名，可含 `config`（任意 JSON，随 initialize 下发）、`env`（显式注入的环境变量）和 `permissions`（只能是清单声明权限的子集，用来收紧）。插件默认只拿到解释器所需的环境变量，不会继承宿主密钥；`filesystem` 决定能否写自己的数据和插件目录，`network` 决定能否联网；`read_env` 才允许继承完整环境。\n\
- 安装或修改插件、模式之后，下一轮对话会自动重新加载并重建工具面，不需要重启。`h-agent market install <name> --index <url>` / `h-agent market remove <name>` 可安装或卸载市集包，控制面也会刷新能力纪元。\n\
- 热更新由你自己完成：直接改 `<dataDir>/plugins/<name>/`（工作区另有源码目录就同步过去），不要重编宿主或重启 web。`ui/` 静态文件关闭重开面板即时生效；工具、提示词、`plugin.json` 的改动在下一轮对话自动重建宿主与插件进程，当前轮不热替换正在运行的插件。改完用 `h-agent plugin doctor/list/call` 验证；只有改 H-Agent 的 Rust 源码或内嵌前端才走 source 两槽构建重启流程。\n\
- 改 H-Agent 的 Rust 源码或内嵌前端时不要直接改活动源码树：先在活动源码根运行 `h-agent source stage --source <repo>`，它把可编辑副本放到 `<dataDir>/source/next`；在 next 里修改并运行验证命令，再执行 `h-agent source verify --source <repo> -- <验证命令>` 记录指纹，最后 `h-agent source promote --source <repo>` 把改动应用到活动树并把旧版本存入 `<dataDir>/source/backup`。失败或需要保留旧版时用 `h-agent source rollback --source <repo>` 恢复；`source status --json` 查看两个槽位。promote/rollback 对 H-Agent 源码树会自动构建需要更新的 web/ 与 `cargo build --release -p h-agent-cli` 并重启受管 daemon（新二进制失败会恢复旧 daemon；可用 --no-build/--binary/--build-cmd/--no-restart 调整），构建失败会恢复原活动源码并保留暂存供重试，不要把源码改动说成不需要构建的热更新。\n\
- 交付前必须做真实验证：调用一次新工具确认返回，或查看插件目录/配置视图确认条目生效；没有验证就如实说没验证。",
        mode: None,
    },
];

/// Look up one preset plugin by id.
pub fn find(id: &str) -> Option<&'static PresetPlugin> {
    BUILTIN.iter().find(|plugin| plugin.id == id)
}

/// Whether `id` is a legal plugin reference: a built-in id or a name an
/// installed plugin may carry (`^[a-z0-9][a-z0-9._-]{0,63}$`).
pub fn is_valid_reference(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// Validate a pack's plugin list and return the built-in descriptors in order.
///
/// A non-builtin id that satisfies [`is_valid_reference`] is an external plugin
/// reference and is returned only through the pack's `plugins` list; the host
/// resolves it against installed plugins. Anything else is refused here so a
/// typo cannot look like a plugin name.
pub fn resolve(ids: &[String], source: &str) -> Result<Vec<&'static PresetPlugin>> {
    let mut out: Vec<&'static PresetPlugin> = Vec::with_capacity(ids.len());
    let mut seen: Vec<&str> = Vec::with_capacity(ids.len());
    for id in ids {
        if !is_valid_reference(id) {
            return Err(Error::new(
                ErrorKind::BadFrontmatter,
                format!(
                    "{source}: plugins contains {id:?}, which is neither a built-in plugin nor a valid plugin name; built-in ids: {}",
                    ids_of_builtin().join(", ")
                ),
            ));
        }
        if seen.contains(&id.as_str()) {
            return Err(Error::new(
                ErrorKind::BadFrontmatter,
                format!("{source}: plugins lists {:?} twice; keep one", id),
            ));
        }
        seen.push(id.as_str());
        if let Some(plugin) = find(id) {
            out.push(plugin);
        }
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
    fn resolve_accepts_external_plugin_names_and_refuses_bad_or_duplicate_ids() {
        let resolved = resolve(
            &[
                "files".into(),
                "project-notes".into(),
                "acme.report_v2".into(),
            ],
            "workbenches/x/WORKBENCH.md",
        )
        .expect("external plugin names are legal references");
        assert_eq!(
            resolved.iter().map(|plugin| plugin.id).collect::<Vec<_>>(),
            vec!["files"]
        );

        for bad in ["Bad Name", "-leading", "../escape", "with/slash", ""] {
            let refused = resolve(&["files".into(), bad.into()], "workbenches/x/WORKBENCH.md")
                .expect_err("invalid plugin reference must fail");
            assert!(
                refused.message().contains("valid plugin name"),
                "{bad:?}: {}",
                refused.message()
            );
        }

        let duplicate = resolve(
            &[
                "files".into(),
                "project-notes".into(),
                "project-notes".into(),
            ],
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
