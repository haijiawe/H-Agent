# 15 — 工作台：一个会话跑在哪个能力包下

**状态：** 后端已交付；前端停靠 chrome、内置包的声明页、跨包的计划页、停靠状态持久化、左栏版本号与设置页“智能体定义”编辑器已接入，见 §3.1 与 §8。
**决策人：** 用户（2026-11-22：通用工作台照参考实现的界面做，其余工作台再调整）。
不取代 `docs/decisions/14-adr-terminal.md`：默认的命令行终端仍是一次一条命令；2026-12-19 起另有显式的本机 full-access 交互 PTY 模式（见该文档 §7），工作台不改变二者的权限边界。

## 1. 要解决的问题

agent 此前只有一种助手：同一份系统提示词、同一套工具，无论用户是让它答问题、改 Rust，还是写小说。配置里的 `profile` 只是「模型与工具设置的名字」，而且服务端只认 `default`，所以它不是能力包，也不该被当成能力包用。

工作台是一个 Markdown 能力包：一份提示词、一份工具要求、一份界面声明。会话跑在哪个包下是**日志里的事实**，不是进程里的变量——用户有权重启，重启之后答案必须还在。

## 2. 包长什么样

一个包一个目录，目录名就是 slug，里面一份 WORKBENCH.md（文件名固定；根目录可以放 README.md，扫描器只认这个文件名）。frontmatter 之后是正文，**正文就是系统提示词，字节原样**：CRLF 保留，不 trim，不重排。

| key | 必填 | 默认 | 约束 |
| --- | --- | --- | --- |
| slug | 是 | — | 小写字母数字与连字符，最长 64，且必须与目录名一致 |
| name | 是 | — | 给人看的名字 |
| description | 否 | 空串 | 一句话，选择器里显示 |
| emoji | 否 | 空串 | 一个图标 |
| dock | 否 | none | none / files / terminal / manuscript |
| tabs | 否 | 空 | files / terminal / manuscript 的子集，不许重复；dock 非 none 时必须包含 dock |
| tools | 是 | — | 工具名列表，或 ["*"] 表示全量；两者不许混用 |
| deny | 否 | 空 | 工具名列表；不许写 "*"（要全禁就写 tools: []） |
| skills | 否 | 空 | 技能 slug 允许列表；空表示不限制，非空只把这些技能交给 `skill` 工具 |
| experts | 否 | 空 | 专家 slug 允许列表；空表示不限制，非空只把这些专家与完整团队交给 `expert` 工具 |
| model | 否 | 无 | 点名一个模型；不写就用进程的 |
| mcp | 否 | 空 | MCP 服务器名允许列表；空或 ["*"] 表示全部，非空只保留 `mcp__<server>__…` 中这些服务器；`*` 不能和其他名字混写 |

解析是**拒绝式**的，读不懂就报错并指名文件与修法，三条理由都写在 `crates/workbench/src/pack/mod.rs` 的模块头：

- `tools` 必填。漏写它等于「完全不限制」，于是一个只读评审者会变成能跑命令的角色，而作者以为自己写了限制。
- key 是闭集。一个 typo（`tool:` 而不是 `tools:`）在警告式解析里会被忽略，效果同样是「完全不限制」。
- slug 必须等于目录名。否则目录里叫一个名字、日志里记另一个名字，读者无法把两者对上。

内置的写作包就是这个形状（`workbenches/writing/WORKBENCH.md`）：tools 全量、deny 收走 shell 与 worktree、dock 是手稿、tabs 是手稿与文件。

## 3. 包从哪来

