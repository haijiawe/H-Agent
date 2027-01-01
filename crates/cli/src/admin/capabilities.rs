//! Fill the browser's capability snapshot from what is actually on disk.
//!
//! This lives in the CLI rather than in `h-agent-server` for the reason stated in
//! `h_agent_server::capabilities`: only this crate is allowed to know about
//! plugins, rosters, markets and skills. Everything here is a *read*: no child
//! process is started, no plugin is loaded, and a root that does not exist is
//! not an error — it just contributes no rows.
//!
//! The report is a snapshot taken at startup, not a live view. That is a
//! deliberate limit: plugins are loaded once, so what the model can reach does
//! not change during the life of the process. If that ever stops being true,
//! this must become a query instead of a snapshot.

use std::path::{Path, PathBuf};

use h_agent_config::Config;
use h_agent_server::{Entry, Report};

/// What the report needs to know about the session being served.
pub struct Facts<'a> {
    pub mode: &'a str,
    pub workspace: &'a str,
    pub model: &'a str,
    /// Data directory; the market store and the default plugin root live here.
    pub data_dir: &'a Path,
}

/// The tools this build registers when nothing optional is configured.
///
/// `present` and `worktree` are in here because they are unconditional; the
/// network tools and the platform bridges are not, because they only exist when
/// an operator configured them. Calling this twice a second would be wasteful —
/// it builds the tool objects — so it is called once, at startup, while the
/// report is being assembled.
fn builtin_tools() -> Vec<Entry> {
    let mut default = h_agent_tool::Options::new(h_agent_tool::DefaultLimits);
    default.browser = h_agent_tool::builtin::BrowserCheck::available();
    h_agent_tool::names(&default)
        .into_iter()
        .map(|name| Entry::new(name.clone(), describe_tool(&name).to_string(), true))
        .collect()
}

/// One line about a builtin, in the vocabulary of the person reading the panel.
///
/// Returns a `&'static str` so every arm stays a literal: a `String` return type
/// would force every arm to allocate for a caller that already owns the row it
/// is building.
/// The line a tool gets when no one wrote one for it.
///
/// This is a diagnostic, not a description. A test below requires every builtin
/// to have its own line, so adding a tool without updating this table fails the
/// build instead of silently shipping a row that says nothing.
const UNDESCRIBED: &str = "这个构建注册的工具；没有为它写说明";

