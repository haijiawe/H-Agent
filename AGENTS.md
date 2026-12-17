# AGENTS.md —— 改任何文件之前先读这一页

这棵树就是 `agent`：一个用 Rust 写的本地 Agent 宿主。它对外承诺的接口冻结在
`docs/contracts/` 与 `tests/` 下的语料里，测试比对的就是它们；个别注释里残留的早期原型
路径只是历史注记，构建和测试都不读它们。

## 三条法则

1. **事件日志是唯一的真相。** 关于一个会话的每一个事实，都是
   `<dataDir>/sessions/<id>.jsonl` 里按顺序追加的一行，永不重写。如果某个行为不在
   日志里，重启就会丢掉它——而用户有权重启。
2. **读者必须能读懂一份从没见过的日志。** 未知的事件类型是数据（跳过并计数）。
   未知的**版本**是错误（拒绝这个文件，不要碰它）。payload 里的成员由契约描述，
   从不由读者强制。
3. **该 fail closed 的地方就 fail closed，并且说清你没做什么。** 一个无法约束的
   沙箱必须拒绝启动，而不是安静地不受约束地启动。一个跑不了的检查是 `SKIP`，
   永远不是 `OK`。一波没做完就不许标成做完。

## 东西都在哪

二十七个 crate，四层。`architecture.yaml` 是权威；下面这张表是同一份信息，外加
每个 crate 的用途——因为层号不能告诉你一个新文件该放哪一格。

| 层 | Crate | 它拥有什么 |
| --- | --- | --- |
| L0 | `crates/core` | 事件信封、id、规范 JSON、错误种类、摘要 |
| L0 | `crates/config` | 配置文件、home 目录、默认值、校验 |
| L1 | `crates/exec` | 起进程、杀进程树、沙箱钩子 |
| L1 | `crates/sandbox` | job object / Landlock / sandbox-exec / write-restricted token |
| L1 | `crates/mcp` | MCP 客户端：stdio 与 HTTP 两种传输 |
| L1 | `crates/skill` | 技能发现、frontmatter、扫描 |
| L1 | `crates/net` | HTTP GET/POST、TLS 根证书、HTML→文本 |
| L1 | `crates/experts` | Markdown 写的专家/团队名册 |
| L1 | `crates/workbench` | Markdown 写的工作台能力包：提示词与工具收窄 |
| L2 | `crates/session` | 日志存储、投影、压缩、fork、二进制块 |
| L2 | `crates/llm` | provider 契约、SSE 客户端、内容分段 |
| L2 | `crates/tool` | 注册表、执行器、策略、审批、内置工具 |
| L2 | `crates/protocol` | 与界面共享的 wire 类型 |
| L2 | `crates/agent` | 轮次循环、历史、钩子、收件箱 |
| L2 | `crates/store` | SQLite 索引与它的检索 |
| L2 | `crates/subagent` | 目录、描述符、后端、归档、权限 |
| L2 | `crates/goal` | 目标的领域模型、事件、折叠、运行时认领 |
| L2 | `crates/schedule` | rrule 子集与时刻表 |
| L2 | `crates/market` | 索引、摘要校验的安装、能发现篡改的卸载 |
| L2 | `crates/plugin` | 讲 stdio JSON-RPC 的插件宿主 |
| L2 | `crates/team` | 共享工作板、并行 worker、任务图 |
| L2 | `crates/run` | 统一运行记录、租约、持久取消与孤儿判定 |
| L2 | `crates/context` | 压缩块、裁剪、账本 |
| L3 | `crates/server` | HTTP/1.1 + WebSocket，全部路由 |
| L3 | `crates/runtime` | 可复用 agent 装配层：桥、上下文工具与 tool wiring |
| L3 | `crates/cli` | `agent` 二进制与它的子命令 |

不是 crate、但同样是这张地图一部分的东西：

| 路径 | 是什么 | 规矩 |
| --- | --- | --- |
| `web/` | React 界面，由 Vite 构建进 `web/dist` | 按决定，界面依赖为零；`web/src/api/core/protocol.ts` 必须与 `crates/protocol` 在同一次提交里改 |
| `apps/desktop` | Tauri 2 窗口，自己的 cargo workspace | 谁都不许 import 它；不许进 `check.ps1`（否则 Linux CI 要装 webkit2gtk） |
| `tests/` | 语言中立的判据：一致性用例、fixture、golden | 按法则只读——永远不要改用例去让某个 reader 通过 |
| `skills/` | 随树一起发布的技能 | 技能是数据不是代码；不许 import 任何 crate |
| `examples/` | 能跑的样例（目前是一个插件） | 要么一直能跑，要么删掉 |
| `tools/` | `archcheck`、`bench` | 只在构建期用；这里的东西不进二进制 |
| `scripts/` | `sync.cjs`、安装脚本 | 运行时不许依赖它们 |
| `docs/` | 决策、记录、对比、运维 | 哪份是哪类见 `docs/README.md` |
| `bin/` | 发布用的二进制，手工重建 | 不是 cargo 产物——见 `docs/records/13-handover.md` |

