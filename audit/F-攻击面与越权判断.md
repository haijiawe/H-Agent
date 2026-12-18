# F · 攻击面与越权判断

> 落盘根：`E:\GitHub\我的项目\H-Agent\audit` ｜ 画像：`audit/00-项目画像.md`（含 R0 基线与门禁结论） ｜ 提交：`ff812105`

## 范围一句话

核对鉴权矩阵、越权路径（缺 ≥2 账号时降级为代码层 + live 401/200 审查）、输入/XSS/CSRF/会话/敏感信息落盘，以及依赖漏洞（SCA 无工具降级）、密钥硬编码、日志脱敏、隐私政策存在性、权限范围与安装脚本执行链。

## 覆盖矩阵（本岗行）

| 任务域 | 覆盖状态 | 证据 / 说明 | 对应问题 |
|---|---|---|---|
| 安全 / 依赖漏洞 / SCA | 降级（SCA 无工具） / 完成（鉴权、XSS、CSRF、密钥扫描等静态+live） | `evidence/live-auth-probe.txt`、`runtime.rs`、`static_assets.rs`、`stream.rs`、基线日志 | F-01、F-02 |

## 问题表

### F-01 HTML 响应 CSP 仅含防点击劫持/插件/基址指令，未含 `default-src`/`script-src` 等脚本约束

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P3** / defect（纵深防御加固；本地单机 + loopback + React 转义 + `nosniff` 降低现实风险） |
| 位置 | `crates/server/src/http/server/static_assets.rs:144-147`（`Content-Security-Policy: frame-ancestors 'none'; base-uri 'self'; object-src 'none'`） |
| 复现步骤 | ① 用临时 `H_AGENT_HOME` 启动 `h-agent.exe web --addr 127.0.0.1:18421 --model audit-stub --no-browser --sandbox read-only`；② `curl -s -D - -o NUL http://127.0.0.1:18421/`；③ 查看 `Content-Security-Policy` 响应头 |
| 证据 | `evidence/live-auth-probe.txt`（`GET /` headers 与 `GET /../../Cargo.toml` 响应头） |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / node v22.23.2 | SQLite FTS5（bundled） | ff812105` |
| 影响 | 若未来出现 HTML/脚本注入或内嵌脚本被篡改，CSP 不提供 `script-src`/`default-src` 层缓解（当前未见 `dangerouslySetInnerHTML` 生产使用、静态资源拒绝 `..` 与盘符、带 `nosniff`、`meta referrer no-referrer`，故现实风险低） |
| 建议改法 | 在 `index.html` 头部或响应头补最小可用 CSP（例如 `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'` 等，先按实际前端需求（Monaco/Vite 产物）验证后启用），保持 `frame-ancestors 'none'` 等现有指令 |
| 成本 | S（≤2 人时：加头 + 浏览器回归验证） |
| 建议动作 | 改（实施期配合浏览器门禁验证，避免阻断 SPA） |
| 不修的后果 | 缺失脚本加载白名单防线；未来引入第三方脚本或模板注入时更容易演变为 XSS |

### F-02 `/healthz` 无鉴权且返回 `version` 与 `uptimeMs`（信息暴露面最小化）

| 项 | 内容 |
|---|---|
| 严重度 / 类别 | **P3** / defect（本地 loopback 信息暴露；风险低，仅建议最小化） |
| 位置 | `GET /healthz`（`crates/server/src/http/server/runtime.rs:233-238` 路由放行；返回体 `{"status":"ok","protocol":1,"version":"0.2.1","uptimeMs":…}`） |
| 复现步骤 | 本地启动服务后 `curl -s -i http://127.0.0.1:18421/healthz`（不带 token） |
| 证据 | `evidence/live-auth-probe.txt`（`GET /healthz` 200 响应体，`version: "0.2.1"`、`uptimeMs`） |
| 环境 | `[env] 本地（Windows） | rustc 1.100.1 / node v22.23.2 | SQLite FTS5（bundled） | ff812105` |
| 影响 | 任何本机进程或浏览器页面（若可访问 loopback）可无鉴权探测服务是否运行、确切版本号与运行时长，便于版本指纹；不返回会话/文件等业务数据 |
| 建议改法 | 二选一：① 只保留 `{"status":"ok","protocol":1}`，去掉 `version` 与 `uptimeMs`；② 或保留但仅在带有效 token 时返回完整字段。健康检查仍可用 |
| 成本 | S（≤2 人时：改响应字段 + 更新契约/测试） |
| 建议动作 | 改（低优先级，可随三批一起） |
| 不修的后果 | 本机其他程序/页面可长期探测版本与服务运行状态；版本指纹暴露增加定向利用的便利 |

