# 项目规则（通用事实源）

> 定位：项目根 `AGENTS.md` 是给 AI 编码工具和人共读的唯一规则源，只写约束（必须做 / 禁止做）；设计取舍见 `docs/decisions/`，文档总索引见 `docs/README.md`，架构说明见 `docs/manual/architecture.md`。
> 适配：其他工具只做薄适配，不复制第二份规则。

## 1. 项目名片

- 项目：`H-Agent`，用途：Rust 写的本地优先 Agent 宿主（会话日志、模型、工具、沙箱、审批、Web 控制台、团队/子代理）。
- 技术栈：Rust 2024 workspace（28 个产品 crate，L0–L3，MSVC + `--offline`）；React 19 + TypeScript + Vite（`web/`）；Tauri 3 alpha（`apps/desktop/`，独立 workspace，显式 `tauri-runtime-wry`）；Node 门禁脚本（`scripts/checks/`）。
- 入口：CLI `crates/cli/src/main.rs` → `crates/cli/src/lib.rs::run`；HTTP `crates/server/src/http/routes.rs` + `crates/server/src/http/server.rs::handle_api`；工具装配 `crates/runtime/src/wiring/mod.rs`；Web `web/src/main.tsx`。
- 常用命令（本机已跑过；仓库路径含中文，直接跑 cargo 前先设 ASCII `CARGO_TARGET_DIR`，如 `D:\Dev\cargo-target-cur`；`check.ps1` 自动设置）：
  - 依赖：离线使用已有 cargo 缓存与 `web/node_modules`；缓存被清或换机时先联网跑一次 `cargo fetch`（或 `make deps`），Windows 上 `cargo fetch --offline` 会尝试所有 target 而因 Unix-only 的 `nix` 报错，离线自检用 `cargo fetch --offline --target x86_64-pc-windows-msvc`。
  - 启动入口快检：`cargo run --offline -q -p h-agent-cli -- --help`
  - 单文件测试：`cargo test --offline -j 2 -p h-agent-core --test contract`
  - 全量测试：`cargo test --offline -j 1`；Web：`cd web; npm test`
  - lint / 类型检查：`cargo clippy --offline -j 2 --all-targets -- -D warnings`；Web：`cd web; npm run typecheck`
  - 构建：`cargo build --offline -p h-agent-cli`；Web：`cd web; npm run build`
  - 评测回归：`cargo run --offline -q -p h-agent-cli -- eval`

## 2. 仓库地图与依赖方向

```
crates/             L0–L3 产品 crate（权威：architecture.yaml；总览：crates/README.md）
  core/ config/ markdown/  L0 事件信封、id、规范 JSON；配置、默认值、校验；Markdown 共享底座
  exec/ sandbox/ mcp/ skill/ net/ experts/ workbench/  L1 进程/沙箱/MCP/技能/网络/专家/工作台
  session/ llm/ tool/ protocol/ agent/ store/ subagent/ goal/ schedule/ market/ plugin/ team/ run/ context/  L2 领域与运行时
  server/ runtime/ kernel/ cli/  L3 HTTP+WebSocket / 装配 / 门面 / h-agent 二进制
web/                React 界面；wire 类型也在 web/src/api/core/protocol.ts
apps/desktop/       Tauri 3 alpha 独立 workspace，不得被 import，不进 check.ps1
tests/              语言中立判据；tests/conformance/cases/** 是只读契约语料
docs/               contracts/ 冻结契约、decisions/ 设计取舍、manual/、guides/、records/、planning/ 等；入口 docs/README.md
scripts/checks/     Node 门禁；scripts/sync.cjs 推送；check.ps1 / Makefile 总门禁
tools/ archcheck、tools/bench  构建期工具，不进发布二进制
skills/ examples/ bin/  随树技能 / 样例 / 手工发布二进制
```