### 源码目录怎么读

- 每个 crate 的 `src/` 内部按功能域分；总览见 `crates/README.md` 的「crate 内的源码目录」。
- 新文件先读该 crate 的 `AGENTS.md`。有 2 个以上源码域的 crate 必须同时有 `AGENTS.md` 和 README 的 `## 目录`，否则 `archcheck` 报 `layout.agents` / `layout.readme_dir`。
- `src/` 根目录直接放的 `.rs` 文件不超过 8 个，`archcheck` 会拦 `layout.root_files`。超了就按域收，不要继续平铺。

### 我要加东西，该放哪

| 你想 | 放这 | 因为 |
| --- | --- | --- |
| 加一个 agent 工具 | `crates/tool/src/builtin/`，然后在 `crates/tool/src/safety/policy.rs` 里点名 | 没被点名的工具会被兜底规则静默拒绝 |
| 加一个 HTTP 路由 | `crates/server/src/<domain>/<x>_route.rs` + `handle_api` 里一个分支 | 路由表刻意就是一个函数 |
| 加一个 wire 类型 | `crates/protocol/src/protocol.rs` **和** `web/src/api/core/protocol.ts` | 没有生成器；漂移是静默的 |
| 加一个事件类型 | 五处，缺一处就有一条谎：`EventType::ALL`、`docs/contracts/events-v1.md` **与 `.zh.md`** 的目录表行与 §4 小节、`tests/conformance/cases/events/` 一个用例、`crates/core/tests/conformance.rs` 的用例计数、`docs/README.md` 的语料计数 | 法则 2 让类型可加，而用例才是证明；`crates/core/tests/contract.rs` 会替你核对表格与计数；顺序与另外两处（`docs/planning/agent-gaps.md` 计数、投影折叠规则）见 `docs/guides/30-extension-recipes.md` §6 |
| 加一个平台集成 | 新的 L1 或 L2 crate | crate 才是边界；模块不是 |
| 加一个由操作者打开的能力 | 一个 `Config` 段 + `runtime/src/wiring.rs`，绝不默认开启 | 缺一个工具是可发现的；一个永远失败的工具不是 |
| 加一个界面面板 | `web/src/components/<功能域>/`，先读 `web/src/components/README.md`；不先问就不加 npm 依赖 | 目录按功能域收，不在 `components/` 根下平铺 |

## Agent 怎么读这棵树

不要从仓库根递归读所有文件，也不要一次把所有 crate 塞进上下文。按边界读，读到的每个结论都落到 `file:line`：

1. 先读本页的「三条法则」「东西都在哪」「我要加东西，该放哪」，再看 `architecture.yaml` 和 `docs/README.md`。它们分别回答“不能违反什么”“边界在哪”“文档从哪进”。
2. 服务端和 CLI 从入口读：`crates/cli/src/lib.rs` 的 `run`/`USAGE`，`crates/server/src/http/routes.rs` 的路由声明，`crates/server/src/http/server.rs` 的实际 `handle_api`，以及 `crates/runtime/src/wiring/mod.rs` 的工具装配。
3. 会话事实从事件定义读到存储和回合循环：`crates/core/src/contract/event.rs` -> `crates/session/src/lib.rs`（配合 `crates/session/src/log/compact.rs` / `crates/session/src/history/projection.rs`）-> `crates/agent/src/loop/agent.rs`（配合 `history.rs`/`tool.rs`）。协议改动同时看 `crates/protocol/src/protocol.rs` 和 `web/src/api/core/protocol.ts`。
4. Web 从 `web/src/main.tsx` -> `App.tsx` -> `components/session/SessionView.tsx` -> `session/SessionHeader`、`session/TaskBar`、`session/Composer`、`transcript/Transcript` 读；目录职责先读 `web/src/components/AGENTS.md` 与 `web/src/components/README.md`。`#/morrow` 预览从 `web/src/morrow/shell/MorrowPreviewPage.tsx` 进，目录见 `web/src/morrow/README.md`。样式在 `web/src/styles/`（目录见 `web/src/styles/README.md`；全局入口仍是 `web/src/styles.css`）和组件旁的 CSS；API 客户端在 `web/src/api/`（目录见 `web/src/api/README.md`），状态在 `web/src/state/`（目录见 `web/src/state/README.md`）。
5. 测试是契约：先看 `tests/conformance/cases/` 和对应 crate 的 `tests/`；不要改用例迁就实现。改动完成以 `check.ps1` 或对应门禁为准。
6. 上下文不够时，按“一个边界一次”读：先用 `rg` 找符号和调用者，再用 `git diff` 限定范围；把跨文件结论写进任务台账，而不是靠记忆。子代理按 crate/职能分，不按文件平均分；主代理必须复核跨边界结论。