- 内置六个（general / chat / coding / writing / ptc / creator）用 include_str! 编进二进制，永远可达，目录里 builtin 为 true。它们是 `workbenches/general/WORKBENCH.md` 这样的真实文件，不是代码里的字符串常量。`ptc` 是 PTC 模式预设，`creator` 是创造模式，均通过下面的插件机制组合能力。
- 扫描根来自配置的 workbench.roots，默认是数据目录下的 workbenches/，与技能、专家名册同一套规矩。**第一个扫出非空结果的根**按 slug 覆盖内置包，不是替换整个集合：用户自己写一个 coding，替换的是内置 coding，general、chat 与 writing 还在。
- 读不出来的根记一条 note，指名路径与拒绝理由，然后继续下一个根。操作者写了包，就该知道它被拒绝了，而不是看着它安静消失。
- 仓库里的 workbenches/ 是内置包的**源文件**，不是运行时扫描根。二进制装到别的机器上就没有仓库，运行时也没有「仓库根」这个概念；技能与专家名册同样只认配置根。要改内置包，把改好的包放进配置根。

### 3.1 从界面保存一个定义

设置页的“智能体定义”不是另一套对象，而是同一份 WORKBENCH.md 的编辑器。`POST /api/workbenches` 新建，
`GET/PUT/DELETE /api/workbenches/{slug}` 读、改、删；保存时先按同一套解析器校验，再写临时文件并
rename 到 `<root>/<slug>/WORKBENCH.md`，所以一个坏定义不会留下半份文件。删除只允许用户包：
内置包没有文件，含其他文件的目录也拒绝删除。

保存成功后进程内的扫描结果会重载并推进能力纪元，下一次宿主构建（下一轮对话或新会话）就能选中新定义，不需要重启宿主。slug 是身份，
保存时不能改名；要换身份就克隆一个新包。

### 3.2 统一插件体系：模式组合插件

心智只有两层：

- **插件 = 能力包**。内置预设模块在 `crates/workbench/src/plugins.rs`（id、说明、工具元数据、提示词追加段、
  运行模式）；外部插件是 `<dataDir>/plugins/<name>/plugin.json` 或 `<dataDir>/market/bundles/` 下的包，
  同一个清单里可同时声明 stdio 工具运行时与 `contributes.ui` 界面面板（入口相对 `<name>/ui/`）。旧的
  `<dataDir>/ui-plugins/<name>/` 扁平布局继续兼容。`h-agent plugin new <name> --ui` 生成带面板的骨架。
- **模式 = 角色提示词 + 工具策略 + `plugins:` 装配清单**。frontmatter 的 `plugins: [files, shell, ptc-root, my-plugin]`
  既可写内置 id，也可写合法外部插件名（`^[a-z0-9][a-z0-9._-]{0,63}$`）。

内置插件在读取包时严格校验；未知格式与重复 id 拒绝。`ptc-root` 要求 `tools` 允许 `run_script` 且 `deny`
不拒绝它，否则按 `BadToolList` 拒绝；运行时会开启脚本引擎并切到根工具面。外部插件由运行时按模式激活：
活跃集合是全局 `plugins.enabled` 与当前模式 `external_plugins()` 的并集；仅当非空才启动插件宿主。被当前模式
引用的插件缺失或加载失败立即拒绝构建（`workbench "<slug>" requires plugin "<name>", which failed to load: …`），
不会静默少工具。插件工具以 `<plugin>.<tool>` 注册并走动作审批；显式 `tools` 白名单会把插件声明的工具并入
（`effective_tools_with_external`），`deny` 仍然最后减。插件声明的提示词节（需 `read_prompt` 权限）追加在
系统提示词尾部。模式级插件 `config` 尚未实现，当前语义是「列入即启用、不列入即禁用」。