fn describe_tool(name: &str) -> &'static str {
    match name {
        "fs_read" => "读工作区里的文件",
        "fs_write" => "写工作区里的文件",
        "fs_edit" => "按精确匹配替换文件里的一段文字",
        "fs_apply_patch" => "按 Codex 风格补丁协调地改多个文件；先试应用，全部通过才写盘",
        "fs_glob" => "按通配符找文件",
        "fs_grep" => "按正则搜索文件内容",
        "read_image" => "把一张图片读进对话（只在沙箱允许读它的路径范围内）；ocr:true 改走本机 OCR 命令并返回逐行文本、坐标框与置信度",
        "read_pdf" => "提取 PDF 的文本层（可按页读取；加密拒绝，扫描件会说明没有文本）",
        "read_media" => "读取音频/视频的容器、时长、编码与分辨率；抽帧需 ffmpeg，转写需操作者配置 ASR 命令，attach 可把整文件交给支持的模型",
        "video_understand" => "理解本地视频：读容器信息，按时间点抽帧为图片部分交给模型，并在音频轨与 ASR 命令可用时附上转写（只读证据，不编造描述）",
        "transcribe" => "用本机 ASR 命令转写本地音频；长音频分段并回填起止时间，合并为全文；未配置 H_AGENT_ASR_CMD 时工具缺席",
        "image_gen" => "用本机图像命令生成或编辑图片（经 H_AGENT_IMAGE_CMD，支持 input 编辑与输出图片校验）；未配置 H_AGENT_IMAGE_CMD 时工具缺席",
        "data_inspect" => "描述一张 CSV/TSV/JSON/JSONL/Markdown 表或 SQLite 表/视图：行列数、列类型、空值、数值列 IQR 异常值摘要与有界样本（只读）",
        "data_query" => "查询一张 CSV/TSV/JSON/JSONL/Markdown 表或 SQLite 表/视图：过滤、分组、聚合（count/sum/avg/min/max/median 等）、投影、排序与分页，或对 SQLite 执行单条只读 SQL（只读）",
        "chart" => "把柱状/折线/面积/饼图或流程图渲染成独立的 SVG 或 PNG 文件（纯 Rust，无浏览器、无网络）",
        "office_read" => "读取 DOCX/XLSX/PPTX 原生结构：段落、表格、工作表单元格与幻灯片文字/备注（只读）",
        "office_write" => "按 JSON 规格创建 DOCX/XLSX/PPTX：文档块/模板填充、工作表与带图片或表格的幻灯片；默认不覆盖已有文件",
        "office_edit" => "在现有 DOCX/XLSX/PPTX 的文本元素里原地替换，其余包内部件逐字节保留",
        "office_merge" => "把两个以上 DOCX、XLSX 或 PPTX 按顺序合并：DOCX 追加段落/表格并重绑图片/链接/批注/页眉页脚与样式，XLSX 追加工作表并重命名冲突、重映射共享字符串，PPTX 追加幻灯片（复用同名版式，否则连同版式、母版与主题导入）并复制图片/备注（拒绝带样式/图表/媒体等富部件的追加内容）；默认不覆盖已有文件",
        "office_split" => "把一个 DOCX 按标题级别或固定块数拆成 stem-01.docx 等分卷，每卷保留原包全部样式与媒体；默认不覆盖已有文件",
        "shell" => "在工作区里跑一条命令；可请求一次审批后的无沙箱执行，输出受截断限制",
        "worktree" => "在 git 里建、列、删工作树",
        "present" => "把一个文件交给操作者（登记路径，不改内容）",
        "todo_write" => "维护本轮的任务清单",
        "progress" => "向操作者报告长任务的阶段进度；它不是一条对话消息",
        "environment" => "读 .h-agent/environment.json 的 setup / verify 声明（只读，不执行）",
        "verify" => "跑 .h-agent/environment.json 声明的 test/lint/build；没有声明就是 unavailable，不是通过",
        "session_trace" => "按序号、类型或轮次读取当前会话的事件日志（只读）",
        "checkpoint" => "在 .h-agent/checkpoints/ 里建、列、恢复或丢弃工作区快照；写盘前自动快照",
        "repo_map" => "只读地把工作区的定义与文件排成一张有预算的结构图",
        "job" => "启动、观察或停止后台命令；有 `h-agent job daemon` 时跨 harness 存活，否则随进程结束而失效",
        "browser_check" => {
            "用本机无头 Edge/Chrome 打开并核对一个本机页面，可截图、点按、读控制台错误"
        }
        "browser_session" => "在同一个本机页面上连续导航、点按、输入、截图；进程重启即失",
        "lsp" => "向已配置的语言服务器查询符号、定义、引用、悬停与诊断（只读）",
        "pty" => "在本机伪终端（Windows ConPTY / Unix POSIX pty）里开一个可交互的终端会话（仅 full-access）",
        "web_fetch" => "抓一个 URL 并抽成文本",
        "web_search" => "向已配置的搜索端点查询",
        "research" => "按查询计划搜索并抓取多个来源（默认两轮，第二轮由当前模型根据首轮问题与节选自主生成最多 2 条后续查询并补齐来源，模型不可用或返回非法 JSON 时回退内置词项启发式并在报告 Notes 与 meta.plannerFallback 标明，rounds:1 可回退单轮；命中排序与页面 0-10 质量评分在有模型时由语义评判按候选摘要/页面节选生成，失败或部分响应回退域名/结构启发式并标 meta.rankingSource/qualitySource/judgeFallback），产出带 URL/抓取时间/标题/节选的 Markdown 报告（PDF 来源读文本层并标出页数；扫描件、加密件与打不开的来源标为失败；HTML 来源另列最多 5 条同站链接，只列不抓）",
        "skill" => "按需读取一个技能",
        "subagent" => "派出一个子代理",
        "expert" => "召唤名册里的一个专家",
        "team" => "在一块工作板上并行跑一个团队",
        "goal_end" => "声明目标的裁决（完成或受阻）",
        // A tool added later would otherwise show an empty line, and an empty
        // line reads like "nothing to say" rather than "not described yet".
        _ => UNDESCRIBED,
    }
}