## 鉴权矩阵（F①）

| 路由组 | 鉴权方式 | 实测 / 静态结论 |
|---|---|---|
| `/healthz` | **无**（公开） | 200（live）；见 F-02 |
| 静态资源（`/`、`/assets/*`、SPA fallback） | **无**（公开） | 200（live）；`/../../Cargo.toml` 仅回退 `index.html`，无文件泄漏（`static_assets.rs:6-39`） |
| 全部 `/api*` | 先 `authorize`（Bearer 或 Cookie `h_agent_token`，constant-time 比较）再 `check_protocol`（`X-H-Agent-Protocol` 必须匹配） | live：无 token 401；错 Bearer 401；未知 `/api/does-not-exist` 无 token 401；有效 Bearer/Cookie + `X-H-Agent-Protocol: 1` → 200；缺协议头 → 400 `protocol_required`；协议 999 → 400 `protocol_unsupported`（`live-auth-probe.txt`、`runtime.rs:224-248`） |
| `/api/sessions/<id>/stream`、`/terminal` | 同 `/api*`，且需真实 socket 连接（in-process 调用返回 501） | 静态（`runtime.rs:249-263`）；未做 WebSocket 实测 |
| POST 限流 | per-session 令牌桶 120/min（`ratelimit.rs`，`DEFAULT_MAX=120`、`DEFAULT_WINDOW=60s`） | 静态；未做压测/越限实测 |

## 越权实测（F②，降级说明）

- **未实测·缺账号**：`[需人工] 测试账号数量` 未提供，仅启动本地单用户实例；本项目为本地优先单机（单 `H_AGENT_HOME/token`，无多用户/多租户账号体系），不存在 A/B 用户资源隔离的现成两个账号。
- 代码层：服务端路由表只有单一路由入口，所有 `/api*` 必经 `authorize` + `check_protocol`（`runtime.rs:224-248`）；未发现绕过鉴权的 `/api` 分支（`/healthz` 与静态资源除外，已单列）。live 401/200 探针已验证未鉴权不能读会话列表（`GET /api/sessions` 无 token → 401）。

## 输入 / XSS / CSRF / 会话 / 敏感信息落盘（F③）

| 项 | 核对结果 | 证据 |
|---|---|---|
| 静态资源路径穿越 | 拒绝 `..` / 绝对路径 / 盘符 / 冒号；canonicalize 后必须 `starts_with(root)`；live `--path-as-is /../../Cargo.toml` 只返回 `index.html` | `static_assets.rs:6-39`、`evidence/live-auth-probe.txt` |
| XSS | 生产代码未见 `dangerouslySetInnerHTML`（仅 2 处测试文件）；响应带 `X-Content-Type-Options: nosniff`；CSP 缺口见 F-01 | 静态检索；`static_assets.rs:136-148` |
| CSRF / 会话 Cookie | Cookie `h_agent_token` 设为 `HttpOnly; SameSite=Strict; Path=/`（无 `Secure`，因本地 loopback http）；鉴权支持 Bearer/Cookie 且 constant-time 比较；`/api*` 要求自定义协议头 `X-H-Agent-Protocol`（跨站表单无法自带） | `crates/server/src/http/server/stream.rs:354`、`runtime.rs:360-395`、`live-auth-probe.txt` |
| 点击劫持 / Referrer | HTML 响应 `X-Frame-Options: DENY`、CSP `frame-ancestors 'none'`；`index.html` 带 `meta referrer no-referrer`（防止 token 走 Referer） | `static_assets.rs:139-147`、`web/index.html:6-7` |
| 敏感信息落盘 / 密钥硬编码 | 仓库无 `.env*`；密钥模式扫描 8 处命中全部在测试/样例（`crates/cli/src/delivery/github_credential.rs:250,251,255,258,274`、`crates/server/tests/control_route.rs:935`、`web/src/components/delivery/DeliveryPanel.test.tsx:114,178`），**未见生产泄漏**；token 文件位于 `H_AGENT_HOME/token`（44 bytes，探针文件已脱敏并删临时目录） | 静态检索；基线与 live 探针 |
| 日志脱敏 | **未核对**（未逐处检查日志输出是否可能打印 token/凭据；本项降级） | — |

## 依赖审计 / 供应链安全（F④，降级 + 部分完成）

