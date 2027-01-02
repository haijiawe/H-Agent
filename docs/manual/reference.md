# 参考与运维

> 本页是查表入口：CLI、HTTP/WS、构建验证、发布、边界与延伸阅读。
> 返回 [手册总览](../manual.md)｜上一篇 [架构与安全](architecture.md)｜验证证据见 [验证记录与限制](verification.md)

## 6. 对外接口

### 6.1 CLI

| 命令 | 做什么 |
| --- | --- |
| `h-agent --version` | 打印版本（快速路径，不读配置） |
| `h-agent chat [flags] [prompt]` | 跑一轮并把答案流到 stdout |
| `h-agent web [flags]` | 在 loopback 上开浏览器界面 |
| `h-agent session fork|archive` | 在某个 seq 处分叉；标记会话不再开新工作 |
| `h-agent trace <sessionId>` | 只读汇总一份会话日志：工具、错误、token、序号缺口与时间线（`--json` / `--summary`） |
| `h-agent cache probe` | 量一条线路的前缀缓存寿命：先发一个固定前缀，再按 `--wait 25m,30m,35m` 重发同一个前缀，用 `cacheRead` 判定冷暖，输出 `ttl between X and Y` 括号。**会真实花 token**，不带 `--yes` 只打印计划并退出 2 |
| `h-agent eval [flags]` | 跑脚本化的确定性 agent 循环评测（`--json` / `--list` / `--task` / `--keep`）；`--live [--model <id>] [--live-task <n>]` 改用配置里的真实 provider 冒烟；`--gaia <file> [--gaia-level <n>] [--gaia-limit <n>]` 用本地 GAIA 风格数据集跑真实 provider，评分是归一化精确匹配 |
| `h-agent verify [flags]` | 按 `.h-agent/environment.json` 的 `verify.test|lint|build` 逐条跑验证命令，走沙箱；`--dry-run` 只列计划，`--json` 给稳定报告，`--remote-check` 只跑 SSH 共享树探测 |
| `h-agent pr [flags]` | 从会话日志 + git status/stat 生成 PR 草稿；默认只读，`--verify` 跑验证，`--publish` 在干净工作树上推分支并创建 GitHub PR |
| `h-agent github status|save|remove` | 查看、保存或删除系统凭据里的 GitHub token（永远不回显） |
| `h-agent github ci status|rerun|review|comment|merge` | 用已保存凭据读取 PR 状态、评审队列、check-run 与工作流运行；`rerun <run-id> --repo … --yes` 请求重跑工作流（`--failed-only` 只重跑失败作业）；`review <pr> --repo … --event approve|request-changes|comment --yes`、`comment <pr> --repo … --body … --yes`、`merge <pr> --repo … [--method merge|squash|rebase] --yes` 在显式确认后提交评审、发表评论或合并 PR |
| `h-agent index` | 读或重建 SQLite 索引（`--rebuild` / `--stats` / `--search`） |
| `h-agent goal start|status|end` | 记录、查看、结束目标 |
| `h-agent schedule add|list|remove|next|run` | 定时任务 |
| `h-agent plugin new|list|start|stop|call|doctor` | 插件 |
| `h-agent expert list|show` | 专家名册 |
| `h-agent skill list|show` | 模型实际被提供到的技能 |
| `h-agent subagent ...` | 子代理树、计时、续跑、打断 |
| `h-agent team ...` | 列团队或在共享板上跑一个 |
| `h-agent market ...` | 安装 / 回滚 / 卸载插件、技能或工作台 bundle |
| `h-agent doctor` | 环境检查 |

用法文本本身是冻结契约：[contracts/cli.md](../contracts/cli.md)。

### 6.2 HTTP 与 WebSocket

服务只监听 loopback。实测这一构建的路由：