`GET /api/plugins` 给出统一目录（内置 `builtin`、进程插件 `process`、市集包 `market`、纯界面 `ui`）并带全局 `enabled` 状态，
发现不启动进程，与内置同名的外部包不覆盖内置而记入 `errors`；`WorkbenchDetail.pluginDetails` 逐项解析模式
引用的插件并标注 `source/status/version/permissions/ui`。`POST /api/plugins/reload` 重扫模式根与插件根并推进
能力纪元；`POST /api/plugins/{name}/enable|disable` 在共享配置锁下改写 `config.json` 的 `plugins.enabled`，
只作用于进程/市集插件，模式 `plugins:` 的显式引用仍是该模式内的硬要求。Web 宿主每轮构建前还会比较能力文件指纹（模式文件、插件清单与资源、界面面板、技能文件），
因此创造模式直接写文件的改动下一轮对话自动生效，无需重启。设置页“插件”提供列表、全局开关与一键重扫，
“智能体定义”的“查看配置”展示 `pluginDetails` 与 `resolvedPrompt`，编辑器保留并编辑 `plugins` 字段。

## 4. 工具怎么被收窄

顺序是：本构建注册的工具 → 按 tools 白名单收窄（["*"] 等于全量）→ 按 deny 减。**deny 赢 allow**。

- 过滤发生在 team 与 subagent 两个桥注册**之前**（`crates/runtime/src/wiring/mod.rs`）。那两个桥把同一个注册表交给子代理执行器，晚过滤等于被 deny 的工具经子代理原样回来。
- 包点名了本构建没有的工具，这一轮**直接失败**，文案形如 workbench "coding" requires tool "exec", which this build does not provide。不静默少给：一个永远失败的工具比一个缺了的工具更难发现。
- goal 模式有一个例外：`goal_end` 即使不在白名单里也追加回来，并记一条 note。目标模式下没有它就收不了尾，而「收不了尾」比「多一个工具」更坏。
- 装配末尾再核对一次白名单里的每个名字都还在注册表里，抓的是 team / subagent 建失败的情形。
- **包只减工具，从不授权。** 沙箱与审批仍是进程级的两个开关，deny 不是沙箱：写作包收走 shell 之后，agent 仍然能写文件，那是策略与审批管的事。
- `--no-tools` 与过滤不冲突：它给 agent 传一个空的执行器，注册表照常装配。
- **`search: true` + `core: [...]` 是第二层收窄**：只把 `core` 里的工具和 `tool_search` 直接广告给模型；其余工具由模型搜索命中后，在下一步追加到工具列表。`core` 必须是 `tools` 的子集，`search: true` 时不能为空；`batch` 不进入核心，也不进入搜索结果。这样工具定义的前缀在未搜索时保持稳定，搜索只增加本轮后面的工具，不会每轮按用户问题重排整个工具数组。
- **`coding` 与 `general` 是这条规则的使用者**：`coding` 的核心是文件读写、`fs_glob`/`fs_grep`、`shell`、`environment`、`verify`、`todo_write`、`present`，再加上 `subagent`；`general` 的核心是跨行业常用的文件、Shell、网页、图片/PDF/媒体、数据检查与交付工具，`repo_map`/`worktree`/`verify`/`lsp` 这类编码长尾仍走 `tool_search`。`subagent` 只在配置真的启用 `subagent.maxDepth` 时才注册（默认 `subagent.maxDepth=2`，设为 0 即关闭），所以关闭时核心名单里虽然有它、工具数组里也不会多出 schema；启用时它直接可见，省掉主 agent 每次派工前先 `tool_search` 的一轮。
- **search 也下沉到子代理**：`subagent` 与 team worker 继承当前包的 `search`/`core`。子代理仍先按自己的 `ToolFilter` 过滤父工具，再只广告 core + `tool_search`；系统提示里的目录在同一份过滤结果上生成，因此不会列出一个它调用不到的工具。嵌套的 `subagent` 与结构化输出的 `structured_output` 始终留在 core，避免收窄工具时把派工或收尾能力一起藏掉。
- **审批只在宿主显式注入时下沉**：子代理默认没有 approver，遇到 `Decision::Ask` 仍然 fail closed（`no_approver`），不会替操作者点头。CLI 仅在 `--approve=always` 下通过 `BuildOptions::child_approver` 注入常驻自动批准器；Web 注入 `WebChildApprover`，它把 child 的请求写进父会话日志（`from:"subagent"`，归属父回合），浏览器批准后子代理继续。父执行器对 child 已批准的同一调用不再二次询问（`run_in_preapproved`），但保留 `Deny` 复核。`prompt` 仍不继承审批。

