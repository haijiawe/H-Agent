# A · 服务端正确性守门

> 落盘根：`E:\GitHub\我的项目\H-Agent\audit` ｜ 画像：`audit/00-项目画像.md`（含 R0 基线与门禁结论，本节不重写现状） ｜ 提交：`ff812105`
> 预期值来源标注：`现有实现` / `AGENTS.md` / `常识推断`（未提供 PRD 与需求基线）

## 范围一句话

以服务端 HTTP API、会话/子代理核心流程与契约为主，做核心流程走查、三类异常分支、业务规则对照（≤8 条）、异步任务清单与 API 契约抽查。

## 覆盖矩阵（本岗行）

| 任务域 | 覆盖状态 | 证据 / 说明 | 对应问题 |
|---|---|---|---|
| 产品流程 / 功能完整性 | 降级 | 实测启动、`/healthz`、鉴权 401、有效鉴权 GET `/api/sessions` 200；未走模型对话/工具执行/流式 SSE（无模型 key，避免消耗 token） | — |
| 业务规则正确性 | 完成（静态抽样 6 条 + live 2 条） | 见下表；1 条不符 → A-01 | A-01 |
| 数据一致性 | 降级 | 会话日志 append-only 静态核对（`crates/session/src/log/store.rs:277-281`）；未做并发一致性实测 | — |
| 数据迁移与兼容 | 降级 | 契约版本/协议头实测（有效、缺失、`999` 三种）；未审 SQLite schema 迁移 | — |
| API / 契约 | 完成（错误码 live） / 降级（超时重试降级静态） | `evidence/live-auth-probe.txt`；`evidence/baseline-check-protocol.log`；译文一致性失败 → A-01 | A-01 |
| 异步任务 | 降级 | 静态清单：子代理后台 worker/回执、team worker、workflow、SSE stream；未逐状态机实测 | — |

## 问题表