| 分组 | 路由 |
| --- | --- |
| 能力与名录 | `GET /api/control/capabilities.ts`、`GET /api/workspace/workbenches.ts`、`GET /api/delivery/presents.ts` |
| 会话 | `GET/POST /api/sessions`、`GET /api/sessions/{id}`、`POST .../messages`、`POST .../retry`、`POST .../cancel`、`POST .../steer`、`POST .../workbench` |
| 事件 | `GET /api/sessions/{id}/events`、`GET .../stream`（WS） |
| 终端 | `GET /api/sessions/{id}/terminal`（WS；read-only 会话没有） |
| 审批 | `POST /api/sessions/{id}/approvals/{approvalId}` |
| 目标与子代理 | `GET .../goal`、`GET .../subagents` |
| 文件 | `GET .../files`、`GET .../file`、`PUT .../file`（可带 `expectedSha256`）、`POST .../revert` |
| 诊断与阅读 | `GET .../diff`（带 `?path=` 时给逐行 diff）、`GET .../search?q=`、`GET .../attachments/{attachmentId}` |
| 团队 | `GET /api/collaboration/teams.ts`、`GET /api/teams/{board}` |
| 交付与 CI | `GET /api/sessions/{id}/delivery`、`POST .../pr/publish`、`GET .../ci`、`POST .../ci/rerun`、`POST .../ci/review`、`POST .../ci/comment`、`POST .../ci/merge` |

交付面板的「CI 与评审」分区用 `GET /api/sessions/{id}/ci` 读取 PR、评审、check-run 与工作流运行；
「重跑」先展开内联确认，确认后才带 `confirm: true` 调用 `POST .../ci/rerun`；同一分区还提供
「提交评审」「发表评论」「合并 PR」控件，同样各自先展开内联确认，确认后才带 `confirm: true`
调用 `POST .../ci/review`、`POST .../ci/comment` 或 `POST .../ci/merge`，失败时确认框与错误保持
可见。跳过确认的请求会被服务端以 `422` 拒绝且不会联系 GitHub。这些写动作只使用系统凭据里已
保存的 GitHub token；只读的 Morrow 详情面不显示写控件。「创建 PR」表单同样需要第二次确认才
会启动发布进程。

路径、状态码与帧在 [contracts/api.md](../contracts/api.md)（译文 [contracts/api.zh.md](../contracts/api.zh.md)）。

`POST .../messages` 的 `attachments` 接受 `file`、`image`、`audio`、`video`、`diff`；后四类携带
base64 `data`，服务端解码后写进 `<dataDir>/blobs/`，事件只留引用。单附件解码后 ≤8 MiB
（编码后 ≤11 MiB 字符），整条消息合计 ≤8 MiB，请求体 ≤16 MiB。CLI 在重建这一轮时把
image/audio/video 还原成 `ContentPart`，`diff` 仍按文本引用处理。Web 的附件选择器接受
`image/*`、`audio/*`、`video/*` 与 `.diff`/`.patch`。

### 6.3 协议与认证

- 除健康检查外的 API 要 `Authorization: Bearer <token>`。
- 部分端点（如 `/api/control/capabilities.ts`）还要求 `X-H-Agent-Protocol: 1` 与**同源** `Origin`，
  否则 400。
- WS 升级需要子协议或协议头。
- `h_agent_net` 从 `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY` 读取的代理会自动绕过 loopback；
  只有显式传入的 `ClientOptions.proxy` 才会把 loopback 请求也交给代理。

## 10. 构建、验证、发布

本机实测（2026-11-23，`cargo clean` 之后从零全量）：

| 门禁 | 结果 |
| --- | --- |
| `pwsh .\check.ps1` | `check: ok`，215.4s，exit 0 |
| `cargo test --workspace --offline`（`check.ps1` 内） | 聚合 **2303 passed / 0 failed / 12 ignored** |
| `cd web; npx vitest run` | **112 files / 1086 tests passed** |
| `npx tsc --noEmit` | 干净 |
| `cargo build --release -p h-agent-cli --offline` | 67.7s；`bin/h-agent.exe` 与 `target/release/h-agent.exe` SHA-256 一致 |

