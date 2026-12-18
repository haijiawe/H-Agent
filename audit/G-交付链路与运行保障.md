# G · 交付链路与运行保障

> 落盘根：`E:\GitHub\我的项目\H-Agent\audit` ｜ 画像：`audit/00-项目画像.md`（含 R0 基线与门禁结论） ｜ 提交：`ff812105`

## 范围一句话

核对启动复现、CI/lint/环境变量、依赖与供应链完整性、可观测性与云成本适用性、兼容性/SEO 静态项，以及上线门槛存在性（备份/回滚/配置分离/seed）。

## 覆盖矩阵（本岗行）

| 任务域 | 覆盖状态 | 证据 / 说明 | 对应问题 |
|---|---|---|---|
| 工程化 / CI / 部署 / IaC | 完成（静态 + 基线） | `.github/workflows/{ci,release,bench}.yml`、`docs/ops/*`；CI 必红点见 G-01、A-01 | G-01、G-02、G-04 |
| 依赖（过时 / 体积 / 许可证） | 降级 | 供应链完整性核心项已核；无过期/许可证/体积自动审计，仅人工清单 | G-02、G-03 |
| 云成本 / 账单 / 资源利用率 | 完成（判定不适用） | 本地优先单机应用，无云 IaaS/SaaS 资源与账单；不凭空给数字 | — |
| 可观测性 / 埋点上报链路 | 降级 | 未探测到错误上报/埋点 SDK；无事件清单 → 埋点链路未审（H 未派） | — |
| 兼容性 / 开发体验 | 完成（静态） / 降级（多浏览器未实测） | `web/index.html` 有 charset/viewport/no-referrer；Node 版本声明偏离见 G-04 | G-04 |
| 上线门槛存在性（⑥） | 完成（只核存在性） | 备份/回滚/配置分离「未找到」；seed 仅临时 workspace | G-05 |

## 问题表

### G-01 `cargo fmt --all -- --check` 在 HEAD 失败，CI `lint` job 必红

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P1** / defect（R3：契约/门禁失败，主干 CI 直接红） |
| 位置 | `crates/cli/src/collaboration/team_cmd.rs:260,1033`、`crates/subagent/src/receipt.rs:129,220,231`、`crates/subagent/tests/fork.rs:496`、`crates/subagent/tests/structured.rs:468`；CI 门禁 `.github/workflows/ci.yml:305-306` |
| 复现步骤 | `cd E:\GitHub\我的项目\H-Agent && cargo fmt --all -- --check` |
| 证据 | `evidence/baseline-fmt.log`、`evidence/verify-G-01-repro.log` |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / cargo 1.100.1 | SQLite FTS5（bundled） | ff812105` |
| 影响 | 4 个文件 7 处 rustfmt diff；`cargo fmt --all -- --check` exit 1；`ci.yml` 的 `lint` job 必失败；`check.ps1` 第一步 fmt 也会失败。均为近期子代理交接功能提交引入的格式漂移 |
| 建议改法 | 在对应文件运行 `cargo fmt --all`（仅格式重排，不改逻辑），确认 diff 后重跑 `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets --offline -- -D warnings` |
| 成本 | S（≤2 人时：格式化 4 个文件并跑 lint） |
| 建议动作 | 改；优先与 A-01 同批，先恢复 CI 绿灯 |
| 不修的后果 | 主干 CI `lint` job 持续失败；任何后续提交都会被格式噪音覆盖，review 无法区分真实改动与格式化 diff |

### G-02 离线依赖不可重装：`cargo fetch --offline` exit 101（缺 `nix v0.31.3`），换机/清缓存后构建失败

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P2** / defect（可复现性 / 交付风险：现有缓存下构建可用，但依赖无法重新获取） |
| 位置 | `Makefile:18,21`（构建/测试全部 `--offline`）、`AGENTS.md:12`（已记录本机 `cargo fetch --offline` 失败）；仓库根 `Cargo.lock` |
| 复现步骤 | `cargo fetch --offline`（当前机器、现有 cargo 缓存/离线配置下） |
| 证据 | `evidence/baseline-cargo-fetch-offline.log`（exit 101，`failed to download nix v0.31.3`，0.4s）；`AGENTS.md:12` |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / cargo 1.100.1 | SQLite FTS5（bundled） | ff812105` |
| 影响 | 本机已有 cargo 缓存时 build/test 均能跑；但一旦缓存被清、换新机器或 CI 首次拉取依赖，`--offline` 命令无法下载缺失 crate（`nix v0.31.3`），门禁与发布构建无法复现；`check.ps1` / `Makefile` 均默认 `--offline` |
| 建议改法 | 明确依赖获取路径：① 首次联网 `cargo fetch`（生成/补齐缓存）或启用 `cargo vendor` 并把 vendor 说明写入 `README`/`AGENTS.md`；② 在 `Makefile` 增加不使用 `--offline` 的安装目标（如 `make deps`）或在 README 写清前置步骤；③ 把 `nix v0.31.3` 缺失原因核实（lockfile 与缓存不一致/平台差异） |
| 成本 | M（半人天：补 vendor/获取步骤并验证一次干净缓存构建） |
| 建议动作 | 改（文档 + 脚本/依赖快照补齐），并在干净 `CARGO_HOME` 验证可安装 |
| 不修的后果 | 新环境 / CI 首次构建失败，只能依赖某台机器的暖缓存；发布与回归无法在干净环境复现 |