## 5. 提示词怎么组装

组装是纯函数（无时钟、无文件系统），两次调用字节相同：先一行 workbench 标记注释，空行，然后是包的正文；`search: true` 的包再接一段从工具注册表生成的原生工具目录（只列非 core 的名字和一句话，不加载 schema）；如果还有额外指令（chat 的 `--system`、web 启动时的 system），用一条分隔线接在下面。

- 组装结果作为**第一条模型消息**发送，并裁剪到 128 KiB 记进 `session/start` 的 system（超长时带 systemTruncated 与 systemBytes）。旧的 CLI 契约写的「不记进日志」与代码不符，这次一并纠正。
- 每轮从包重建，从不从日志重放。所以改包影响之后的轮次，不改历史。
- **`tools: []` 的包是纯对话包，不注入项目 `AGENTS.md`/`CLAUDE.md`。** 仓库指令描述的是怎么改这棵树；一轮纯问答既没有工具也不需要它，注入只会把两万 token 的固定开销带回来。`chat` 包就是这条规则的唯一使用者。
- web 此前完全没有系统提示词；接上工作台之后它有了。这是一个行为变化，不是修 bug。

## 6. 会话跑在哪个包下：日志说了算

- `session/start` 可以带 workbench；之后每条 `workbench/switch` 覆盖前一条，**最后一行赢**。
- 投影只折 workbench，不折 from：存了 from 就得决定保留哪一行的 from，而那是读者可以自己算的事。空 slug 被忽略而不是抹掉当前包；重放的行计数但不重复应用（`crates/session/src/history/projection.rs`）。
- 字段缺失意味着**没记录**，不是 general。进程默认 general 由进程决定，读者不得发明默认值。
- 日志存在但读不出来是**拒绝**，不是回落。回落会把不受限的 general 交给这一轮：一个记着 writing（没有 shell）的会话，会因为历史读不出来而拿回 shell。这是唯一绝不能失败的方向。
- chat 的 flag 校验在任何文件访问之前，因为契约承诺用法错误（退出码 2）不留下会话文件；日志折叠留在打开日志之后，因为记录过的包赢过 flag。
- web 的常驻 host 按会话**且按 slug** 缓存。slug 变了就丢掉旧 host（连带关掉它的 MCP 与插件子进程）重建，而不是继续端出旧工具集与旧提示词。能力纪元（设置页保存/重扫）或能力文件指纹（模式、插件、界面面板、技能文件）变化同样淘汰旧 host，下一轮重建。

## 7. 界面声明

| 包 | dock | tabs | 工具 |
| --- | --- | --- | --- |
| general | none | files, terminal | 核心 + `tool_search` |
| chat | none | 空 | 空 |
| coding | files | files, terminal | 核心 + `tool_search` |
| writing | manuscript | manuscript, files | 全量减 shell、worktree |
| ptc | files | files, terminal | 全量，根模式只暴露 run_script |
| creator | files | files, terminal | 全量；创造插件与模式 |

dock 是这个工作台默认打开的右栏页，tabs 是它的停靠面允许展示的集合。两者都是**给前端的声明，不是权限**：一个包声明了 terminal 不等于这个会话能跑命令。

右栏的「计划」页不由包声明，而是所有工作台共有的：它读会话日志里最新一次成功的 `todo_write` 调用，按 `pending` / `in_progress` / `completed` 显示步骤与完成度。计划是会话事实，不是包的停靠能力；把它塞进 `tabs` 会让一个纯写作包看起来也“声明”了计划，而它其实只是同样有日志。包 `tabs` 仍只控制文件、终端、手稿三类占用者。浏览器页同样不由包声明，前端用 `withGlobalDockTabs` 把它作为全局页签追加在所有包页签之后；它不改变后端对 `tabs` 的白名单。