2026-12-02 把工具链抬到 Rust 1.100.1 / Node 26.14.0 后，重新跑了真实 home 下的 e2e：12/12；完整 `cargo test --workspace --offline --no-fail-fast` 的 151 个 test result 全部 `ok`、0 failed；`cargo fmt --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 通过。这是主动抬高 MSRV，不是依赖倒逼，依赖树里旧的 1.89/1.88 下限仍在。Rust 1.100.0 → 1.100.1 的 9 项 bench 各 3 轮（`event_roundtrip` 10 轮）没有可测提升，差异都在噪声内，也没有回退；测法与数据见 [bench.md](../ops/bench.md)。

完整门禁（`check.ps1`）的默认顺序：

```text
fmt → clippy -D warnings → cargo doc → check-links → check-doc-counts → check-protocol →
protocol 自测 → plugin-example → quality → quality 自测 → check-translations → browser-syntax →
archcheck → cargo test → eval → web-audit-i18n → web-audit-light → web-typecheck → web-test →
web-build → web-budget
```

CI 把 Rust 部分放在 `test` job、前端步骤放在 `web` job；`check.ps1` 在本机按上面的顺序
串起来，所以一次本地绿与 CI 绿的含义相同，但不是一个 workflow 文件。

**浏览器验收门禁**是单独一条，不进默认 `check`（它要本机有 Chromium）：

```powershell
cargo build -p h-agent-cli --offline
node tests/browser/check.mjs          # 或 make browser-check（本机无 make，未实测）
cargo run -q -p h-agent-tool --offline --example browser_check
pwsh -File check.ps1 -Browser         # 全量门禁后再跑界面门禁（Edge 与 Chrome 各一遍）和工具示例
```

它启动真实 `h-agent web` 二进制，用 Edge/Chrome headless + CDP 断言 cookie、WebSocket
`101`/`h-agent.v1`、三列外壳与窄窗抽屉；还会从输入框发一条消息到本地脚本化 provider，
并触发一次工作区外 `fs_write` 审批，核对 tool card、审批框和 tool result 回到模型。它把
1440×900 与 700×900 两张 PNG 落到 `target/browser-gate/`。`browser_check` 示例再用内置
工具打开一张临时 `file://` 页面，核对 selector/文本/click/type、截图与控制台，证明 Rust
包装、Node helper 和本机浏览器在同一条 `Pipe` 路径上工作。找不到浏览器按失败退出，不按
跳过。细节见 [web-ui.md](../ops/web-ui.md) 与 [../tests/browser/README.md](../../tests/browser/README.md)。

CI（`.github/workflows/`）：

- `ci.yml`：每次推送都跑；Windows 与 Ubuntu 上跑 1.100.1 这个下限，lint 跑当前 stable，web 跑 Node 26.15.1。
- `bench.yml`：手动触发。
- `release.yml`：打 tag 时跑，或 dry run；2026-11-20 演练过，产出三个平台的原生产物。

**推送**在这张网络上不能用 `git push`（github.com:443 被重置），`origin/master` 靠 REST API 维护：

```powershell
node scripts/sync.cjs --dry "提交信息"        # 先说会做什么，什么都不写
node scripts/sync.cjs "提交信息"              # 提交、推送、对齐
node scripts/sync.cjs --message-file note.txt # 多段式信息
node scripts/sync.cjs --no-commit             # 只推送并对齐当前 HEAD
```

排比一行标题长的信息一律用 `--message-file`：反引号、引号和空行在文件里能活下来。

## 11. 边界与未实现项

这份说明书同样要说清**没做什么**：