/// Build the snapshot. Every section is best-effort: a broken roster yields the
/// rows it could read plus a diagnostic row, never an error, because the browser
/// panel must not be the reason a server refuses to start.
pub fn report(cfg: &Config, facts: &Facts<'_>) -> Report {
    let mut report = Report {
        mode: facts.mode.to_string(),
        workspace: facts.workspace.to_string(),
        model: facts.model.to_string(),
        ..Default::default()
    };

    // The tool list first, because it is the part no one else can fill: building
    // the tool objects is this crate's job, and `h-agent-server` sits a layer
    // below `h-agent-tool`. The event types and the route table are *not* set
    // here -- `Server::capability_report` fills those two from the build itself,
    // so there is one place that can be wrong instead of two.
    report.tools = builtin_tools();

    // Plugins: the interesting row is the installed-but-disabled one, so scan
    // both roots and mark rows active by comparing against `plugins.enabled`.
    let enabled: Vec<String> = cfg
        .plugins
        .enabled
        .iter()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    let mut host = h_agent_plugin::Host::start(Path::new(&cfg.plugin_root()));
    let bundles = facts.data_dir.join("market").join("bundles");
    if bundles.is_dir() {
        host.add_root(&bundles);
    }
    let (found, broken) = host.discover();
    for manifest in found {
        let active = enabled.iter().any(|name| name == &manifest.name);
        let detail = format!(
            "{} {}（{} 运行时）{}",
            manifest.name,
            manifest.version,
            manifest.runtime.as_str(),
            if active { "" } else { "，未启用" }
        );
        report
            .plugins
            .push(Entry::new(manifest.name, detail, active));
    }
    for (path, error) in broken {
        report.plugins.push(Entry::inactive(
            path.display().to_string(),
            format!("清单读不出来：{}", error.message()),
        ));
    }

    // Rosters: one scan per root, first root with experts wins, matching what
    // `wiring` does -- the panel must not claim a roster the session cannot use.
    let roots: Vec<PathBuf> = cfg
        .expert_roots()
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .collect();
    let mut roster = h_agent_experts::Set::empty();
    for root in &roots {
        match h_agent_experts::scan(root) {
            Ok(found) if !found.is_empty() => {
                roster = found;
                break;
            }
            Ok(_) => {}
            Err(error) => report.experts.push(Entry::inactive(
                root.display().to_string(),
                format!("名册读不出来：{}", error.message()),
            )),
        }
    }
    for expert in roster.experts() {
        let detail = if expert.description.is_empty() {
            expert.division.clone().unwrap_or_default()
        } else {
            expert.description.clone()
        };
        report.experts.push(Entry::new(
            expert.slug.clone(),
            detail,
            expert.enabled && roster.summonable(&expert.slug).is_some(),
        ));
    }
    for team in roster.teams() {
        report.teams.push(Entry::new(
            team.slug.clone(),
            format!(
                "{} 名成员，协调者是 {}",
                team.members.len(),
                team.coordinator
            ),
            // A team is reachable only when the tool is registered at all.
            cfg.team.max_parallel > 0,
        ));
    }

    // Bundles: a market install is a plugin the host already knows how to find,
    // so these rows say *where* it came from rather than duplicating the plugin.
    let store = h_agent_market::Store::new(facts.data_dir.join("market"));
    match store.list() {
        Ok(installed) => {
            for record in installed {
                let name = record.name.clone();
                report.bundles.push(Entry::new(
                    name.clone(),
                    format!("{}，安装于 {}", record.version, record.installed_at),
                    enabled.iter().any(|item| item == &name),
                ));
            }
        }
        Err(error) => report.bundles.push(Entry::inactive(
            "market",
            format!("已安装清单读不出来：{}", error.message()),
        )),
    }

    // Skills: always reachable when present, because the scan is the source of
    // truth for the `skill` tool rather than a separate enable list.
    let skill_roots: Vec<PathBuf> = cfg
        .skill_roots()
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .collect();
    match h_agent_skill::scan(&skill_roots) {
        Ok(set) => {
            for skill in set.skills.iter() {
                report.skills.push(Entry::new(
                    skill.name.clone(),
                    if skill.description.is_empty() {
                        skill.dir.clone()
                    } else {
                        skill.description.clone()
                    },
                    true,
                ));
            }
        }
        Err(error) => report.skills.push(Entry::inactive(
            "skills",
            format!("技能根目录读不出来：{}", error.message()),
        )),
    }

    // MCP: configuration only. Whether a server answers is a question for the
    // wiring notes, which have already tried and seen the answer.
    for server in &cfg.mcp.servers {
        let transport = if !server.transport.trim().is_empty() {
            server.transport.trim().to_string()
        } else if !server.url.trim().is_empty() {
            h_agent_config::MCP_TRANSPORT_HTTP.to_string()
        } else {
            h_agent_config::MCP_TRANSPORT_STDIO.to_string()
        };
        let detail = if transport == h_agent_config::MCP_TRANSPORT_HTTP {
            server.url.clone()
        } else {
            server.command.join(" ")
        };
        report
            .mcp
            .push(Entry::new(server.name.clone(), detail, true));
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts<'a>(data_dir: &'a Path, workspace: &'a str) -> Facts<'a> {
        Facts {
            mode: "workspace-write",
            workspace,
            model: "test-model",
            data_dir,
        }
    }

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-caps-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn a_bare_configuration_reports_named_but_empty_groups() {
        let dir = scratch("bare");
        let mut cfg = Config::defaults();
        cfg.data_dir = dir.display().to_string();
        cfg.plugins.enabled.clear();
        let report = report(&cfg, &facts(&dir, "C:/work"));

        assert_eq!(report.mode, "workspace-write");
        assert_eq!(report.model, "test-model");
        assert!(report.plugins.is_empty());
        assert!(report.experts.is_empty());
        assert!(report.teams.is_empty());
        assert!(report.bundles.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_installed_plugin_that_is_not_enabled_is_listed_as_inactive() {
        let dir = scratch("plugin");
        let plugin = dir.join("plugins").join("counter");
        std::fs::create_dir_all(&plugin).expect("plugin dir");
        std::fs::write(
            plugin.join("plugin.json"),
            r#"{"name":"counter","version":"1.0.0","description":"d","runtime":"node","entry":"index.js"}"#,
        )
        .expect("manifest");
        std::fs::write(plugin.join("index.js"), "\n").expect("entry");

        let mut cfg = Config::defaults();
        cfg.data_dir = dir.display().to_string();
        cfg.plugins.enabled.clear();

        let report = report(&cfg, &facts(&dir, "C:/work"));
        let row = report
            .plugins
            .iter()
            .find(|entry| entry.name == "counter")
            .expect("the installed plugin is named even though it is off");
        assert!(!row.active, "an unenabled plugin must not read as active");
        assert!(row.detail.contains("未启用"), "{}", row.detail);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enabling_the_plugin_flips_the_same_row_to_active() {
        let dir = scratch("enabled");
        let plugin = dir.join("plugins").join("counter");
        std::fs::create_dir_all(&plugin).expect("plugin dir");
        std::fs::write(
            plugin.join("plugin.json"),
            r#"{"name":"counter","version":"1.0.0","description":"d","runtime":"node","entry":"index.js"}"#,
        )
        .expect("manifest");
        std::fs::write(plugin.join("index.js"), "\n").expect("entry");

        let mut cfg = Config::defaults();
        cfg.data_dir = dir.display().to_string();
        cfg.plugins.enabled = vec!["counter".to_string()];

        let report = report(&cfg, &facts(&dir, "C:/work"));
        let row = report
            .plugins
            .iter()
            .find(|entry| entry.name == "counter")
            .expect("row");
        assert!(row.active);
        assert!(!row.detail.contains("未启用"), "{}", row.detail);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_builtin_tool_has_its_own_description() {
        let mut default = h_agent_tool::Options::new(h_agent_tool::DefaultLimits);
        default.browser = h_agent_tool::builtin::BrowserCheck::available();
        for name in h_agent_tool::names(&default) {
            assert_ne!(
                describe_tool(&name),
                UNDESCRIBED,
                "{name} fell through to the unnamed-tool line; add it to describe_tool"
            );
        }
    }

    #[test]
    fn the_report_names_every_builtin_tool_with_a_line() {
        let dir = scratch("tools");
        let mut cfg = Config::defaults();
        cfg.data_dir = dir.display().to_string();
        let report = report(&cfg, &facts(&dir, "C:/work"));

        let names: Vec<&str> = report.tools.iter().map(|row| row.name.as_str()).collect();
        for expected in [
            "fs_read",
            "fs_write",
            "fs_edit",
            "fs_glob",
            "fs_grep",
            "read_image",
            "read_media",
            "read_pdf",
            "data_inspect",
            "data_query",
            "chart",
            "shell",
            "worktree",
            "present",
            "todo_write",
            "environment",
            "checkpoint",
            "repo_map",
        ] {
            assert!(
                names.contains(&expected),
                "the report does not name {expected}; it names {names:?}"
            );
        }
        for row in &report.tools {
            assert!(
                !row.detail.trim().is_empty(),
                "{} has no detail, and a row without one is a row an agent cannot act on",
                row.name
            );
            assert!(row.active, "a builtin is registered, so it is active");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