- 依赖方向：`L0 ← L1 ← L2 ← L3`（箭头指向被依赖方）；只可指向低层或同层，禁止反向；`h-agent-core` 不 import 任何内部 crate，`h-agent-llm` 不依赖 `h-agent-session`；权威是 `architecture.yaml`。（适用：全仓）
- `apps/desktop` 不得被任何 crate import；`tests/conformance/cases/**` 永远只读，不得改用例迁就实现。（适用：对应路径）
- 跨 crate 调用只走对方公共 API；`skills/` 是数据不是代码，不 import 任何 crate。（适用：全仓）
- 协议 wire 类型改动同时改 `crates/protocol/src/protocol/mod.rs` 和 `web/src/api/core/protocol.ts`；契约改动同时改原文与 `.zh.md`。（适用：协议/契约改动）
- 每个 crate 的 `src/` 按功能域分；有 2+ 源码域的 crate 必须有 `AGENTS.md` 与 README 的 `## 目录`；`src/` 根 `.rs` 不超过 8 个；新 crate 带 frontmatter README 四节。新增目录要登记 `architecture.yaml` 的 `documented_dirs` 并带 README。（适用：crates/**、新增目录）
- 修改某 crate 前先读该 crate 的 `AGENTS.md`、`README.md`；文档分类见 `docs/README.md`；事件扩展配方见 `docs/guides/30-extension-recipes.md` §6。（适用：对应改动）

## 3. 硬规则（每条都能判定做到 / 没做到）

1. 每次改动后跑相关单测 + lint；提交前跑全量测试/门禁；失败不得声称任务完成。（适用：所有代码改动）
2. 会话事实只来自 `数据目录/sessions/会话id.jsonl`：只追加、永不重写；未知事件类型跳过并计数，未知版本拒绝读取。新增事件类型同步五处：`EventType::ALL`、`docs/contracts/events-v1.md` 与 `.zh.md` 目录表行及 §4、`tests/conformance/cases/events/` 用例、`crates/core/tests/conformance.rs` 计数、`docs/README.md` 语料计数；`cargo test -p h-agent-core --test contract` 核对表格与计数。（适用：core/session/events/contracts）
3. 新文件归入所属功能域；不得新建 `data/` `domain/` `util/` 这类按技术层平铺的目录。命名：新 Rust 文件 snake_case（二进制 target 可 kebab-case）、Web 组件 PascalCase、hook/工具模块 camelCase、自有 CSS kebab-case、文档两位编号或 kebab-case（目录入口 `README.md`）。（适用：新增/重命名文件）
4. 对外只暴露最小接口；接口/契约变更同步契约文件、译文与测试；设计取舍记录在 `docs/decisions/`。（适用：公共入口、契约、docs/decisions）
5. 禁止：为让 reader 通过改一致性用例；未经决策加依赖；为以后加 tokio 或任何异步运行时；库代码对 I/O、解析结果 `unwrap()`；声称沙箱约束了它没约束的东西（必须报告 `filesystem=false` 并说清缺什么）；让 `help` 列出跑不通的命令。（适用：全仓）
6. 新增工具放 `crates/tool/src/builtin/` 并在 `crates/tool/src/safety/policy.rs` 点名；新增 HTTP 路由放 `crates/server/src/` 对应域目录的 `*_route.rs` 并接入 `handle_api`；由操作者打开的能力放 `Config` 段 + `crates/runtime/src/wiring/`，不得默认开启。（适用：新增能力）
7. 回报测试失败必须结构化：文件:行、断言、错误日志原文；不得只说“测试失败”。（适用：所有验证反馈）
8. 只用 MSVC 且 `--offline`；路径含中文时必须设置 ASCII `CARGO_TARGET_DIR`；Web 命令在 `web/` 目录内运行（`npm --prefix web exec` 曾因缺少 jsdom 失败）。（适用：本机构建/测试）

## 4. 安全与授权边界

- 永远禁止：提交密钥、token、真实用户数据；把 `.env` 或凭据内容写进日志、提交信息或回复。（适用：全仓）
- 先问再做：修改依赖清单（`Cargo.toml` / `web/package.json`）、存储/数据库 schema 迁移、CI/部署配置、公开 API 与事件契约。（适用：对应文件）
- 先问再做：删除、覆盖、重写不是本轮自己创建的文件（覆盖前先备份或给出 diff）。（适用：全仓）
- 沙箱 fail closed：无法约束的沙箱必须拒绝启动，不得安静地不受约束启动；跑不了的检查标 `SKIP`，永远不是 `OK`。（适用：sandbox/exec/验证）

## 5. 契约与变更流程

- 冻结契约位于 `docs/contracts/`（原文与 `.zh.md` 成对）；结构由 `node scripts/checks/check-translations.cjs` 校验，改动时同步原文、译文与测试。（适用：契约/接口/协议改动）
- 架构依赖权威是 `architecture.yaml`；`archcheck` 校验分层与 `documented_dirs`（`layout.agents`、`layout.readme_dir`、`layout.root_files`）。（适用：架构/目录改动）
- 契约冻结后不得自行扩大范围；事件/接口新增按第 3 节清单同步；`crates/core/tests/contract.rs` 核对契约表与计数。（适用：事件/契约改动）
- 文档用机器可读/可校验形式随代码版本管理；新增文档归入 `docs/` 对应分类并更新 `docs/README.md` 与计数；链接与反引号路径由 `node scripts/checks/check-links.cjs` 检查。（适用：docs/**）

## 6. 验证与门禁

- 本地全量入口：`pwsh -File check.ps1`（无 GNU make 时）或 `make check`；顺序与 CI 一致：fmt → lint → doc → links → doc-counts → protocol/protocol-selftest → plugin-example → quality/quality-selftest → translations → browser-syntax → arch → test → eval → web-typecheck → web-test → web-build → web-budget。
- 关键单项（本轮已跑）：`cargo run --offline -q -p archcheck --`；`cargo test --offline -j 2 -p h-agent-core --test contract`；`node scripts/checks/check-links.cjs`；`node scripts/checks/check-translations.cjs`；`node scripts/checks/check-doc-counts.cjs`。
- 架构规则写成机器可校验规则（`architecture.yaml` + `tools/archcheck`），与代码共存，不靠自觉；门禁对人和 AI 同一套。（适用：全仓）
- 一致性用例 `tests/conformance/cases/**` 是契约；不要为了 reader 通过去改它。（适用：tests/**、事件/协议改动）
- `check.ps1 -EvalGate` 需要已配置模型并消耗 token，不属于 `make check`；`check.ps1 -Browser` 需要 Edge/Chrome，缺浏览器是失败不是跳过。（适用：评测/浏览器门禁）
- `check-quality` 的预算是棘轮上限（当前 `expects 0/0`、`panics 2/2`、`allows 50/50`、`unsafeBlocks 261/261`、`eslintDisables 10/10`）：生产代码不得新增 `.expect(`、`panic!`、`#[allow(`、`unsafe {` 或 `eslint-disable`；改到旧点时顺手换成 `Result`/错误类型或去掉抑制；确需上调预算，必须在同一提交里写明理由并更新 `scripts/checks/check-quality.cjs` 的注释。这不是风格偏好，是门禁一碰就红的原因。（适用：crates/**、web/src/**）

## 7. 各工具入口

| 工具 | 入口文件 | 做法 |
|---|---|---|
| 豆包 agent_mode（当前） | `AGENTS.md` | 本文件全部内容由项目规则注入；是唯一规则源 |
| 豆包 agent_mode 技能 | `C:\Users\MSUser\AppData\Local\Doubao\User Data\Default\.doubao\agent_mode\workspace\.skills\doubao-coding-analyze-codebase\` | 代码库分析技能（SKILL.md + references/ 共 7 个 md） |

未发现 Claude Code、Gemini CLI、Cursor、GitHub Copilot 的配置文件，当前不为未在用工具建适配文件；新增工具时只写薄适配并指向本文件。