| 项 | 结果 |
|---|---|
| SCA / 依赖漏洞命令输出 | **降级**：未探测到 `cargo audit` / `npm audit` 脚本或工具，未跑扫描；依赖清单完整性/许可证归 G |
| 密钥硬编码扫描 | 完成：8 处命中均为测试/样例，无生产泄漏（见上表） |
| 依赖安装脚本执行链 | 根 `web/package.json` 无 `postinstall`/`prepare`；仅 `fsevents`（optional/dev，macOS）带 `hasInstallScript: true`，非 Windows 默认安装路径 |
| 隐私政策 | **未找到**隐私政策文件（仅核对有无；本地单机无账号云端，合规判断归法务 / DPO，不在本岗） |
| 权限申请范围 | 无移动端权限；OAuth / GitHub 凭据 scopes 未逐项核对（标未做） |

## Top3

1. **F-01（P3）** CSP 仅含 `frame-ancestors 'none'; base-uri 'self'; object-src 'none'`，无 `script-src`/`default-src`。
2. **F-02（P3）** `/healthz` 无鉴权返回 `version` 与 `uptimeMs`。
3. 正向确认：全部 `/api*` 先鉴权再协议校验（live 401/400/200 一致）；静态穿越无泄漏；Cookie `HttpOnly; SameSite=Strict`；密钥扫描无生产泄漏；依赖安装脚本无 postinstall。

## 不建议做 + 原因

- 不建议把 `/healthz` 对外强鉴权（会破坏本地健康探活）：只建议最小化字段。
- 不建议本次引入重型 DAST/SCA 工具：无工具与网络前提，标降级并给替代证据。
- 不建议评价隐私政策条款合法性：F 划线明确不审条款合法性。

## 不适用 + 原因

- 条款合法性 / 合规审查：法务 / DPO 范畴（未设岗）。
- 多租户越权（A/B 用户资源隔离）：本地单用户模型，不存在多账号体系 → 越权实测降级为单用户鉴权路径与 live 401/200。

## 执行记录

- 起本地 `h-agent web`（临时目录，`--model audit-stub`，`--sandbox read-only`）做 GET-only 探针：`/healthz`、`/api/sessions`（无/错/正确 Bearer/Cookie、缺协议头、协议 999）、未知 `/api` 路由、`--path-as-is /../../Cargo.toml`、`/` 响应头；日志脱敏后存 `evidence/live-auth-probe.txt`，随后停止进程并删除临时目录；静态检索 `dangerouslySetInnerHTML`、密钥模式、`package.json` 安装脚本、`.env*`、`runtime.rs` / `static_assets.rs` / `stream.rs` 鉴权与 Cookie 设置。

## 剩余风险

- 未做真实多账号越权、WebSocket `/stream` `/terminal` 握手与消息鉴权实测。
- 无 SCA 漏洞扫描输出；依赖漏洞状态未知。
- 日志脱敏未逐处核对；OAuth scopes 未核对。

## 未覆盖清单

- SCA 扫描、WebSocket 流/终端鉴权实测、日志脱敏逐处检查、OAuth/凭据 scopes、隐私政策可达性（本地应用无公网页面）、CSRF token 细节（依赖 SameSite + 自定义协议头，未做浏览器跨站实测）、依赖安装脚本执行链的深层传递依赖检查。

## 移交清单

| 发现 | 移交岗位 | 说明 |
|---|---|---|
| `fsevents` optional install script / 依赖漏洞 | F 自留（降级记录） / G | 安装脚本执行风险与漏洞归 F；清单治理归 G |
| 静态资源 `X-Content-Type-Options` 重复出现 2 次 | G | 仅观察，无需单独立条 |
| `/api` 路由全量鉴权代码层结论 | A | A 已核对并 live 复测；不重复报 |

## 任务状态表（R12）

| 编号 | 任务项 | 状态 | 证据 / 原因 |
|---|---|---|---|
| ① | 鉴权矩阵（核心接口逐个 + 路由抽样） | 完成 | `/healthz`、静态、全部 `/api*`、stream/terminal；`live-auth-probe.txt` + `runtime.rs:224-263` |
| ② | 越权实测（≥2 账号；不足则代码层 + 未实测·缺账号） | 降级 | 未提供测试账号且本地单用户无多租户；代码层审查 + live 401/200 完成，标「未实测·缺账号」 |
| ③ | 输入校验、XSS、CSRF、会话管理、敏感信息落盘 | 完成（日志脱敏未核对） | 静态 + live 探针；日志脱敏单列未核对 |
| ④ | 依赖审计 + 密钥扫描 + 日志脱敏 + 隐私政策 + 权限范围 + 安装脚本 | 降级 | 无 SCA 命令；密钥扫描/安装脚本/隐私存在性已做；日志脱敏、OAuth scopes 未核对 |