## 8. 已补上的与仍未做的（如实）

这一节按时间追加：先列已经补上的，末尾才是仍未做的；不要只看标题就把它当成一张待办清单。

- **已补上的（前端阶段一/二）**（归属与逐件差异见 [16-chat-ui-port.md](16-chat-ui-port.md)）：三列外壳与受控列宽、设计令牌与亮暗主题、左栏导航、新建会话页（按包建会话）、会话头部与工作台切换器、外观设置页、右栏停靠 chrome、文件/终端/手稿三条包声明页、跨包计划页与计划摘要条、改动页的 diff + 终端双区、回合尾的本轮改动摘要与精准定位、旧 Transcript 回退路径的改动行、命令与上下文八件的接线、停靠开合/页签与右栏宽度的本地记忆、左栏版本号、自建全局浏览器页签、结构化附件与图片通路。双区里的整页终端和下区终端同属一个每会话 `TerminalStore`：一条 socket、一份日志，面板卸载不停止共享连接，路由切换才停。**仍未做**：中列对话的完整呈现层重构（未搬项见 [16-chat-ui-port.md](16-chat-ui-port.md) §7）、词条收编。长会话 older 分页已在 `web/src/api/core/stream.ts` 实现，不再列为未做。
- **skills 与 experts 已生效**：`pack.skills` / `pack.experts` 非空时，装配层只把列出的技能交给 `skill` 工具、只把列出的专家交给 `expert` 工具；空数组表示「不限制」，不是「全部禁用」。包名了本机没有的 slug 会在启动诊断里报出来，不会被静默当成空名册。团队只有在协调者与全部成员都被保留时才留下，避免提示词点名一个调用不到的成员。（写作时为四个，现为六个）都没有写这两个字段，因此行为不变。
- **`tool_search` 长尾加载已生效（coding 与 general）**：`crates/agent/src/loop/search.rs` 的 `SearchingRunner` 只广告 `core` + `tool_search`；搜索命中后在下一步追加完整 `ToolSpec`，模型直接调用，调用仍走原执行器，策略、审批与工具钩子看到的是真实工具名。`batch` 不进入核心，也不进入搜索结果；未加载的工具直接被拒，并提示先搜索。`tool_search {"list": true}` 只返回长尾工具名和一句话，不加载任何东西；搜索索引还为内置工具收了中文能力词（如 `仓库结构`、`看图`、`联网搜索`），只影响搜索，不改变 `repo_map` 这类 wire name。`search: true` 的包还会在包正文后得到一份从注册表生成的同名目录：core 已直接可用所以不重复，MCP/plugin 等目录外工具仍走 `list`；目录随本机构建变化，不靠手写维护。子代理与 team worker 继承同一套 search，但目录按它自己的 `ToolFilter` 过滤结果生成，见 §4。宿主不需要自己包 `SearchingRunner`：`runtime.runner()` 按包自动包好，配套的目录在 `runtime.as_wired().system(base)` 里，CLI 的两个入口也用同一条路。
- 能力面报告（GET /api/control/capabilities.ts）没有加工作台段；目录走独立的 GET /api/workspace/workbenches.ts（契约 §4.24）。理由：能力面回答「本构建能不能」，目录回答「本进程提供哪些包」，读者不同，少改一处冻结契约。目录同时携带 `approvals` / `defaultApprove`，让新建会话页只能在本进程启动参数允许的范围内选更严的审批模式；它不改变工作台，也不放开沙箱。
- 包不热重载：改配置根里的包要重启进程，改内置包要重新编译。
- 工作台不改沙箱与审批。（早期这里还记着「不按工作台加载插件」；该能力后来已补上：`plugins:` 字段与模式级插件见 §3.2。）
- 手稿页的连续性检查未做；阶段三先只做手稿与字数。