### A-01 契约译文示例 JSON 被翻译，`check-translations` 失败、CI 文档门禁必红

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P1** / defect（R3：主要功能受阻 → 契约门禁直接失败；CI `markdown` job 必红） |
| 位置 | `docs/contracts/api.zh.md:883`（第 24 个代码块，对应原文 `docs/contracts/api.md:1031`） |
| 复现步骤 | `cd E:\GitHub\我的项目\H-Agent && node scripts/checks/check-translations.cjs` |
| 证据 | `evidence/baseline-check-translations.log`、`evidence/verify-A-01-repro.log`、`evidence/translation-mismatch-block24.txt`、`evidence/translation-mismatch-list.txt` |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / node v22.23.2 npm 10.9.8 | SQLite FTS5（bundled） | ff812105` |
| 影响 | 契约原文与译文不一致；`check-translations.cjs` exit 1（「api.md ↔ api.zh.md: 第 24 个代码块不一致：原文 995 bytes，译文 925 bytes，首行均为 `200 OK`」）；`ci.yml:162-163` 的 `markdown` job 与 `check.ps1` 门禁直接失败，合并/发布受阻 |
| 建议改法 | 将 `api.zh.md:883` 起的 JSON 示例内的字符串值恢复为与 `api.md:1031` 完全相同（示例中的 `answer/note/tried/open/next` 等字段值属代码字面量，不应翻译）；只保留说明文字翻译 |
| 成本 | S（≤2 人时：单代码块文本对齐并重跑脚本） |
| 建议动作 | 改；并重跑 `node scripts/checks/check-translations.cjs` 直到 exit 0 |
| 不修的后果 | CI `markdown` job 持续红色，所有 PR / 推送无法通过必需检查；中英契约示例分叉，读中文文档的调用方会照抄出无法匹配的示例 |

## 业务规则对照（A③，≤8 条）

| # | 规则（预期） | 预期来源 | 实际 | 结论 |
|---|---|---|---|---|
| 1 | 会话日志只追加、不重写 | `AGENTS.md:47` | 打开为 `read+append+create`（`crates/session/src/log/store.rs:277-281`）；异常恢复会截断到末尾不完整记录（`store.rs:268-271`） | 符合（恢复截断属修复语义，未发现重写已确认事件） |
| 2 | 所有 `/api*` 先鉴权再校验协议，单一路由表不可绕过 | 现有实现（`crates/server/src/http/server/runtime.rs:224-248`） | no token 401；wrong token 401；valid token 缺协议头 400 `protocol_required`；协议 999 400 `protocol_unsupported`；valid + 协议头 200 | 符合（live 实测） |
| 3 | 未知路由也先鉴权（不暴露路由存在性） | 现有实现 | `GET /api/does-not-exist` 无 token → 401 | 符合（live） |
| 4 | 静态资源拒绝路径穿越 | 现有实现（`static_assets.rs:6-39`） | `GET /../../Cargo.toml`（`--path-as-is`）→ 200 仅返回 `index.html`（2074 bytes），未返回 `Cargo.toml` | 符合 |
| 5 | 契约原文与 `.zh.md` 代码块一致 | `AGENTS.md:40,64` | `check-translations.cjs` exit 1（第 24 块不一致） | **不符 → A-01** |
| 6 | 本地 HTML 响应带点击劫持/嗅探防护 | 现有实现（`static_assets.rs:136-148`） | 响应头含 `X-Frame-Options: DENY`、`X-Content-Type-Options: nosniff`、CSP `frame-ancestors 'none'; base-uri 'self'; object-src 'none'`（`nosniff` 重复 2 次，仅记录） | 符合 |

## 异常分支记录（A②）

| 分支 | 构造方式 | 结果 |
|---|---|---|
| 鉴权失败 | live：`GET /api/sessions` 无 token / 错 Bearer | 均 401 `{"error":{"code":"unauthorized","message":"missing or invalid token"}}`（`evidence/live-auth-probe.txt`） |
| 非法输入 | live：有效 token 缺 `X-H-Agent-Protocol` → 400 `protocol_required`；`X-H-Agent-Protocol: 999` → 400 `protocol_unsupported`（`details.version: 1`） | 符合错误码契约 |
| 网络失败 | 本次未对运行中服务注入断网/超时；仅静态确认 `authorize` 失败统一 401（`runtime.rs:360-395`），SSE/stream 路由支持 501 in-process 降级（`runtime.rs:249-263`） | **无法构造·降级**（不写为已测） |

## 异步任务与外调依赖清单（A④，静态）

- 子代理：后台 worker / 回执（`crates/subagent/`）；team worker 与任务板（`crates/team/`）；workflow/run（`crates/run/`）。
- 流式通道：`/api/sessions/<id>/stream`、`/terminal` 在 socket 上执行、in-process 返回 501（`runtime.rs:249-263`）。
- 外调：模型 provider（本次用 `--model audit-stub` 只启动服务，未实际调用）；MCP / 网络工具未触发。
- 未逐状态机走查 → 标降级（未覆盖清单）。

## Top3

1. **A-01（P1）** 契约译文示例被翻译，`check-translations` 与 CI `markdown` job 必红（`docs/contracts/api.zh.md:883`）。
2. 已核对 6 条核心规则中 5 条符合，鉴权→协议顺序与 401/400/200 在 live 探针中与契约一致（`evidence/live-auth-probe.txt`）。
3. 未发现路径穿越泄漏；`/healthz`、静态资源公开、CSP 缺口由 F 归口（见移交清单）。

## 不建议做 + 原因

- 不建议为了过 `check-translations` 放宽脚本或忽略示例代码块：示例即契约，放宽会让真实代码块漂移长期漏检。
- 不建议本次审计中修改 `docs/contracts/api.zh.md`：审计期 R1 只读，修复待四项确认后实施。

## 不适用 + 原因

- 计费/支付幂等、租户隔离、PRD 业务规则：本项目无 PRD/需求基线（`[需人工]` 未提供），不审不猜。
- 时区/货币计算：核心流程未涉及（未发现相关代码路径）。

## 执行记录

- 读画像 / 基线；运行 `node scripts/checks/check-translations.cjs` 复核（exit 1，`verify-A-01-repro.log`）；起本地 `h-agent web`（临时 `H_AGENT_HOME`，`--model audit-stub --sandbox read-only`）做 GET-only 探针并脱敏保存（`evidence/live-auth-probe.txt`）；读 `runtime.rs`、`static_assets.rs`、`store.rs` 相关行；审计后已停止进程并删除临时目录。

## 剩余风险

- 核心对话/工具/子代理/SSE 主流程未端到端实测（缺模型 key 且避免消耗 token）；异步状态机仅静态清单。
- 并发/重复提交/缓存未实测。
- `api.zh.md` 究竟从哪次提交起漂移未追溯（非本次必须）。

## 未覆盖清单

- 模型对话与流式 SSE 断线重连、工具审批链路、子代理后台 worker 回执全流程、team 任务板跨进程竞态、SQLite 索引迁移、网络失败注入。

## 移交清单

| 发现 | 移交岗位 | 说明 |
|---|---|---|
| `/healthz` 无鉴权返回 `version` / `uptimeMs`、CSP 未含 script-src | F | 已由 F 记为 F-01 / F-02，A 不重复报 |
| `check-translations` 失败也导致 CI markdown job 红 | G | G 在 CI 视角引用基线；问题仍归口 A-01，不另立 G 条 |
| 默认并行 `cargo test` 编译失败 | E | 由 E-01 归口，A 不重复报 |

## 任务状态表（R12）

| 编号 | 任务项 | 状态 | 证据 / 原因 |
|---|---|---|---|
| ① | 核心流程逐个走通 | 降级 | 仅实测启动、`/healthz`、鉴权 401/200、`/api/sessions`；对话/工具/SSE 未走（无模型 key） |
| ② | 异常分支（鉴权失败 / 网络失败 / 非法输入） | 降级 | 鉴权失败、非法输入已 live 实测；网络失败无法构造（未注入），仅静态 |
| ③ | 业务规则对照（≤8 条） | 完成 | 6 条见上表（静态 + live），1 条不符 → A-01 |
| ④ | 异步任务与外调依赖清单 | 降级 | 静态清单完成；未逐状态实测 |
| ⑤ | API 契约抽查（错误码/超时/重试/降级） | 降级 | 错误码 live 实测；超时/重试/降级仅静态与契约抽查 |