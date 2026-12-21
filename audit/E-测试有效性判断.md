# E · 测试有效性判断

> 落盘根：`E:\GitHub\我的项目\H-Agent\audit` ｜ 画像：`audit/00-项目画像.md`（引用 R0 基线，不重跑已跑项） ｜ 提交：`ff812105`

## 范围一句话

以 Test Engineer 视角引用 R0 基线，评估测试可执行性、覆盖率读数与关键路径缺口、抽样 5 个关键用例验质量，并产出回归清单；不重复报 A 已报的功能缺陷。

## 覆盖矩阵（本岗行）

| 任务域 | 覆盖状态 | 证据 / 说明 | 对应问题 |
|---|---|---|---|
| 测试覆盖 / 测试质量 | 降级（覆盖率读数缺失） / 完成（抽样 5 例） | 基线：Rust 3318 passed / 13 ignored；web 1549 passed；无覆盖率工具 | E-01 |
| 视觉 / 可访问性 / 性能 / 契约测试存在性 | 完成（存在性核对） | 见下「测试类型存在性」表 | — |

## 问题表

### E-01 默认并行 `cargo test --workspace --offline` 在本机编译失败，而本地门禁脚本未按 `AGENTS.md:15` 使用 `-j 1`

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P2** / defect（测试可执行性 / 开发体验：有替代路径 `-j 1`，但默认全量测试命令会红） |
| 位置 | `Makefile:21`（`cargo test --offline` 未带 `-j 1`）、`check.ps1:109`（`cargo test --workspace --offline` 未带 `-j 1`）；对照 `AGENTS.md:15`「全量测试：`cargo test --offline -j 1`」 |
| 复现步骤 | 设置 `CARGO_TARGET_DIR=C:\h-agent-target\rust-target` 后执行 `cargo test --workspace --offline`；再执行 `cargo test --workspace --offline -j 1` |
| 证据 | `evidence/baseline-rust-test.log`、`evidence/baseline-rust-test.status`（exit 101, 50.4s）、`evidence/baseline-rust-test-j1.log/.status/.summary`（exit 0, 362.5s，183 suites / 3318 passed / 0 failed / 13 ignored） |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / cargo 1.100.1 | SQLite FTS5（bundled） | ff812105` |
| 影响 | 默认并行全量测试编译报错：`only metadata stub found for rlib dependency test`（`crates/tool/src/builtin/office/fmt.rs:1309`）与 `E0463 can't find crate for h_agent_server`（`crates/server/tests/compaction_race.rs:6`）；按仓库自带 `Makefile` / `check.ps1` 跑全量测试会失败，CI Linux 矩阵是否同样失败未验证；根因未完全隔离（疑似共享 target 目录并行编译竞争/stale metadata，需在干净 target 复现确认） |
| 建议改法 | 先将 `Makefile` / `check.ps1` 的全量测试命令与 `AGENTS.md:15` 对齐（加 `-j 1` 或显式说明）；随后在干净 `CARGO_TARGET_DIR` 复现默认并行失败并定位根因（或把 `-j 1` 作为文档化约束并说明原因） |
| 成本 | S（≤2 人时：改两处脚本并补一次干净目录复现记录） |
| 建议动作 | 改；修完重跑 `cargo test --workspace --offline -j 1` 与默认并行各一次 |
| 不修的后果 | 本地标准门禁 `check.ps1` / `make check` 在 test 步稳定失败，团队被迫手动绕过或误以为测试本身坏了；新机器 / 新环境遇到同样编译错误时无文档可循 |

## 测试类型存在性核对