## 命名与目录规则

没有单独的命名 linter；规则由语言生态、`architecture.yaml` 和本页共同约束。`archcheck` 只查 crate 分层和 `documented_dirs`，`check-links.cjs` 查文档链接与反引号里的仓库路径；它们都不检查文件名的字母大小写。新文件按下面执行：

| 对象 | 规则 | 现有例外 |
| --- | --- | --- |
| 顶层目录 | 小写单词，如 `crates/`、`web/`、`tests/` | 无 |
| crate 目录 | `crates/<短名>`，如 `crates/session`；package 名是 `agent-<短名>`，以 `Cargo.toml` 和 `architecture.yaml` 为准 | 目录名与 package 名故意不同，例如 `crates/cli` 的 package 是 `agent-cli` |
| Rust 模块 | 新文件用 snake_case；二进制目标可用 kebab-case，因为文件名就是 target 名 | `crates/team/src/board/task-graph.rs` 通过 `#[path]` 接成 `task_graph`；`src/bin/agent-*.rs` 对应二进制名；`crates/cli/src` 有一批历史连写名（如 `doctoradmin.rs`、`evalcmd.rs`），保留不动 |
| Web 组件 | 组件文件 PascalCase；hook/工具模块 camelCase；测试 `<Component>.test.tsx` | `web/src/components/transcript/chatSeats.tsx` 是插槽/渲染模块；`morrow/shared/icons.tsx`、`inline.tsx` 是工具模块；`vendor/` 保留上游命名 |
| CSS | 自有 CSS 用 kebab-case；CSS Module 跟随组件名 | `web/src/vendor/**` 保留上游 PascalCase |
| 文档 | `docs/` 下用两位编号加 kebab-case（如 `docs/decisions/08-rust-port.md`），也允许纯 kebab-case；目录入口 `README.md`；契约原文与 `.zh.md` 成对 | 根目录 `AGENTS.md`/`README.md`/`LICENSE` 等约定文件 |
| 临时/交接文件 | 不放仓库根；放 `agent-audit/<date>/` 或删掉 | 当前 `HANDOVER-layout-audit.md` 是未跟踪工作文件，不应提交 |

仓库路径本身是 `E:\GitHub\我的项目\agent-evolution`：项目目录名 `agent-evolution` 符合小写 kebab-case，但父目录含中文，属于构建风险而不是命名违规。直接跑 `cargo` 前按本页「构建与验证」设置 ASCII 的 `CARGO_TARGET_DIR`；`check.ps1` 会自动处理。

分层图不是建议。`architecture.yaml` 声明它，边指向上层时 `make arch` 会让构建失败。
一个 crate 就是一个边界：如果你动了「只 import 上层一样东西」的念头，答案是下层
crate 里的一个 trait，不是一句 import。

## 注释与文案

注释写代码看不出来的约束、失败模式和历史原因，不写“这个文件为什么存在”的宣言。
一段说明一件事，能一句就一句。界面文案用操作者日常的说法，少用“从这里抄”“本质上”
“不是 A 而是 B”这类腔调；中文文档优先短句，不用排比和自问自答凑篇幅。

## 构建与验证

```powershell
cargo test --offline          # 单测 + 一致性测试
cargo run -q -p archcheck --  # 依赖门禁
cargo clippy -- -D warnings
node scripts/checks/check-links.cjs  # 文档链接与反引号里的仓库路径
node scripts/checks/check-translations.cjs  # 译文与原文的结构没有走散
make check                    # 以上全部，顺序与 CI 一致
```

`check-links.cjs` 查两样东西：markdown 里的相对链接，以及**反引号里写出来的仓库路径**。
后者是因为实测过：239 条相对链接全部解析成功的同时，散文里有四处指向不存在的文件。
它只把「顶层目录名 + 已知后缀或以 `/` 结尾」的 token 当路径，所以 `tools/call` 这种
JSON-RPC 方法名不会被误判；指向仓库外历史的路径必须在同一行写明来历，
否则照样报错——一个不带限定的 `docs/…` 旧文档名会让读者去本树的 docs 里找，然后什么都不信。
`check-translations.cjs` 查 `docs/contracts/` 里「原文 + `.zh.md` 译文」这一对有没有走散：
围栏代码块逐字节相同、标题层级序列相同、表格行数相同、两份文件互相指名。**散文不比对**，
那做不到；它守的是结构，散文只能靠人。改契约正文时记得同时改译文，否则这道门禁会红。