## 9. 怎么验

本机实测（Windows，MSVC，离线）：

| 命令 | 结果 |
| --- | --- |
| cargo test -p h-agent-workbench --offline | 39 + 26 passed |
| cargo test -p h-agent-session --offline | 30 passed（含 5 条工作台折叠用例） |
| cargo test -p h-agent-core --offline | 契约 19 + 一致性 3 + 3 passed |
| cargo test -p h-agent-cli --offline --lib | 213 passed（含两条 flag 拼写单测） |
| cargo test -p h-agent-e2e --offline | 7 passed |
| cargo test -p h-agent-server --offline --test workbench_route | 7 passed |

两条 e2e 用例是这件事的判据，不是数个数：

- 写作包真的收走了 shell：同一个数据目录先跑默认包做对照（断言默认包**有** shell，否则「没有 shell」可能是空证明），再跑写作包，断言会话起始行记着 writing、被收走的工具非空且不含 shell、第一条系统消息带着写作包的标记。
- 未知 slug 是退出码 2，且数据目录里没有任何会话文件。

服务端两条路由的判据在 `crates/server/tests/workbench_route.rs`（7 条）。它们用裸 TCP 发 HTTP，因为这一层要验的就是状态码与信封本身，而不是某个客户端库怎么解释它：

| 用例 | 它钉住的事 |
| --- | --- |
| 目录 | 三包按 slug 排序、**不含提示词正文**、写作包的 dock 与 deny、POST 是 405 |
| 空目录 | 没接线的目录拒绝每个具名 slug（400 带 known 为空），省略字段仍能建会话，且 detail 里没有 workbench 键 |
| 建会话 | 未知 slug 400 带 known；选中的包写进会话起始行；省略时用服务器默认 |
| 切换校验 | 缺键 428、空 slug 422、未知 slug 400、未知会话 404，且每次拒绝之后日志里没有多出来的行 |
| 重放 | 201 带 from 与 seq；同键重放 200 同 body 同 seq、磁盘只有一行；**第二次切换之后再重放第一个键，body 仍是那一行记下的** |
| 轮在跑 | 409 带 details.turn；那一轮结束之后同一个切换 201 |

最后那条重放用例抓到一个真缺陷：重放原本用「今天折叠出来的状态」重算 `from`，于是先切编程再切写作、之后重放第一个键，会拿到一个与原响应不同的 body。同一个幂等键返回两个 body，调用方两个都不能信。修法是重放时按 seq 把那一行读回来，body 取自记录；读不回来就 500，而不是编一个。

真机另跑了一轮 29 条断言（`h-agent web` 加一个把每次请求记下来的假 provider），全过。其中三条是上面那层测试给不了的：

- 目录、建会话、切换、重放、409、轮后切换在真实 HTTP 上的状态码与信封；
- 假 provider 记下的工具清单：默认包与编程包各 14 个工具（含 shell 与 worktree），写作包 12 个、两者都不在；这条是当时 `general` 还广告全量 schema 的快照，现在 `general` 也走核心 + `tool_search`。
- 切换之后同一会话的第二轮，系统消息换成了新包的正文，而历史仍然照旧重放（角色序列 system、user、assistant、user）——这证明常驻 host 真的按新 slug 重建了，而不是只改了投影里的一个字符串。

全量门禁：`check.ps1` ok，`cargo test --workspace --offline` 117 套 1621 passed / 0 failed（这件事之前是 113 套 1540）；web 42 文件 413 passed，`tsc --noEmit` 干净。这里的 web 数字是后端那次提交时的基线；前端阶段二三四落地之后是 **57 文件 626 passed**，另有真机探针三组（外壳 58、停靠与手稿 31、设置页与过程三档 22）全过，见 [16-chat-ui-port.md](16-chat-ui-port.md) §6。