- **受限模式没有 Web 交互式终端。** Web 终端平时是一次一条命令的行式通路；本机 `full-access` 会话额外提供
  「交互 PTY」模式（ConPTY / POSIX PTY，双向流 + xterm 模拟，见 [14-adr-terminal.md](../decisions/14-adr-terminal.md) §7）。
  独立的 `pty` 工具见 [使用与能力](using.md#51-内置工具) §5.1，不是默认 shell。
- **工作台前端**已进阶段一/二：停靠 chrome、手稿页、设置页、计划条与改动页都已接线；仍未做的是中列对话的完整呈现层重构与词条收编（[15-workbenches.md](../decisions/15-workbenches.md) §8）。
- **Office 原生读写与编辑**已落地：`h-agent office` 支持 DOCX/XLSX/PPTX 读写与原地文本替换，含 DOCX PNG/JPEG 图片、可选页眉页脚（`header`/`footer`）、批注（`comments`）与 `{{key}}` 模板填充、XLSX 列宽/表头加粗/冻结首行/按列数字格式 `numberFormats`、PPTX 演讲者备注与幻灯片内嵌 PNG/JPEG 图片/表格（每页正文三选一，表格首行加粗、最多 12 行 8 列）；原生格式层与 `office_read`/`office_write`/`office_edit`/`office_merge`/`office_split` 与原生层已下沉到 `h-agent-tool` 的 `builtin::office`，作为本地无条件工具在 runtime/SDK/HTTP/chat/web 共享（`--ssh-fs` 下不注册）。DOCX/XLSX/PPTX 合并与 DOCX/PPTX/XLSX 拆分已同时提供 CLI 与模型工具（`office_merge`/`office_split`：PPTX 合并保留首个演示文稿、按序追加幻灯片（同名版式复用基础版式，否则连同版式、母版与主题导入）并复制图片/备注/图表（含嵌入工作簿与图表样式/配色部件），拒绝 SmartArt/音视频/OLE；XLSX 合并保留首个工作簿并按工作簿顺序追加工作表、重命名冲突、重映射共享字符串，导入单元格/行/列样式与数字格式并重映射样式引用（冲突主题/自定义索引色拒绝），复制外部超链接及其工作表关系并保留同表 `location` 链接（跨表 `location` 拒绝），表格复制到 `xl/tables/tableN.xml` 并分配新 id、重名加后缀（查询表关系拒绝），拒绝带图片/批注等富部件的追加表；DOCX 合并保留基础包并把追加文档接到末尾，追加文档的图片、外部超链接、批注、页眉页脚会复制部件并重绑关系，不同样式定义导入为 `MergedN_<styleId>`，每个追加文档保留独立节，批注 id 重新编号，脚注/尾注合并并重编号，域与正文节内分节符原样保留，修订 `w:ins`/`w:del` 保留并统一重编号（正文、批注、脚注/尾注与页眉页脚），编号定义合并并重编号且同步 `w:numId`，文本框/VML `w:pict`/`mc:AlternateContent` 保留并补齐根命名空间，嵌入对象复制 `word/embeddings/*` 部件并重绑关系，书签 id/名称重映射并同步内部超链接锚点；`office split` 对 DOCX 按标题级别或固定块数拆分、对 PPTX 按演示顺序逐页或每 N 页拆分、对 XLSX 按工作簿顺序逐表或每 N 表拆分并复制完整包部件；图片项目符号复制其图片并重编号、嵌入对象复制 `word/embeddings/*` 部件并重绑 `oleObject`/`package` 关系，输出已存在默认 `office_exists`）。批量转换已落地（`office convert`，通过本机 LibreOffice 支持 PDF/PNG/DOCX/ODT/XLSX/ODS/PPTX/ODP，可按文件或目录递归批量转换并镜像输出目录）；跨 run 文本替换已于 2026-12-29 落地（`office_edit` 在 DOCX 段落、XLSX 富文本组、PPTX 段落内拼接多个文本节点匹配替换，不跨段落，其余部件仍逐字节保留）；追加文档正文、批注、脚注/尾注与页眉页脚内部的 `w:ins`/`w:del` 修订已统一重编号（2026-12-30）；未知包部件与不支持的关系仍报 `office_unsupported`（见 [27](../planning/27-general-agent-roadmap.md) §1.4）。
- **office 的格式转换**依赖本机 LibreOffice：未安装时 `office convert` 返回 `office_converter_missing`，`doctor` 报 `convert=missing`；原生读写/合并/拆分不需要它。
- **Windows 没有按主机名的网络 allowlist。** AppContainer 路径的 `allow_net` 是整开整关；
  配置 `net_allowlist` 会退回只限制写的 ACL 受限令牌，`enforcement=partial`、`Support.network=false`
  并写明原因。要按主机名严格放行，用 Linux 的 bwrap 严格路径或容器/远端执行器。
- **CLI 没有保留而未实现的命令了**。`session list`/`show`/`export`、`config get`/`set` 与
  `doctor --fix` 均已落地；契约见 `docs/contracts/cli.zh.md` §2.19、§2.20、§2.4。`doctor --fix`
  只改一种东西：解析或校验失败的 config 会带时间戳备份到同目录，再用默认值继续；其他失败不猜。
- **pty** 只在 Windows/Unix + `full-access` 提供，不是默认 shell；受限模式没有交互式终端。
- 还缺什么，账本在 [agent-gaps.md](../planning/agent-gaps.md)。

## 12. 延伸阅读

| 你想 | 读 |
| --- | --- |
| 从别人手里接过这棵树 | [13-handover.md](../records/13-handover.md) |
| 知道一次改动必须守哪些规则 | [../AGENTS.md](../../AGENTS.md) |
| 知道什么被冻结 | [contracts/README.md](../contracts/README.md) |
| 理解 agent 执行层 | [agent-comparison.md](../comparisons/agent-comparison.md)、[agent-gaps.md](../planning/agent-gaps.md) |
| 看界面移植的取舍 | [16-chat-ui-port.md](../decisions/16-chat-ui-port.md) |
| 看每个目录放什么 | [架构与安全](architecture.md#82-其它目录)、[../crates/README.md](../../crates/README.md) |
| 看本机实测证据 | [验证记录与限制](verification.md) |