两条环境事实，都实测过，都不可商量：

- **构建路径必须是 ASCII。** 不要假定 checkout 路径。先看当前路径是否含非 ASCII
  字符；如果有，先把 `CARGO_TARGET_DIR` 指到一个 ASCII 目录——否则每个编 C 的 crate
  （bundled 的 rusqlite、ring）都会以 `cl: D8050 ... 未能将命令行放入调试记录中`
  失败。`check.ps1` 会在检测到非 ASCII 路径时自动设置；直接跑 `cargo` 时须自己设。
  `.cargo/config.toml` 解释了为什么这个设置不写在文件里。
- **只用 MSVC，且离线。** GNU 工具链装了但是坏的（`dlltool.exe: program not
  found`），而且 crates.io 不可达；`--offline` 依赖 `$env:CARGO_HOME` 下已经配置好的
  镜像或缓存。先确认 `$env:CARGO_HOME`，不要假定固定盘符。

## 推送

2026-12-07 实测：`git push` / `git fetch` 走 HTTPS 到 github.com:443 已可用。
`origin/master` 仍可以用 REST API 维护；`sync.cjs` 保留为那条路径的备用流程，不是唯一路径。
API 流程：

```powershell
node scripts/sync.cjs "提交信息"                      # 提交、推送、对齐
node scripts/sync.cjs --message-file note.txt        # 提交多段式信息
node scripts/sync.cjs --no-commit                    # 只推送并对齐当前 HEAD
node scripts/sync.cjs --dry "信息"                   # 说会发生什么，什么都不写
```

比一行标题长的东西就用 `--message-file`：反引号、引号和空行在文件里能活下来，
而在通到这里之前的每一个 shell 里都活不下来。

第三步很重要：经 API 创建的提交是一个新对象，所以即使树完全一样，它的 SHA 也与本地
不同。`sync.cjs` 会在本地重建那个对象（API 会把时间戳归一到 `Z`，所以它会试几个可能
的时区偏移），并且除非重建出来的对象哈希等于 GitHub 报的那个 SHA，否则拒绝移动分支。
它跑完之后，`git status` 会显示 `master...origin/master`，前不领先、后不落后。

token 来自 `$GITHUB_PAT`，或者 `$AGENT_CREDENTIALS` 指向的 YAML 里的
`GITHUB_PAT:`。没有默认路径；两个都没设时 `sync.cjs` 直接报错，不会去猜别的
checkout 的凭证目录。它永远不会被打印出来。

## 任务卡

写代码之前，先在脑子里（或任务里）写下四行：

```
goal:      这件事做完时什么叫成真
scope:     哪些文件允许改
accept:    哪条命令、期望什么输出
unknowns:  哪些东西你会如实报告而不是编出来
```

## 按改动类型定义的「完成」

| 改动 | 完成的含义 |
| --- | --- |
| 新 crate | 带 frontmatter 与四个小节的 README；`make arch` 绿 |
| 新事件类型 | 上面「我要加东西」表里那五处都改到；`cargo test -p agent-core --test contract` 会核对表格与计数 |
| 修 bug | 一个在旧代码上失败、在新代码上通过的测试 |
| 性能声明 | 这台机器上测出来的数字，以及产生它的那条命令 |
| 平台声明 | 要么在这台机器上测过，要么标成 `本机未验证` |

## 交接的形状

按这个顺序报告：`done`（文件 + 行数）、`evidence`（命令 + 输出尾部）、`open`
（什么没做、为什么）、`risk`（什么会咬到下一个接手的人）。永远不要报告一个你没跑过的
门禁。

## 六条反模式

1. 不要为了某个 reader 通过去改 `tests/conformance/cases/**`。用例就是契约；
   如果它错了，那两边的实现都错了。
2. 不要不问就加依赖。`Cargo.toml` 里的预算是一份决策记录；每一行都在回答
   「标准库为什么做不到这件事」。
3. 不要「为了以后」加 `tokio`（或任何异步运行时）。服务器是每连接一个线程，
   因为负载是一个项目一个进程。
4. 不要在库代码里对 I/O 或解析结果写 `unwrap()`。测试可以。
5. 不要声称一个沙箱在约束它并没有约束的东西。报告 `filesystem=false`，并说清缺什么。
6. 不要让 `help` 列出跑不通的命令。少一行代价是一个问题，骗人的一行代价是一个下午。