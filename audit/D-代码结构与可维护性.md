# D · 代码结构与可维护性

> 落盘根：`E:\GitHub\我的项目\H-Agent\audit` ｜ 画像：`audit/00-项目画像.md`（含 R0 基线与门禁结论） ｜ 提交：`ff812105`

## 范围一句话

以 Tech Lead 视角看热点文件 Top10、重复/耦合/坏抽象、README 可执行性（复用 G① 启动记录，不重复装依赖）与命名/错误处理/注释抽样；技术选型 / ADR / 跨系统边界不在本岗。

## 覆盖矩阵（本岗行）

| 任务域 | 覆盖状态 | 证据 / 说明 | 对应问题 |
|---|---|---|---|
| 代码质量 / 可维护性 | 降级（热点/体量完成，重复度与全量审查未做） | `evidence/d-structure-metrics.txt`、基线构建日志 | D-01 |
| 文档 / README 可执行性 | 完成 | `README.md:77` vs `.cargo/config.toml:17-24` | D-02 |

## 问题表

### D-01 核心文件体量过大且改动热点叠加（i18n 双份 3000+ 行、6 个月各 71 次提交）

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P2** / defect（可维护性：有替代路径，但 review/回归/冲突成本持续上升） |
| 位置 | `crates/tool/src/builtin/runtime/job.rs:1`（3498 行）、`crates/runtime/src/bridges/mod.rs:1`（3279 行）、`crates/server/src/http/server/sessions.rs:1`（3265 行）、`crates/config/src/lib.rs:1`（3135 行）、`web/src/i18n.ts:1`（3228 行，6 个月 71 次提交）、`web/src/i18n.en.ts:1`（3071 行，71 次）、`crates/cli/tests/cli/main.rs:1`（拆分前为单文件 4032 行，59 次）、`crates/cli/src/eval/eval_cmd.rs:1`（3111 行） |
| 复现步骤 | ① 行数：`(Get-Content <file>).Count`；② churn：`git log --since="6 months ago" --name-only --pretty=format: \| Group-Object \| Sort-Object Count -Descending`（见 `evidence/d-structure-metrics.txt`） |
| 证据 | `evidence/d-structure-metrics.txt` |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / node v22.23.2 | SQLite FTS5（bundled） | ff812105` |
| 影响 | 6 个月 churn Top12 中 `web/src/i18n.ts`、`web/src/i18n.en.ts` 各 71 次（并列第 4），`crates/cli/src/lib.rs` 61、`crates/cli/tests/cli/main.rs` 59 次（拆分前为单文件）；同时多个核心实现文件 >3000 行。单文件过大导致：review 看全难、合并冲突概率高、改一处需回归面大；i18n 双份 3000 行靠门禁脚本防漏，语义质量无法被脚本守住；`docs/contracts/cli.md`（104 次）/ `cli.zh.md`（83 次）也是高频同步文档 |
| 建议改法 | 先做**低风险**动作：① 为 `i18n.ts` / `i18n.en.ts` 按功能域拆文件并保留统一导出入口（不改运行行为）；② 对 `job.rs` / `bridges/mod.rs` / `sessions.rs` 建立「目录 README + 模块边界 + 拆分计划」，只在后续改动触达时顺手拆子模块；不一次性重写 |
| 成本 | L（1–3 人天：跨模块拆分 + 全量测试/契约回归；需 §12.2 重构授权后才实施） |
| 建议动作 | 暂不做一次性大拆分；先登记拆分计划，实施期获 §12.2 授权后按模块分批做（i18n 优先，风险最低） |
| 不修的后果 | 高频改动文件持续变大，子代理/人工改文案与核心逻辑时冲突和漏改概率上升；review 只能看局部，回归范围难收窄 |

### D-02 README 构建路径说明与 `.cargo/config.toml` 及实际可构建事实不一致

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P3** / defect（文档准确性 / 开发体验） |
| 位置 | `README.md:77`（「构建路径必须是 ASCII，且必须使用 MSVC 与 `--offline`。如果 checkout 路径含中文，先把 `CARGO_TARGET_DIR` 指到一个 ASCII 目录。」）对照 `.cargo/config.toml:17`（「the *target* directory at an ASCII path; the source tree may keep its name.」）与 `.cargo/config.toml:19-24`、`check.ps1:44-51` |
| 复现步骤 | 读 `README.md:70-80` 与 `.cargo/config.toml:1-30`；对照本次实际：仓库位于 `E:\GitHub\我的项目\H-Agent`（含中文），设置 `CARGO_TARGET_DIR=C:\h-agent-target\rust-target` 后 `cargo build --release --offline` exit 0 |
| 证据 | `evidence/baseline-rust-build.log`、`evidence/baseline-startup-help.log`（`README.md:77`、`.cargo/config.toml:17-24`） |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / cargo 1.100.1 | SQLite FTS5（bundled） | ff812105` |
| 影响 | README 同句既说「构建路径必须是 ASCII」又说「checkout 含中文时改 CARGO_TARGET_DIR」，前后矛盾；新成员可能误以为必须把仓库挪到纯 ASCII 路径，或不知道只需设 `CARGO_TARGET_DIR`（`.cargo/config.toml` 注释才是准确口径）。`check.ps1:44-51` 已自动兜底但 README 未说明 |
| 建议改法 | 把 `README.md:77` 改为：「源仓库路径可含中文，但 cargo target 目录必须是 ASCII；含中文 checkout 时设置 `CARGO_TARGET_DIR` 到 ASCII 路径（`check.ps1` 会自动设置）」；并补一句本机默认值说明（若使用暖缓存需显式指定） |
| 成本 | S（≤2 人时：文档一句话修正） |
| 建议动作 | 改（文档） |
| 不修的后果 | 新环境按 README 照做可能多走弯路，甚至误搬仓库路径；`CARGO_TARGET_DIR` 暖缓存与默认路径差异继续靠口口相传 |