### G-03 `tests/ws` 声明未使用依赖 `h-agent-server`，每次构建产生 warning

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P3** / defect（构建噪音 / 清单卫生） |
| 位置 | `tests/ws/Cargo.toml:17` |
| 复现步骤 | `cargo build --release --offline`（基线与 `cargo test --workspace --offline` 均出现同一警告） |
| 证据 | `evidence/baseline-rust-build.log`、`evidence/baseline-rust-test.log` |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / cargo 1.100.1 | SQLite FTS5（bundled） | ff812105` |
| 影响 | Rust `unused_dependencies` 警告持续污染构建与测试输出；误导依赖梳理 |
| 建议改法 | 确认 `tests/ws` 是否真的不用 `h-agent-server`；不用则从 `[dev-dependencies]`/`[dependencies]` 移除并重跑 `cargo test -p` 相关目标 |
| 成本 | S（≤2 人时：删依赖并跑一次构建） |
| 建议动作 | 改（需先确认依赖清单变更可接受，按 AGENTS.md §4「先问再做」） |
| 不修的后果 | 构建日志长期带警告，真正的新警告被淹没 |

### G-04 Node 版本声明（`>=26.14.0`）与实际验证环境（v22.23.2 全过）不一致

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P3** / defect（兼容性声明过严 / 文档一致性） |
| 位置 | `web/package.json:7`（`engines.node >=26.14.0`）、`README.md:74`、`.github/workflows/ci.yml` web job（Node 26.14.0）；对照本机实际 `node v22.23.2` |
| 复现步骤 | 在 `web/` 下用 node v22.23.2 执行 `npm run typecheck`、`npm test`、`npm run build`、`npm run budget` |
| 证据 | `evidence/baseline-web-typecheck.log`、`evidence/baseline-web-test.log`（154 文件 / 1549 passed）、`evidence/baseline-web-build.log`、`evidence/baseline-web-budget.log` |
| 环境 | `[env] 本地（Windows） | node v22.23.2 / npm 10.9.8 | — | ff812105` |
| 影响 | 声明要求 Node ≥26.14.0，但本机 Node 22 下 Web 全部门禁通过；使用 Node 22 的贡献者会看到 `EBADENGINE` 警告（`engine-strict=false` 时仍可跑），声明与实测能力不一致 |
| 建议改法 | 二选一并写进 README：① 若实际最低支持 Node 22，则把 `engines` 放宽到实测下限并调整 README/CI 说明；② 若必须 Node 26，写明原因并在 `check.ps1` 启动时做版本提示（不阻断既有 Node 22 通过的事实） |
| 成本 | S（≤2 人时：改声明并验证一次） |
| 建议动作 | 改（改清单需确认） |
| 不修的后果 | 新成员环境报错或误以为构建坏了；CI 与本地版本口径长期漂移 |

### G-05 上线门槛存在性：回滚步骤 / 备份配置与记录「未找到」

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P3** / defect（存在性缺失；按 G⑥ 口径不得升 P0） |
| 位置 | `docs/ops/release.md`（全 7 个 `docs/ops` 文件检索 `备份/回滚/rollback/RUNBOOK/backup/staging/.env` 无命中）；根目录无 `.env*` |
| 复现步骤 | ① 读 `docs/ops/release.md` 查回滚/备份/RUNBOOK 步骤；② 查仓库有无 `.env*`、备份脚本或最近备份记录 |
| 证据 | `evidence/g-release-gate-existence.txt`（docs/ops 文件列表、release.md 命中 `(no hit)`、根目录 `.env*` 空）；`docs/ops/release.md` |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / node v22.23.2 | SQLite FTS5（bundled） | ff812105` |
| 影响 | 只核「有没有」：**备份配置/脚本 + 最近备份记录 = 未找到·可能不在代码库**；**发布回滚步骤（RUNBOOK / deploy 脚本 / README）= 未找到**（release.md 仅说明升级即下载新二进制、三平台原生构建 + SHA256SUMS，且不发 windows-arm64/linux-arm64/darwin-amd64、无安装器/自更新/签名公证）；**dev/staging/prod 配置分开 = 未找到**（无 `.env*`，单机 config.json）；**seed/演示数据**仅在临时 workspace（`docs/contracts/cli.md:1304`），看不到打到生产的路径 |
| 建议改法 | 在 `docs/ops/release.md` 增加最小「回滚步骤」小节（下载上一版本二进制 + 校验 SHA256 + 数据目录回退注意）与「数据备份建议」；说明单机本地应用无需 dev/staging/prod 分离但需备份数据目录 `sessions/` |
| 成本 | S（≤2 人时：文档补齐） |
| 建议动作 | 改（文档）；不评价策略好坏，仅补「有没有」 |
| 不修的后果 | 发布后出问题没有书面回滚步骤可照做；用户升级前不知道数据目录如何备份 |