| 类型 | 是否存在 | 证据 / 说明 |
|---|---|---|
| 单元/集成测试 | 有 | Rust 183 suites / 3318 passed / 13 ignored（`-j 1`）；web 154 文件 / 1549 tests |
| 契约/一致性测试 | 有 | `tests/conformance/` 109 文件、`tests/golden/` 22、`tests/ruler/` 8；`cargo test -p h-agent-core --test contract` 4 passed（基线） |
| 性能测试 | 有 | `tools/bench`、`scripts/bench/baseline.json`、`docs/ops/perf.md`；本次未运行 perf gate |
| 浏览器/截图门禁 | 有（本次未跑） | `tests/browser/check.mjs`（真实 Chrome/Edge，`check.ps1 -Browser` opt-in）；仅语法检查 exit 0（`baseline-browser-syntax.log`） |
| 视觉回归 | 部分 | 浏览器门禁带截图/布局检查能力，但未见像素级基线对比；需浏览器实测确认 |
| 可访问性测试 | 部分 | `npm run audit:light`（静态 CSS 对比度/硬编码色，exit 0: lowContrast [] / hardcodedCount 0）+ 浏览器门禁存在聚焦/布局断言；无 axe 等专门 a11y 套件 |
| 覆盖率 | **无工具/无读数** | 未探测到 `llvm-cov` / `tarpaulin` / c8 等脚本或配置 → 覆盖率读数缺失（降级，不编造百分比） |

## 抽样 5 个关键用例（E③）

| # | 用例位置 | 断言 / mock / sleep 判定 | 质量结论 |
|---|---|---|---|
| 1 | `crates/subagent/src/tools.rs:157` `the_read_only_set_is_a_subset_of_what_the_process_can_build` | 校验 `READ_ONLY` 是真实可构建工具集合子集；无 mock、无 sleep | 好：防只读预设写错工具名 |
| 2 | `crates/subagent/src/tools.rs:169` `the_read_only_set_contains_no_writing_or_executing_tool` | 遍历禁止的写/执行工具名逐个断言不在只读集合；无 mock | 好：把「只读」变成可判定机器规则 |
| 3 | `crates/subagent/src/tools.rs:190` `read_only_and_empty_resolve_to_the_same_list` | 断言空串与 `"read-only"` 解析结果一致 | 好：锁住默认值语义 |
| 4 | `crates/tool/src/safety/policy.rs:1239` 一带（read-only 策略测试） | 断言 `read_only.decide("worktree"/"shell") == Decision::Deny`，另有默认拒绝 / 规则合并 / 升级不绕过 deny 等用例（`policy.rs:889-1279` 多处） | 好：用真实策略表而非 mock，覆盖安全边界 |
| 5 | `crates/cli/tests/cli.rs:246,501`（WouldBlock 重试 5ms、等 web 端口 50ms 轮询）+ 全仓 `sleep(` 扫描 104 处 | 多为带 deadline 的轮询等待（如 `crates/server/tests/control_route.rs:516` 2ms 等 bind、`kernel_behavior.rs:577` 10ms 轮询）；未见裸 sleep 断言 | 可接受但需注意：轮询多，慢机/抖动时可能增加耗时或偶发超时，建议保留 deadline 并关注 flaky |

- 抽样规则（R9）：按「安全边界 / 子代理工具白名单 / 契约测试 / 含等待逻辑的集成测试」各取代表，共 5 例；未做全量测试逐条审阅。
- 既有 13 个 ignored 测试未逐条核对原因（未覆盖清单）。

## 关键路径缺口清单（E②）

1. **无覆盖率读数**：无法量化核心 crate（`agent`/`runtime`/`server`/`subagent`/`session`）行/分支覆盖，缺口优先级只能靠代码抽查。
2. **浏览器门禁未在本次 CI/本地执行**：真实 Chrome/Edge 的布局/焦点/窄屏检查本次未跑，五态视觉无实测。
3. **E-01 并行构建问题**：默认并行测试命令不可用，CI 矩阵若同为默认并行是否红未核实。
4. **网络失败 / 断线重连 / 并发竞态**：A ② 只做到鉴权与非法输入；未见断网注入、SSE 重连、后台 worker 中断续跑的专门测试（是否已有未全量确认）。
5. **依赖漏洞审计**：无 SCA 门禁（F 归口）。

## 回归清单（E④）