## 结构与文档抽样观察（不立为问题）

- **热点/体量集中**：见 D-01；`docs/contracts/cli.md`（104 次）、`docs/planning/agent-gaps.md`（87）、`cli.zh.md`（83）、`api.md`（68）、`README.md`（65）是文档侧高频改动文件，契约双语文档靠 `check-translations` 守卫（当前有 A-01 失败，不重复报）。
- **重复代码/耦合度/坏抽象**：未做 AST/重复度工具扫描；抽样观察到 i18n 英中双份手工同步（D-01 已含），未发现需要立即上报的新坏抽象。
- **README 可执行性（复用 G①）**：`cargo build --release --offline` exit 0；`npm run build` exit 0；启动 `h-agent.exe --help` exit 0。README 未提及 `cargo fetch --offline` 已失败（`AGENTS.md:12` 有记），归 G-02 不重复报。
- **命名/错误处理/注释抽样**：Rust 文件命名 snake_case、Web 组件 PascalCase 与 AGENTS.md:48 一致（路由/脚本命名抽查未见异常）；错误处理可见 `Result` + `map_err`（如 `store.rs:387-389`），未见库代码新增 `unwrap()` 的明显实例（未全量扫描，归降级）。

## Top3

1. **D-01（P2）** 8 个文件行数 >3000（最大 `crates/cli/tests/cli/main.rs` 拆分前的单文件 4032 行），且 `i18n.ts`/`i18n.en.ts` 各 71 次改动位居热点前列。
2. **D-02（P3）** `README.md:77` 构建路径描述与 `.cargo/config.toml` 矛盾（只需 target 目录 ASCII）。
3. 架构门禁 `archcheck` exit 0（97.5s），分层规则有机器守卫；契约/链接/计数脚本均通过（除 A-01 已归 A）。

## 不建议做 + 原因

- 不建议直接大重构 `job.rs` / `bridges/mod.rs` / `sessions.rs`：成本 L 且需 §12.2 授权；先登记拆分计划，按改动触达渐进拆。
- 不建议在没有重复度工具的情况下凭印象列「重复代码」问题：无证据不立条。
- 不建议把 `docs/` 高频改动当作独立缺陷：契约文档高频同步是双语文档 + 频繁功能迭代的结果，已并入 D-01 观察，修复优先级低于可执行门禁（A-01/G-01）。

## 不适用 + 原因

- 技术选型 / ADR / 跨系统边界：Tech Lead 划线明确不在本岗，属本次盲区（未设系统架构师）。
- 依赖治理（过时/体积/许可证）：归 G。

## 执行记录

- 执行文件行数统计与 `git log --since="6 months ago"` churn 统计并落盘 `evidence/d-structure-metrics.txt`；读 `README.md:70-80`、`.cargo/config.toml`、`AGENTS.md`；复用 G① 启动记录（不重复装依赖）；抽样读 `crates/session/src/log/store.rs` 等命名/错误处理样式。

## 剩余风险

- 未做全量重复度/复杂度/类型完备性扫描；`unwrap()` 全量扫描未做。
- 行数/churn 仅反映体量与改动频率，不等同缺陷密度。

## 未覆盖清单

- AST 重复度 / 圈复杂度 / 依赖图工具扫描、全量 `unwrap()` 扫描、全量注释过期核对、模块间耦合度实测、架构 ADR 审查。

## 移交清单

| 发现 | 移交岗位 | 说明 |
|---|---|---|
| `tests/ws/Cargo.toml:17` 未使用依赖警告 | G | 由 G-03 归口 |
| `docs/contracts/api.zh.md:883` 译文不一致 | A | 由 A-01 归口 |
| `AGENTS.md:12` 离线依赖不可重装 | G | 由 G-02 归口 |

## 任务状态表（R12）

| 编号 | 任务项 | 状态 | 证据 / 原因 |
|---|---|---|---|
| ① | 热点文件 Top10（git 6 个月 churn + 最大文件） | 完成 | `evidence/d-structure-metrics.txt`（行数 Top + churn Top12） |
| ② | 重复代码、耦合度、坏抽象 | 降级 | 无重复度/复杂度工具；仅抽样观察（i18n 双份已并入 D-01） |
| ③ | README 可执行性（复用 G① 启动记录） | 完成 | 对照 README 与实际启动/构建记录；发现 D-02；未重复装依赖 |
| ④ | 命名、类型完备性、错误处理、死代码、注释 | 降级 | 抽样核对命名与错误处理样式；未全量扫描 unwrap / 死代码 |