## 供应链完整性核对（G③）

| 项 | 结论 | 证据 |
|---|---|---|
| lockfile 是否入库 | 有：`Cargo.lock`、`apps/desktop/Cargo.lock`、`web/package-lock.json` 均被 git 跟踪 | `git ls-files` 输出 |
| lockfile 与清单一致 | `npm ls --depth=0` 一致（15 个依赖齐）；Cargo 离线构建成功；未见手改痕迹 | `baseline-web-build.log` / 本机 `npm ls` |
| `postinstall` / `prepare` 脚本 | 根 `web/package.json` 无 `postinstall`/`prepare`；仅 `fsevents`（optional/dev，macOS）带 `hasInstallScript: true`（执行风险归 F） | `web/package.json`、基线与依赖检查记录 |
| 包名仿冒 | 15 个依赖均为常见包名（react/react-dom/vite/vitest/monaco 等），未见差一字符仿冒 | `web/package.json` |
| SBOM / 依赖快照 | **未找到** SBOM 文件 | 根目录与 `docs/` 检索 |
| 过时 / 大体积 / 许可证 | **降级**：无 `cargo outdated` / `license-checker` 输出，未逐包判定 | — |

## CI / 环境变量 / 可观测 / 兼容性记录

- **CI（静态）**：`.github/workflows/ci.yml` 分 `lint`（fmt:305-306、clippy:308-309）、`markdown`（check-links + check-translations:162-163）、`test`（archcheck + `cargo test --workspace`，矩阵 ubuntu/windows/macos，toolchain 1.100.1）、`web`（Node 26.14.0，audit:i18n/light、tsc、vitest、build、budget）、`browser`（windows，build web + `cargo build -p h-agent-cli` + `node tests/browser/check.mjs --binary target\debug\h-agent.exe`）。当前 HEAD 的 `lint` 与 `markdown` 两个 job 会因 G-01 / A-01 必红。
- **环境变量**：仓库无 `.env*`、无 `.env.example`；应用配置来自本机 config.json（本地优先），未见基于 env 的必需配置引用；不判缺失 `.env.example`。
- **可观测**：未探测到错误上报 SDK / 埋点上报 SDK；无埋点事件清单 → 埋点上报链路「未审·缺事件清单」；Web 错误边界是否存在未核对（未覆盖清单）。
- **兼容性/SEO（G⑤）**：本地单机 Web 控制台非公网站点 → SEO（robots/sitemap）**不适用**；静态核查 `web/index.html`：`lang="zh-CN"`、`meta viewport width=device-width, initial-scale=1.0`、`meta referrer no-referrer` 存在；真实多浏览器渲染未实测。
- **云成本（G④）**：本地优先单机应用，无云 IaaS/SaaS/AI 平台资源与账单可供估算 → **不适用 + 原因**；不凭空给数字。