| 改动模块 | 需要重测的流程 / 套件 |
|---|---|
| `crates/subagent/`（tools/brief/回执/fork） | `cargo test -p h-agent-subagent`；`crates/server/tests/control_route.rs`；构建台新建子代理+续写回执浏览器流程 |
| `crates/server/`（HTTP/静态/鉴权） | `crates/server` 全部 tests；`/healthz` 200、无 token 401、缺协议头 400、协议 999 400、有效 GET 200；`tests/ws` 会话脚本 |
| `crates/core/` 事件/契约 | `cargo test -p h-agent-core --test contract`、`node scripts/checks/check-doc-counts.cjs`、`node scripts/checks/check-protocol.cjs`、`node scripts/checks/check-translations.cjs` |
| `docs/contracts/` 原文/译文 | `check-links`、`check-translations`、`check-doc-counts` |
| `web/` | `npm run audit:i18n && npm run audit:light`、`npm run typecheck`、`npm test`、`npm run build`、`npm run budget`；（实施 UI 改动的批次）`check.ps1 -Browser` 或 `node tests/browser/check.mjs` |
| 构建脚本 `Makefile` / `check.ps1` | 全量 `check.ps1`（或 `make check`）+ `-j 1` 全量测试 |

## Top3

1. **E-01（P2）** 默认并行 `cargo test --workspace --offline` 编译失败（exit 101），`-j 1` 才通过（3318 passed），而 `Makefile:21` / `check.ps1:109` 未带 `-j 1`。
2. 测试总量充足（Rust 3318 + web 1549 全过），契约/一致性/性能/浏览器门禁均存在；但覆盖率工具缺失，覆盖率读数降级。
3. 抽样 5 个关键用例断言真实、无 mock 被测对象、无裸 sleep 断言；等待多为带 deadline 轮询，需关注慢机抖动。

## 不建议做 + 原因

- 不建议在没有覆盖率工具的情况下用「行数/用例数」估算覆盖率：R5 诚实，无读数即写缺失。
- 不建议为补覆盖率盲目堆测试：先修 E-01 的可执行性问题并补浏览器门禁记录。

## 不适用 + 原因

- QA 流程治理（缺陷分级流程、发布审批流程）：本岗取 Test Engineer 视角，不取 QA 治理视角。
- 移动端真机测试：无移动端 App。

## 执行记录

- 引用 R0 基线（未重跑已跑项）；读取 `tools.rs`、`policy.rs`、`cli.rs` 相关测试与 `sleep(` 扫描结果；核对 `tests/browser/check.mjs` 与 `tools/bench` 存在性；整理回归清单。日志全部沿用 `audit/evidence/baseline-*`。

## 剩余风险

- 覆盖缺口可能集中在未量化的模块；`ignored` 13 条原因未逐条看。
- E-01 根因未隔离，若为工具链/缓存瞬时问题，换机可能不复现但 `check.ps1` 仍与 `AGENTS.md` 不一致。

## 未覆盖清单

- 全量测试逐条质量审阅（仅抽样 5 例）；覆盖率测量；浏览器门禁实跑；性能门禁实跑；13 个 ignored 测试原因；CI Linux/Windows 实际执行结果（本次未触发 CI）。

## 移交清单

| 发现 | 移交岗位 | 说明 |
|---|---|---|
| `tests/ws/Cargo.toml:17` 未使用依赖警告 | G | 由 G-03 归口 |
| `cargo fetch --offline` 失败 / 依赖不可重装 | G | 由 G-02 归口 |
| 浏览器门禁截图/五态未实测 | B / 主代理盲区 | B 报告已标降级/未做 |
| 依赖漏洞审计无工具 | F | F④ 降级 |

## 任务状态表（R12）

| 编号 | 任务项 | 状态 | 证据 / 原因 |
|---|---|---|---|
| ① | 引用 R0 基线结果，只补跑超时项 | 完成 | 基线无「超时·未完成」项；全部引用 `evidence/baseline-*`，未重跑 |
| ② | 覆盖率读数 + 关键路径缺口 + 四类测试存在性 | 降级 | 四类测试存在性已核对；覆盖率无工具/无读数，标降级 |
| ③ | 抽样 5 个关键用例验质量 | 完成 | 见上表 5 例（`tools.rs` / `policy.rs` / `cli.rs`） |
| ④ | 回归清单 | 完成 | 见上表 |