## Top3

1. **G-01（P1）** `cargo fmt --all -- --check` 失败（4 文件 7 处），CI `lint` 必红。
2. **G-02（P2）** `cargo fetch --offline` exit 101（缺 `nix v0.31.3`），依赖只能吃暖缓存，换机/清缓存后装不上。
3. **G-04（P3）** Node `>=26.14.0` 声明与 Node 22 实测全过不一致；另有 G-03 未使用依赖警告与 G-05 回滚/备份未找到。

## 不建议做 + 原因

- 不建议把 `--offline` 简单删掉当作依赖修复：需同时确认离线/可复现策略，给出 vendor 或明确 deps 获取步骤。
- 不建议为 G-05 编写复杂备份系统：本项目本地单机，文档补最小回滚/备份说明即可。
- 不建议在审计期修改 `.github/workflows/*` 或依赖清单：AGENTS.md §4 要求先问再做。

## 不适用 + 原因

- 云成本账单 / rightsizing / 闲置云资源：无云资源。
- 告警阈值 / SLO 合理性：G 划线明确不评价。
- SEO 元数据完整性：本地单机应用非公网站点。

## 执行记录

- 读画像 / 基线，复用启动记录并补本地实启探针（`live-auth-probe.txt`）；读 `.github/workflows/ci.yml`、`release.yml`、`docs/ops/release.md`、`web/package.json`、`AGENTS.md`；核对 lockfile 跟踪、`npm ls --depth=0`、依赖脚本；检索 `.env*` 与 RUNBOOK/备份关键词并存证（`g-release-gate-existence.txt`）；复测 `cargo fetch --offline`（`baseline-cargo-fetch-offline.log`）。

## 剩余风险

- CI 实跑结果未观察到（仅静态判断当前 HEAD 必红）；release workflow 未触发验证。
- 依赖过期/许可证/漏洞未用工具扫描（许可证与过时属降级，漏洞归 F）。
- 错误边界与前端错误上报未核对。

## 未覆盖清单

- SBOM、依赖过期/许可证逐包核对、多浏览器渲染、CI 远端实际运行日志、release 产物签名/平台覆盖实测、Web 错误边界与上报 SDK 细查。

## 移交清单

| 发现 | 移交岗位 | 说明 |
|---|---|---|
| `docs/contracts/api.zh.md:883` 译文不一致导致 `markdown` job 红 | A | 已由 A-01 归口；G 仅在 CI 视角引用，不另报 |
| `fsevents` optional install script / 依赖漏洞 SCA / 密钥扫描 | F | 已由 F 报告记录（或无问题），G 不重复 |
| 默认并行 `cargo test --workspace` 失败 | E | 由 E-01 归口 |

## 任务状态表（R12）

| 编号 | 任务项 | 状态 | 证据 / 原因 |
|---|---|---|---|
| ① | 启动复现（复用基线，只记异常/警告/慢步骤） | 完成 | `--help` exit 0；本地实启 `/healthz` 200 与鉴权探针记录（`live-auth-probe.txt`、`live-server.err`）；异常：sandbox 跳过 >5000 条目的 npm 目录读授权提示 |
| ② | CI 配置、lint、环境变量、部署配置、IaC | 完成 | 静态核对 `ci.yml`/`release.yml`/`docs/ops`；无 `.env*`；发现 G-01、G-04、G-05 |
| ③ | 依赖清单 + 供应链完整性 | 降级 | lockfile/SBOM/脚本/仿冒检查完成；过时/体积/许可证无工具未逐包核对，供应链发现 G-02、G-03 |
| ④ | 可观测 + 埋点上报链路 + 云成本估算 | 降级 | 云成本不适用（本地单机）；无错误上报/埋点 SDK、无事件清单 → 链路未审；错误边界未核对 |
| ⑤ | 兼容性/SEO 适用性 + 静态核查 | 完成 | `index.html` 静态项通过；SEO 不适用；多浏览器标未实测 |
| ⑥ | 上线门槛存在性（备份/回滚/配置分离/seed） | 完成 | 逐项核出「未找到」并落证 `g-release-gate-existence.txt`；G-05（不升 P0） |