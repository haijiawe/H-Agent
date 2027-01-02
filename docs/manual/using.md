# 使用与能力

> 本页按能力说明 agent 能做什么：工具、沙箱、目标、技能、子代理、工作台与界面。
> 返回 [手册总览](../manual.md)｜上一篇 [概述与快速开始](overview.md)｜下一篇 [架构与安全](architecture.md)

## 5. 能力清单

### 5.1 内置工具

本构建在本地无条件注册的固定二十七个（`GET /api/control/capabilities.ts` 返回这份无条件清单）；`--ssh-fs` 把文件工具换成远端实现，成员另算（`data_inspect`、`data_query`、`chart` 与五个 `office_*` 工具只在本地，远端集合里没有它们）：

| 工具 | 做什么 |
| --- | --- |
| `fs_read` | 读工作区里的文件；可对一次工作区外读取请求审批 |
| `fs_write` | 写工作区里的文件；可对一次工作区外写入请求审批；写盘前自动快照 |
| `fs_edit` | 按精确匹配替换文件里的一段文字；可对一次工作区外修改请求审批；写盘前自动快照 |
| `fs_apply_patch` | 用 Codex 风格补丁协调地改多个文件；先试应用，全部通过才写盘；路径必须留在工作区；写盘前自动快照 |
| `fs_glob` | 按通配符找文件；可对一次工作区外搜索请求审批 |
| `fs_grep` | 按正则搜索文件内容；可对一次工作区外搜索请求审批 |
| `read_image` | 把一张图片读进对话；`ocr:true` 时不附图片，改走本机 OCR 命令（默认 `tesseract {input} stdout -l {lang} tsv`，可用 `H_AGENT_OCR_CMD` 覆盖，命令必须含 `{input}`；`lang` 默认 `eng`，如 `eng+chi_sim`），返回逐行文本、像素坐标框与置信度（文本上限 40000 字符并标 `truncated`）；缺引擎报 `ocr_unavailable`、命令失败或非 TSV 报 `ocr_failed`，受限模式下 OCR 会 ask；可对一次工作区外读取请求审批 |
| `read_pdf` | 提取 PDF 的文本层，可用 `pages` 选页、`max_chars` 限预算；加密文件拒绝，扫描件明确说没有文本；不做 OCR、解密或页面渲染 |
| `data_inspect` | 描述一张表而不是查询：读 ≤32 MiB 的 CSV/TSV/JSON/JSONL/Markdown 表（更大的 CSV/TSV/JSONL/NDJSON 逐行流式读前 50000 行并标前缀），或用只读连接读 SQLite 表/视图（`table` 可选，默认第一张用户表，最多 50000 行并标明前缀）；返回行列数、列名、推断类型、空值计数、数值列 IQR 异常值摘要（`meta.outliers`）与有界样本（`rows` 默认 8、上限 50）；只在本地注册 |
| `data_query` | 查询同一批 CSV/TSV/JSON/JSONL/Markdown 表或 SQLite 表/视图（超过 32 MiB 的 CSV/TSV/JSONL/NDJSON 流式读前 50000 行前缀）：`where` 过滤（`= != < <= > >= contains in empty not_empty`）、`groupBy` + `aggregates`（`count`/`count_distinct`/`sum`/`avg`/`min`/`max`/`median`）、`select`、`sort`、`limit`/`offset`；SQLite 也可用 `sql` 传单条只读 `SELECT`/`WITH`（5 秒超时、最多 50000 行并标 `truncated`、`meta.sql` 回显）；默认输出对齐文本表，`format` 可选 `json`/`csv`/`markdown`，每次最多返回 500 行；只读、不写文件，只在本地注册 |
| `chart` | 纯 Rust 把柱状/折线/面积/饼图（`bar`/`line`/`area`/`pie`，数据来自内联 `labels`+`values`/`series` 或 `file`+`x`/`y`）或流程图（`flow`，有序 `steps` 画成带箭头的框）写成独立 SVG 或 PNG 文件（按扩展名）；不启动浏览器、不依赖绘图库；PNG 文本用内置 ASCII 字体，非 ASCII 标签会画成占位框，中文标签请用 SVG；只写一个新文件，已存在时除非 `overwrite:true` 否则拒绝；只在本地注册 |
| `office_read` | 用原生 OOXML 读取 DOCX/XLSX/PPTX 并返回 JSON 摘要：段落/表格/页眉页脚/批注、工作表单元格（公式保留字符串，不重算，可用 `sheet` 选表）、幻灯片文字与备注；只读、不转换 PDF/ODT、不渲染页面；只在本地注册 |
| `office_write` | 用原生 OOXML 按 JSON 规格创建 DOCX/XLSX/PPTX：DOCX 文本块/表格/图片/页眉页脚/批注或模板占位符填充、XLSX 工作表（列宽/表头加粗/冻结首行）、PPTX 标题/要点/演讲者备注；默认拒绝覆盖已有文件（需 `overwrite:true`）；只在本地注册 |
| `office_edit` | 原地替换现有 DOCX/XLSX/PPTX 文本元素里的 `find` 为 `replace`，其余包内部件逐字节保留；同一段落/富文本组内多个文本节点拼起来匹配（跨 run），不跨段落；返回替换数与改动部件数；只在本地注册 |
| `office_merge` | 用原生 OOXML 合并两个以上 DOCX、XLSX 或 PPTX。DOCX：保留首个输入的完整包，把后续文档的段落与表格追加到末尾并为每个追加文档保留独立节；图片、外部超链接、批注、页眉页脚会复制部件并重绑关系，不同样式定义导入为 `MergedN_<styleId>`（一致的样式复用），批注 id 重新编号，追加文档书签 id/名称会重映射且内部超链接 `w:anchor` 同步改写，脚注/尾注部件会合并、正 id 重编号且正文引用同步改写（缺失的部件/关系会补建），域（简单域与复杂域）与正文节内分节符原样保留并重绑其页眉页脚关系，修订 `w:ins`/`w:del` 保留并统一重编号（正文、批注、脚注/尾注与页眉页脚），编号部件合并重编号并同步正文 `w:numId`；文本框/VML `w:pict`/`mc:AlternateContent` 保留并补齐根命名空间，嵌入对象复制 `word/embeddings/*` 部件并重绑关系，图片项目符号会复制其图片并重编号；XLSX：保留首个工作簿，把后续工作表按工作簿顺序追加，重名加数字后缀、共享字符串追加并重映射索引，单元格/行/列样式与数字格式导入基础 `xl/styles.xml`（冲突主题或自定义索引色拒绝），外部超链接及其工作表关系部件随表复制、同表 `location` 链接保留（指向其它表的 `location` 拒绝），表格部件复制到 `xl/tables/tableN.xml` 并重新分配 id、重名表名加后缀（带查询表关系的表格拒绝），带图片/批注/数据校验/跨表公式等富部件的追加表返回 `office_unsupported`；PPTX：保留首个演示文稿，按演示顺序追加幻灯片（同名版式复用基础版式，否则复制其版式、母版与主题）并复制图片/备注/图表（图表同时复制嵌入工作簿与图表样式/配色部件），SmartArt、音视频、OLE 等关系返回 `office_unsupported`；默认拒绝覆盖已有输出（需 `overwrite:true`）；只在本地注册 |
| `office_split` | 把 DOCX/PPTX/XLSX 拆成 `stem-01.<ext>`、`stem-02.<ext>`…：DOCX 默认按标题级别（`level` 1–6，默认 1），或 `by:"blocks"` 配 `blocks:N` 按固定顶层块数切分；PPTX/XLSX 默认按演示/工作簿顺序每页或每表一卷，或 `by:"blocks"` 配 `blocks:N` 每卷 N 页/N 表；每卷保留原包全部部件；默认拒绝覆盖已有分卷（需 `overwrite:true`）；只在本地注册 |
| `read_media` | 读音频/视频的容器、时长、编码与分辨率（WAV/MP3/FLAC/OGG/MP4/MOV/M4A/MKV/WebM/AVI/FLV/ASF/WMV/MPEG-TS）；`frames` 需操作者 ffmpeg（1–12 张，单帧 ≤8 MiB、合计 ≤16 MiB），`transcript` 需 `H_AGENT_ASR_CMD`，缺引擎时明确报不可用，受限模式下这两个动作会 ask；`attach` 把整个文件（≤8 MiB）作为 Audio/Video part 交给支持的线路 |
| `video_understand` | 只在本地面注册（`--ssh-fs` 不注册）；读本地 MP4/MOV、MKV/WebM、AVI、FLV、ASF/WMV、MPEG-TS 容器信息，经操作者 ffmpeg 按时间点抽最多 12 帧（默认 4，`frames:0` 仅元数据）作为 image part 交给模型，有音频轨且配置 `H_AGENT_ASR_CMD` 时默认附 `transcribe` 转写；`question` 可选回显；缺 ffmpeg 报 `media_decoder_unavailable`、缺 ASR 报 `asr_unavailable`、无视频轨或参数越界报 `bad_args`、坏容器报 `media_malformed`；仅元数据受限模式 allow，抽帧/转写受限模式 ask、`full-access` allow；不内置视频模型、不编造描述 |
| `image_gen` | 本地面且配置了 `H_AGENT_IMAGE_CMD`（远端 `--ssh-fs` 不注册）；按 `prompt` 生成或带 `input` 编辑图片，模板必填 `{prompt}`/`{path}`，可选 `{input}`/`{negative}`/`{width}`/`{height}`/`{seed}`；输出走同目录临时文件，校验为真实图片（≤64 MiB）后才发布，`.png/.jpg/.jpeg/.webp`；已有目标需 `overwrite:true`，缺命令报 `image_unavailable`、引擎或输出失败报 `image_failed`、目标已存在报 `image_exists`；受限模式下 `workspace-write` ask、`read-only` deny、`full-access` allow |
| `shell` | 在工作区里跑一条命令；可请求一次审批后的无沙箱执行，输出受截断限制 |
| `todo_write` | 维护本轮的任务清单 |
| `progress` | 给操作者写一行长任务进展；只进会话日志，不进下一轮的模型历史 |
| `environment` | 读 `.h-agent/environment.json` 里声明的 setup / maintenance / verify 命令，只读不执行 |
| `verify` | 真正运行 `.h-agent/environment.json` 的 verify.test/lint/build；失败返回 `verify_failed`，声明存在但所选组没有命令返回 `verify_unavailable`，缺清单返回 `ok` 且 `meta.verified=false`，都不把“没声明”说成通过；带 `require:["test","lint","build"]` 时，任一必需组没有命令返回 `verify_incomplete` 且 `verified=false`；`--ssh-fs` 下从远端读同一份清单并在远端执行 |
| `present` | 把一个文件交给操作者（登记路径，不改内容） |
| `worktree` | 在 git 里建、列、删、合并、回收工作树；`merge` 要求父/子树 clean，`reclaim` 只删已合并且 clean 的树；同时识别 `<dataDir>/worktrees` 下的子代理工作树，合并/回收按子树的真实分支名操作 |
| `checkpoint` | 在 `.h-agent/checkpoints/` 里建/列/恢复/丢弃工作区快照；文件工具写盘前自动调用，恢复是破坏性动作 |
| `repo_map` | 只读地把工作区的定义与文件排成一张有预算的结构图；启发式，不是编译器索引 |

`checkpoint` 的自动快照最多 64 个文件、单文件 32 MiB、合计 128 MiB，保留最近 64 份；快照外置在
工作区里，但事件日志仍是唯一真相。`fs_write`/`fs_edit` 对“已批准的工作区外写”不快照，结果
`meta.checkpointSkipped` 写 `outside_workspace`，因为快照只存工作区相对路径。`repo_map` 扫描
源码扩展名，跳过 `.git`/`target`/`node_modules` 等目录，按引用计数与 `focus` 排序；`maxFiles`
是展示上限，不是提前停止扫描的文件数上限，扫描本身受 64 MiB / 20 秒预算约束。

`.h-agent/environment.json` 是仓库自己的环境声明，不是可执行配置：

```json
{
  "version": 1,
  "setup": ["npm ci"],
  "maintenance": ["npm ci"],
  "verify": {
    "test": ["npm test"],
    "lint": ["npm run lint"],
    "build": ["npm run build"]
  },
  "notes": "Node 22; use npm."
}
```

`version` 必须是 `1`；未知版本会被拒绝，而不是被静默忽略。`environment` 工具只把这些
命令读给模型，执行仍走 `shell`，所以沙箱和审批规则照常生效。文件不存在是正常答案，
模型应当说“没有声明”，而不是猜 `npm test` 或 `pytest`。

操作者要让这些声明真的跑起来时用 `h-agent verify`：它按 `test` → `lint` → `build` 的顺序
逐条启动进程，仍然经过 `shell` 的危险检查与同一个沙箱；非零退出或沙箱拒绝都算失败，所有
选中命令都会跑完再汇总。`--dry-run` 只列计划，`--json` 给机器读的报告；`--remote-check`
只跑共享树探测并退出（不要求清单，必须与 `--ssh`/`--ssh-workspace` 同用），适合在
CI 或挂载变更后先确认两边仍是同一棵活树。它不审批、不升级，因为命令是操作者主动要求
跑的；清单缺失或某段为空退 `1`，而不是假装通过。

`verify` 工具另有 `require` 参数：`{"require":["test","lint","build"]}` 要求这三个组都
必须声明并全部通过；缺任一组返回 `verify_incomplete`，`meta.verified=false`，不会把
“没声明”混进通过里。它不能和收窄的 `only` 同时用——`require` 是整项目的门禁，不是
单组检查。新建项目的默认规则要求用这个形式收尾；`h-agent verify` CLI 的 `--only` 仍是
单组运行，不做整项目声明完整性判断。

`verify.afterEdit=true` 时，`fs_write`、`fs_edit`、`fs_apply_patch` 成功后会再走一次同一个
`verify` 工具；`verify.only` 默认 `test`，可选 `all`/`test`/`lint`/`build`。验证输出附在编辑
结果后面，验证失败不会把已经成功的编辑改写成失败；没有 `.h-agent/environment.json` 时只记
`meta.autoVerify.ran=false`，不制造一条“已通过”。子代理与 team worker 也继承这个行为，但只在
子代理自己的工具过滤结果里仍然有 `verify` 时；如果 persona/descriptor 没允许 `verify`，它不会
绕过过滤去跑。这是操作者显式打开的选项，默认关闭。

`h-agent pr --session <id>` 把同一份验证结果和会话、git 变更合成一份 PR 草稿：默认只读，
只读会话日志与 `git status`/`--stat`（可选 `--diff` 摘录）；带 `--verify` 时才启动进程，
且仍走上面的同一套沙箱。`--publish` 是显式的写入路径：工作树必须干净、`--base` 必须是
一个分支而不是 `HEAD`，token 来自 `GITHUB_PAT`/`GITHUB_TOKEN`/`GH_TOKEN` 或
`H_AGENT_CREDENTIALS` 文件；同一个 token 也用于 HTTPS push（通过子进程的 Git
`http.extraheader`，不进 argv），它在 `HEAD` 处创建 `--branch`（不切换、不 commit、不 force），
推送后用 GitHub REST 创建 PR。验证失败或工作树脏都会在推送前停下；推送成功但 API 失败时
分支已在远端，报告会把两件事分开说。`--json` 的 `markdown` 字段就是那份草稿，`publish`
记录推送与 PR 结果。

另有若干**条件工具**，只有对应能力被配置时才注册——缺一个工具是可发现的，
一个永远失败的工具不是：

| 工具 | 出现的条件 |
| --- | --- |
| `job` | 本机有执行沙箱且不是远端文件模式 |
| `session_trace` | 这一轮有会话日志 |
| `ask_user` | 这一轮配置了提问通道 |
| `goal_end` | 会话在目标模式（目标模式下即使工作台白名单没写它，也会追加回来） |
| `browser_check` | 本机有 Node 22 与 Edge/Chrome/Chromium |
| `browser_session` | 同上；持久会话只在本机，进程重启即失 |
| `lsp` | 配置了 `lsp.servers` 且至少一个服务器的命令可找到 |
| `pty` | Windows/Unix + `full-access`（受约束模式装不进 PTY 进程） |
| `computer` | Windows + `full-access`；多显示器枚举与按显示器抓屏、窗口枚举/聚焦与鼠标键盘输入 |
| `web_fetch` | 配置了 `net`（可选 `headers` 显式请求头，或 `auth` 指向 `h-agent auth browser login` 保存的浏览器登录 profile；两者不能同时传 Cookie；非 raw 的薄壳 HTML（静态正文不足 400 非空白字符且含 script/iframe/声明式 shadow root）在本机 Node 22 + Chromium 可用时先用无头浏览器渲染（加载后最多 6 步有界滚动触发懒加载，并在最多 5s 内等待网络空闲与 DOM 稳定），把开放与封闭 shadow root（JS 创建的封闭根由加载前钩子记录、声明式 `<template shadowrootmode="closed">` 由 CDP DOM 穿透读取，均覆盖顶层与跨源 iframe 目标）、同源 iframe 与最多 8 个嵌套跨源 iframe 拼平后再输出（调用方请求头只作用于顶层源文档与同源文档，不发给跨源脚本/iframe），meta 记 `rendered`/`shadowRoots`/`frames`，`raw=true` 或自动渲染失败保持静态文本；可选 `actions`（1–16 步，每步 action 为 wait/click/type/press，可选 selector/text/key 与 timeoutMs 100–5000，总预算 8s）在 2xx HTML 且 raw=false 时强制进入无头浏览器：选择器在顶层文档、开放 shadow root 与同源/`srcdoc` iframe 文档中广度优先查找（含嵌套；不进入封闭 shadow root 与跨源 iframe），wait 等待选择器可见并可附待出现文本（文本也聚合这些文档），click/type 先等待目标可见，type 支持 input/textarea/contenteditable 并触发 input/change，press 支持 Enter/Tab/Escape/方向键等命名键与单字符，点击/按键后复查导航仍限于 http(s)；显式动作失败不再静默回退而返回 `web_render_failed` 错误码，成功时 meta 另记 `actions` 步数） |
| `web_search` | 配置了搜索提供方 |
| `research` | 同 `web_search`（默认两轮编排：先读首轮来源，再由当前模型根据原问题与首轮节选自主提出最多 2 条后续查询补齐 `maxSources`（宿主模型调用失败或返回非法 JSON 时回退词项启发式，报告 Notes 与 `meta.plannerFallback` 会标明），`rounds:1` 回退单轮；命中先由模型语义评判按标题/URL/摘要排序（每条查询前 4 个候选），抓取后由模型按标题/URL/节选给每个成功来源评 0-10 语义质量分（`Quality: N/10 (label; model semantic)`），模型不可用/非法 JSON/质量分未覆盖全部来源时回退域名类别与结构启发式并标 `meta.rankingSource`/`meta.qualitySource`/`meta.judgeFallback`；配置 `search.fallbacks` 时每条查询同时查主后端与最多 4 个 fallback，按 URL 合并命中并标 `Search engines`，合并后按域名类别预排序（政府/教育/军政/政府间域名优先，其次 Wikipedia 与参考文档，HTTPS 同类别加分，同分保持原顺序），单个后端失败不影响其余后端；产出带 URL/抓取时间/标题/节选的 Markdown 报告；PDF 来源读文本层并标出页数，扫描件/加密件记为失败；HTML 来源先取正文（优先 `article`/`main` 并清理内部 share/related 等控件，否则去掉 `nav`/`footer`/`aside`/`form` 与注释后做静态 Readability 段落传播打分与兄弟块聚合）再节选；若静态正文不足 400 非空白字符且 HTML 含 `script`/`iframe`/声明式 shadow root，本机有 Node 22 + Chromium 时先用本地无头浏览器渲染（加载后最多 6 步有界滚动触发懒加载，并在最多 5s 内等待网络空闲与 DOM 稳定）并把开放与封闭 shadow root（JS 创建的封闭根由加载前钩子记录、声明式 `<template shadowrootmode="closed">` 由 CDP DOM 穿透读取，均覆盖顶层与跨源 iframe 目标）、同源 iframe 与最多 8 个嵌套跨源 iframe 拼平后再提取（请求头只作用于顶层源文档），报告标 `Rendered` 行与 `meta.renderedSources`，失败则保留静态结果；并另列最多 5 条同站链接，只列不抓，留给 `web_fetch` 跟进；可选 `headers` 显式请求头，或 `auth` 指向 `h-agent auth browser login <url> --profile <name>` 保存的浏览器登录 profile（`<dataDir>/web-auth/<name>.json`），cookie 只在页面抓取时按域/path/secure/过期时间匹配发送，搜索请求不带，跨源重定向丢弃；`h-agent auth browser list|logout` 管理 profile 且从不输出 cookie 值） |
| 子代理桥（`subagent` / `team`） | 注册了 runner |
| `transcribe` | 本地面且配置了 `H_AGENT_ASR_CMD`（远端 `--ssh-fs` 不注册）；按字节 16 MiB / 时长 600s（`chunk_seconds` 10–3600）分段转写，输出每段起止秒与合并全文（40000 字符封顶并标截断），缺命令报 `asr_unavailable`、引擎失败报 `asr_failed`，受限模式下 ask / full-access allow |
| `image_gen` | 本地面且配置了 `H_AGENT_IMAGE_CMD`（远端 `--ssh-fs` 不注册）；生成或编辑图片，模板必填 `{prompt}`/`{path}`（编辑需 `{input}`），临时文件校验通过才发布；缺命令报 `image_unavailable`、引擎/输出失败报 `image_failed`、已有目标报 `image_exists`；`workspace-write` ask、`read-only` deny、`full-access` allow |
| `email` | 配置了 `H_AGENT_EMAIL_ADDRESS`、`H_AGENT_EMAIL_PASSWORD` / `H_AGENT_EMAIL_OAUTH_TOKEN` / 刷新令牌环境（`H_AGENT_EMAIL_OAUTH_REFRESH_TOKEN` + `H_AGENT_EMAIL_OAUTH_TOKEN_URL` + `H_AGENT_EMAIL_OAUTH_CLIENT_ID`，可选 `H_AGENT_EMAIL_OAUTH_CLIENT_SECRET`/`H_AGENT_EMAIL_OAUTH_SCOPE`）或已保存的交互式登录 profile（`h-agent auth email login --provider google|microsoft --client-id <id> [--client-secret <secret>] [--profile <name>] [--tenant <common>] [--device]` 存到 `<dataDir>/email/oauth/<name>.json`，Windows 用 DPAPI 封装、其他平台 0600 明文；`--device` 为 RFC 8628 设备码流程；`H_AGENT_EMAIL_PROFILE` 默认 `default`；显式环境变量优先；静态 token 优先，否则每次工具调用前向 token endpoint 以 `grant_type=refresh_token` 表单换 access_token 并在内存缓存到临近过期）与至少一个 `H_AGENT_EMAIL_IMAP_HOST`/`H_AGENT_EMAIL_SMTP_HOST`（设置 OAuth token 时 IMAP/SMTP 改用 SASL XOAUTH2，不回退密码登录；token/refresh token/client secret 仅接受单行可打印 ASCII，不进入参数/结果/Debug 输出；`H_AGENT_EMAIL_IMAP_SECURITY`/`H_AGENT_EMAIL_SMTP_SECURITY` 可选 `implicit` 默认 993/465、`starttls` 默认 143/587 或显式 `none` 明文默认 143/25 仅限可信本地/测试服务器；可选 `H_AGENT_EMAIL_CA_FILE` 追加私有 PEM 根；`--ssh-fs` 下仍注册）；`list`/`search`/`read`/`attachment` 走 IMAP 只读（`EXAMINE` 与 `BODY.PEEK`，不标已读），`search` 支持 `query` 查询语法（`from:`/`to:`/`subject:`/`body:`/`text:`、`since:`/`before:` `YYYY-MM-DD`、`larger:`/`smaller:` 字节/K/M/G、`seen`/`unseen`/`flagged`/`unflagged`、引号短语与 `-` 否定，空为 ALL），`send` 走 SMTP（密码用 `AUTH LOGIN`，服务器仅宣告 PLAIN 时用 `AUTH PLAIN`；OAuth token 用 `AUTH XOAUTH2 <base64("user=…\x01auth=Bearer …\x01\x01")>`；UTF-8 正文 base64，可选 `html` 生成 `multipart/alternative` 纯文本+HTML 并可用工作区内附件包成 `multipart/mixed`，只给 `html` 时自动派生纯文本回退），`draft` 用 IMAP `APPEND` 写入默认 `Drafts`（同样支持 HTML），`mark`/`move`/`delete` 用 `SELECT` 写已读、移动或删除：`move` 在服务器宣告 `MOVE` 时用 `UID MOVE`，否则回退 `UID COPY`+`UID STORE \Deleted`+expunge（`CAPABILITY` 含 `UIDPLUS` 用 `UID EXPUNGE`，否则 `EXPUNGE`，`meta.mechanism` 记 `move`/`copy+delete`）；`delete` 在 `UIDPLUS` 下用 `UID EXPUNGE`，否则回退邮箱 `EXPUNGE`（`meta.expunge` 记 `uid`/`mailbox`，后者会清理该信箱所有已标 `\Deleted` 的邮件）；主机支持域名、IPv4、方括号 IPv6（如 `[::1]`）与裸 IPv6，`attachment` 把单个附件保存到工作区内 `path`（拒绝绝对路径/`..`/逃逸）；不会静默回退明文，STARTTLS/隐式 TLS 或显式 `none`；凭据不进工具参数，所有模式 ask；IMAP XOAUTH2 两步续行并确认错误 challenge，SMTP 334 错误 challenge 发空行收尾；未做真实账号联调 |

外部动作幂等：MCP 非只读远端工具、`transcribe`、`image_gen` 与 `email` 写动作（`send`/`draft`/`mark`/`move`/`delete`/`attachment`）在本轮同时有会话日志和数据目录时接受可选 `idempotencyKey`（schema 只在有 receipt store 时出现该字段）。同 key 同请求重放返回记录并标 `meta.idempotentReplay=true`，不会再调用远端/外部引擎或再次发信、改信或写附件；`started` 无结果返回 `idempotency_ambiguous`，不同请求复用 key 返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`。MCP 的 `read_tools` 只读工具与 `email` 的读/列/搜动作不接受 key。

`job` 默认仍是进程内的：manifest 与日志留在 `.h-agent/jobs/`，harness 重启后只能把它们
读成 `orphaned`。要在命令之间保住活句柄，显式启动一个工作区宿主：

```text
h-agent job daemon --workspace <dir> --sandbox <mode> [--detach]
h-agent job ensure --workspace <dir> --sandbox <mode>
h-agent job rerun <id> --workspace <dir> --sandbox <mode>
h-agent job kill <id> --workspace <dir> --sandbox <mode>
h-agent job stop --workspace <dir>
h-agent job prune --workspace <dir>
```

它在 `.h-agent/jobs/daemon.json` 原子写入 pid、后端名、实际执行的 sandbox 策略
（模式、额外可写路径、网络开关）与每秒心跳，并消费 `.h-agent/jobs/requests/`
下的请求。只要 pid 活着、心跳不超过五秒、后端与策略都匹配，同一工作区的 `job`
start/kill 就提交给它，后续 harness 能看到 running→killed 的真实状态；只比较后端名
会让 read-only 误用 workspace-write 的守护进程。请求文件绑定目标 daemon 的 pid 与启动
时间；重启后的新 daemon 会丢弃旧实例或旧格式的请求，不会把之前超时的 start/stop 重放
一遍，也不会在换了策略后执行。`h-agent job ensure` 是幂等的初始化/
重启入口：复用策略匹配的活守护进程，manifest 缺失或 pid 已死时启动一个 detached
副本；pid 仍活但心跳过期、manifest 不可读或策略不匹配时拒绝启动第二个。
`h-agent job daemon --detach` 也走同一套复用与拒绝规则。它仍不是操作系统服务：
工具调用不会自动启动它，崩溃后再运行一次 `ensure` 恢复，也没有跨机器协调。
恢复清单里仍是 `running` 的旧作业只有在 run 记录的 owner 仍存活且租约未过期时才会
显示为 running；不会因为工作区里有一个新 daemon 就误认领。终态或孤儿的作业可用
`h-agent job rerun <id>`（或工具 `action=rerun`）按原命令重跑为一个新 job：新 manifest
记 `rerunOf`，旧 manifest/日志保留不动；这不是原地 resume，仍在运行的作业需先 kill。
`h-agent job kill <id>` 与工具 kill 同语义，孤儿作业只会如实报告 orphaned。
`h-agent job stop` 写一个 `stop` 请求并最多等五秒看 pid 退出；超时会说明请求
可能之后仍被执行，不会谎称已经停下。
`h-agent job prune` 清理终态或孤儿的清单、日志、终态 run 记录和过期请求文件；它不会
杀进程，只在守护进程 pid 不存活且没有 live owner 时删除，仍活着的 job 会保留并报告。
`--detach` 在 Windows 与 Unix 都支持（Windows 使用 `DETACHED_PROCESS`，Unix 使用独立
进程组）。

`browser_check` 是 Agent 可调用的浏览器验收，不是通用上网入口：默认只接受 loopback
`http(s)`（`localhost`、`127.0.0.1`、`[::1]`）或工作区内的 `file://` URL，默认模式下
远程 URL 在启动浏览器前就被拒绝；显式传 `allowRemote:true` 才接受普通 `http(s)` 站点，
`file://`、`data:` 等其它 scheme 仍然拒绝，重定向后的最终 URL 也必须是 `http(s)` 且
不带 userinfo。每次调用新建一个无头 Edge/Chrome 的一次性 profile，可以核对
`selectors` 是否可见、`text` 是否出现在 `document.body.innerText`，按顺序执行
`wait`/`click`/`type`/`press`，把截图写到工作区内的路径，并返回控制台错误；默认控制台
有一条 error 就失败，可用 `allowConsole` 放行已知噪声。它在 shell 沙箱之外启动浏览器，
所以在 `read-only` 与 `workspace-write` 下策略是 `ask`，`full-access` 才直接放行。
Node helper 嵌入在二进制里（`crates/tool/src/builtin/web/browser_helper.mjs`），不依赖
Playwright/Puppeteer；`check.ps1 -Browser` 会在 H-Agent 自己的界面门禁之后再跑一次
`cargo run -p h-agent-tool --example browser_check`，证明 Rust 包装、Node helper 与本机
浏览器真的能一起工作。设 `H_AGENT_BROWSER_REMOTE_URL` 时同一条示例会额外打开一个真实
远程页面（门禁不会设置它，所以离线机器不受影响）。

`browser_session` 是同一份 Node helper 的 `--serve` 模式：一个进程最多一个持久页面，
动作是 `start`/`navigate`/`snapshot`/`click`/`type`/`press`/`screenshot`/`status`/`close`。
URL 与截图路径沿用 `browser_check` 的规则；会话只活在当前 harness 进程里，`close` 或
进程退出会杀掉 helper 和浏览器。它同样只在本地注册（`--ssh-fs` 不注册），默认只接受
loopback 与工作区 `file://`，`allowRemote:true` 才放开普通 `http(s)`。

`lsp` 只来自操作者显式配置的 `lsp.servers`，从不扫 PATH 自动发现；命令找不到的服务器
在启动时被过滤并在 `doctor` 里警告。它只做只读动作：`symbols`、`definition`、
`references`、`hover`、`diagnostics`，位置是 1-based 行与 UTF-16 列；`read-only` 与
`workspace-write` 下策略是 `ask`，`full-access` 直接放行。`diagnostics` 只实现 pull
`textDocument/diagnostic`，服务器不支持时返回 `lsp_unsupported`，不会伪装成“没有诊断”。
语言服务器的 stderr 当前被丢弃，不进日志——这是本实现的已知缺口。

`pty` 是真实伪终端（Windows 用 ConPTY，Linux/macOS 用 `openpty`+`fork`+`execvp`），不是管道
模拟：`start`/`read`/`write`/`resize`/`kill`/`status`/`list`，输出按字节偏移写到
`.h-agent/pty/<id>.log`（8 MiB 封顶），最多 4 个会话。它只在 `full-access` 注册，因为
Windows enforcer 需要重写 `std::process::Command` 才能装受限令牌，而 ConPTY 需要带
pseudoconsole 属性的 `CreateProcessW`；Unix 沙箱也无法包裹直接 fork/exec 的伪终端。与其给
一个未受约束却自称受约束的终端，不如让它缺席。`doctor` 在 Windows 与 Linux/macOS 都报 `ok`。
会话表是进程本地的，重启后旧 id 返回 `pty_not_found`，日志文件仍留在 workspace。

`computer` 是独立能力：Windows + `full-access`，有一层远端文件面时不注册。动作是
`monitors`/`windows`/`focus`/`screenshot`/`screenshot_window`/`move`/`click`/`drag`/`scroll`/`type`/`key`/`release`；
`monitors` 列出每块显示器的 `index`、`primary` 标记与虚拟桌面物理矩形（可含负原点，按坐标
排序后编号），`windows` 列出可见顶层窗口的 handle、标题、进程号、矩形与最小化状态（最多 200 条），
`focus` 按 handle 尝试切前台，Windows 拒绝时返回 `computer_failed` 而不是假装成功。
`screenshot` 把主屏写成 `<workspace>/.h-agent/screenshots/screen-<time>-<n>.bmp`（32 位 BMP），
传 `monitor` 可抓指定显示器；`screenshot_window` 按 `handle` 用 `PrintWindow` 抓单个窗口（含被遮挡
窗口）。返回 `path` 与像素尺寸，可用 `read_image` 读回。坐标是虚拟桌面物理像素，必须落在某块
显示器内；`move`/`click`/`drag`/`scroll` 传 `monitor` 时 `x`/`y`（以及拖拽起终点）相对该显示器
左上角且必须落在其中，越界坐标在输入前拒绝。`click` 可选
`left`/`right`/`middle` 与 `double`，`drag` 用 `fromX/fromY/toX/toY` 按下后分段移动到终点，
即使中途移动失败也会松开按键，`durationMs` 可省略（默认 350，范围 0..5000）；`scroll` 的
`amount` 是滚轮格数（正数向上，±100 内），
`key` 接受 `ENTER`、`TAB`、`ESC`、方向键、`F1`-`F12`、单字母/数字以及 `CTRL+S` 这类组合。
GDI 或 `SendInput` 失败会返回 `computer_failed`，不会静默当成成功。Windows 上进程首次需要显示事件时启动一个隐藏顶层窗口监听 `WM_DISPLAYCHANGE` 与显示器设备到达/移除，观察时同时记录显示器布局与事件序号；布局或 OS 事件变化后，下一次破坏性输入前会清空观察状态并要求重新观察（`computer_observe_first`），`monitors` 结果带 `meta.layout` 与 `meta.displayEvents`（`sequence`/`watcher`）。仍仅支持 Windows。`computer` 注册时，`skill` 工具会自动多提供一个未落盘的 `computer-use` 技能
（即使没有安装任何技能根）；已安装的同名技能优先覆盖它，工作台不提供 `skill` 工具或 `computer`
未注册时不会出现。

### 5.2 沙箱与审批

沙箱三档，进程级，工作台不能改它：

| 模式 | 含义 |
| --- | --- |
| `read-only` | 只能读；没有终端 |
| `workspace-write` | 可写工作区 |
| `full-access` | 不受限（只应在你信任这一轮时用） |

Windows 默认走 AppContainer：package SID 管读写，`internetClient` 只在 `allow_net` 时追加，
Job Object 负责进程树、进程/作业内存与进程数。AppContainer 不可用，或配置里带了
`net_allowlist` 时，回退到 `WRITE_RESTRICTED` + Low 完整性标签的 ACL 受限令牌；这条回退路径
**只限制写**，读、网络和进程可见性不受限制，`Support.network=false`、`enforcement=partial`
会写进报告，`Support.detail` 还会点明“host allowlist 请求了但该后端没有 host 级过滤”。
Windows 没有按主机名的 allowlist；需要严格 per-host 网络隔离时，用 Linux 的 bwrap 严格路径、
容器或远端执行器。Linux 优先用 bubblewrap，探针失败回退 Landlock（回退路径只有
TCP 代理 + 端口规则，UDP 与直连 DNS 不在约束内）；macOS 用 `sandbox-exec`，
配置 `net_allowlist` 时只允许出站到本机 allowlist 代理，代理外部主机与直连、UDP 都被拒绝。
一个约束都装不上的沙箱会**拒绝启动**，而不是安静地不受约束地启动；能装一部分的后端
必须把 `partial` 和缺什么一起报出来。

默认的只读授权只覆盖小的工具配置目录。一个目录超过 5000 个条目时不会被默认递归授权：
给整棵树写继承 ACE 的代价会落在命令启动之前，实测 `~/.rustup` 有 284,063 个文件，
足以让一次 `shell` 在真正执行前超时。需要它时在 `sandboxAccess.read` 里显式写出，
代价由你按名字承担。Windows 会把同一组读路径算成一个共享 capability：第一次授权后，
同一组路径的后续工作区不再重写 DACL；换一组路径仍会重新付一次。旧的 per-workspace
读 ACE 不会自动清理，但不会继续增长。`workspace-write` 下命令能读写工作区，但不会
自动获得宿主工具链目录。

审批三档：`web`（在界面里点）、`never`、`always`。命中危险清单、或策略要求人裁决的动作，
会先写 `approval/request` 再等人；`never` 下没人可等，于是这类动作直接拒绝。

`shell` 可以带 `escalate:true`，请求一次**沙箱之外**的执行。它不会把 `read-only` 的拒绝变成
允许：那种模式下仍然 deny。它只把一次本来 allow 的 `shell` 变成一次 `ask`，理由写明这条命令会
以操作者的权限运行。只有操作者点了允许，这一次调用才拿到内部审批证明；工具没有证明时返回
`escalation_requires_approval`，不启动进程。界面在这一条审批上会单独标出“无沙箱执行”。批准
只对那一次调用生效，结果里记 `escalated`、输出以 `[escalated]` 开头；下一条命令重新受沙箱约束，
要再升级就再问一次。

`shell` 也可以走 SSH：`h-agent chat|web|verify --ssh <target> --ssh-workspace /abs/path
--sandbox full-access` 会把这一轮的命令交给 OpenSSH，在远端 `cd /abs/path && /bin/sh -lc
"<command>"` 执行，输出、退出码和超时仍回到同一条事件日志与同一份工具结果。端口与私钥可以
用 `--ssh-port <n>`、`--ssh-identity <path>` 显式给出，否则沿用 `~/.ssh/config`。OpenSSH 以
`BatchMode=yes`、`StrictHostKeyChecking=yes` 运行，认证与 host key 交给你的 `~/.ssh/config`
和 known_hosts；缺 key 或未知 host 是错误，不会变成交互提示。远端命令不在 H-Agent 的本地沙箱
里，所以只接受 `full-access`，结果 meta 记 `sandbox:"ssh"`、`remoteTarget`、`remoteWorkspace`。
`h-agent verify` 的每条命令走同一条 SSH 路径，`h-agent pr --verify` 也把验证命令送远端；`verify`
的 JSON 报告在远端模式下带 `remote.target`/`remote.workspace`（以及可选的 `remote.port`），
`pr` 的 `verify.remote` 同样记录目标。**默认 `--ssh`** 下 `fs_*`、`read_image`、`read_media`、`read_pdf`、`worktree` 仍然只
操作本地工作区；因此远端目录必须是一棵**双方都可写、实时共享**的树：共享挂载（SMB/NFS/SSHFS/Docker
bind）或正在运行的双向同步，一次性 clone 不算。启动时（`verify --dry-run` 除外）会在两边 `.h-agent/`
各写一个一次性标记并互相读回；任一方向看不见、或任一侧只读/不可写，就在第一轮前退 `1`，
只读远端树明确不被支持。`h-agent verify --remote-check --ssh … --ssh-workspace …` 可以单独
做同一项探测并退出，不要求 environment 清单。接法与失败模式见
[19-adr-remote-workspace.md](../decisions/19-adr-remote-workspace.md)。

`h-agent chat --ssh-fs` 与 `h-agent web --ssh-fs` 是另一种模式：`chat` 把 `fs_read`、`fs_write`、
`fs_edit`、`fs_glob`、`fs_grep` 五个工具换成远端后端，并补上远端 `read_image`、`read_media`、`environment`、
`present` 与 `worktree`，直接读写 `--ssh-workspace`，不再要求本地共享树；`web` 还把文件树、打开/保存/还原、
diff、搜索与浏览器终端接到同一棵远端树，所以面板里看到的文件就是模型 `fs_*` 改的文件。远端
`read_image` 读 8 MiB 内的图片，下一轮仍从远端按相对路径重读；远端 `read_media` 用同一套容器解析读远端文件
头尾，`attach` 可把 ≤8 MiB 整文件变成 audio/video part，但远端不跑 ffmpeg/ASR，`frames`/`transcript` 会明确拒绝；`present` 记录
`host:/workspace/...` 到本地 manifest，不复制字节；`worktree` 用远端 `git` 在
`.h-agent/worktrees/<name>` 建 checkout，模型要用 `shell` `cd` 进去（`fs_*` 的活动根不变）。它要求
`--ssh`、`--ssh-workspace` 与 `--sandbox full-access`；启动时只检查远端目录可写
（`check_remote_workspace`），失败退 `1`。远端模式的工具集不注册本地 `fs_*`、`read_image`、`read_media`、`read_pdf`、
`environment`、`present`；它会在远端具备 Node 22 + Chromium 时注册远端 `browser_check`，
helper、浏览器和截图都留在远端，否则这个工具缺席并在启动时说明。远端路径脚本会用 `realpath`
检查 workspace 边界，并逐段创建父目录；具体边界与非目标见
[20-adr-remote-filesystem.md](../decisions/20-adr-remote-filesystem.md)。`present` 把
`host:/workspace/...` 与 `remote {target, workspace}` 记进本地 manifest，交付面板据此把条目变成
workspace 相对路径，用同一棵远端文件面直接打开。`web` 保存的乐观并发用远端读返回的
`expectedSha256` 做比较，不匹配返回 `409`。
**默认不是 remote sandbox**：远端账户是边界，超时只结束本地 `ssh` 客户端。显式加
`--ssh-sandbox` 后，远端 `bubblewrap` 把 `shell` 约束为 workspace-write（只有 workspace 可写，
`HOME`/`/tmp` 私有），远端 `timeout` 是真正的截止点；探测失败时 `shell` 拒绝执行，不会静默退回
无约束。它不隔离网络，也不约束浏览器终端。

`shell` 的输出不是把字节直接当 UTF-8：纯 ASCII 与合法 UTF-8 原样通过，只有不可能为 UTF-8
的流才按控制台代码页解码。Windows 上会依次尝试控制台输出页、ANSI 页和 OEM 页，双字节页先于
单字节页；所以 `chcp 936 & type gbk.txt` 这类 GBK 程序输出会以“世界”而不是 `����` 进入 transcript
和事件日志。解码器在 `h-agent-exec`，与终端的流式解码器分开：终端要跨管道读保留半个字符，`shell`
拿到的是一条已经结束的流。

`fs_read`/`fs_write`/`fs_edit`/`fs_glob`/`fs_grep`/`read_image`/`read_media`/`read_pdf` 也接受 `escalate:true`，但只在
路径确实位于 workspace 外时才有意义：`workspace-write` 会把这一次调用变成一次审批，批准后只
打开命令行给出的那个路径；工作区内的路径带这个 flag 不会弹窗。`read-only` 不会因为升级而获得
写权限；`full-access` 不再给文件工具留第二道 containment——策略允许后执行器直接给这八种路径
工具无界证明，与 `shell` 的完全放开一致，也不会弹审批。界面在这一条审批上标“工作区外访问”。
没有审批证明时，工具返回 `escalation_requires_approval`，不读也不写。`read_image` 获批后读到的
外路径图片，下一轮仍能按日志里的绝对路径重新读出来；`read_pdf` 对工作区外 PDF 走同一份证明，
但不产生需要下一轮重读的像素。`read_media` 的元数据读取走同一份证明；抽帧/转写仍只运行操作者
配置的引擎，不因这次审批获得新的命令执行权；受限模式下这两个动作本身还会先触发一次 ask。

### 5.3 计划模式与斜杠命令

界面输入框里的斜杠命令是**界面自己的命令**，永远不会发给模型：

- `/plan`：切换计划模式。开启时这一回合只有读取、搜索与抓取。
- `/help`：列出可用命令。
- 以 `/` 开头但不是命令的一行会被**拒绝**而不是当成消息发出去；确实要以斜杠开头的消息，
  前面加一个空格。

### 5.4 目标、定时任务、任务清单

- **目标**：`h-agent goal start|status|end`，或 `chat --goal`。目标是从日志折出来的状态，
  有轮数上限（默认 10）；结束时必须给 `--reason`（complete / blocked）。
- **定时任务**：`h-agent schedule add|list|remove|next|run`，规则是 RFC 5545 的子集
  （`FREQ`、`INTERVAL`、`BYDAY`、`BYHOUR`、`BYMINUTE`、`COUNT`、`UNTIL`）。
  `run` 只打开**到期**的轮，`--dry-run` 先说会做什么。
- **任务清单**：`todo_write` 只维护本轮清单，不进会话日志。进展更新不同：`progress`
  追加一条 `progress/update` 日志行，界面在阅读列画成细行，但**不**回放进模型历史——
  模型看到的只是工具结果本身。

### 5.5 技能、专家、MCP、插件、市场

| 能力 | 是什么 | 怎么用 |
| --- | --- | --- |
| 技能 | `SKILL.md`（frontmatter + 正文），**只在被要时才加载正文** | 随树发布的在 `skills/`；扫描根来自配置 |
| 专家 / 团队 | Markdown 写的名册，描述一个 persona 或一组 persona | `h-agent expert list|show` |
| MCP | 外部工具服务器，stdio 与 Streamable HTTP 两种传输 | 配置 `mcp.servers` |
| 插件 | 目录 + `plugin.json`（`name`/`version`/`runtime`/`entry`），讲 stdio JSON-RPC | `h-agent plugin new|dev|list|start|stop|call|doctor`；协议见 `crates/plugin/PROTOCOL.md` |
| 市场 | 带摘要校验的安装、能发现篡改的卸载、来源/签名展示与多步版本历史回滚（每个 bundle 保留最近 5 个快照）；插件/技能/工作台三类 bundle | `h-agent market ...`；版本要求写**精确版本或 `*`**，区间被故意拒绝 |

`skill` 工具用一份 schema 暴露所有已装技能：描述里列出最多 24 个技能的名字与一句话简介
（`{"list": true}` 可随时列出完整名册）；`{"name": ...}` 加载正文，并在末尾附上
`Skill directory: <技能目录绝对路径>` 与 `Files in this skill's directory: <相对路径列表>`
——清单会走进子目录（最多 4 段、最多 200 个文件，隐藏项、指向目录的符号链接与坏链接不列，
超出时扫描写一条告警）；`{"file": "references/guide.md"}` 按相对路径读其中一个附件，不能
跳出技能目录。`general` 工作台把 `skill` 放进 `core`：装了技能后它的 schema（以及名册）
每一步都直接广告；一个技能都没装时工具不注册，`core` 里这个名字只是空项，工作台照常可用。

#### 市场：本地插件包

`market` 是本地 bundle 分发，不接任何账号或在线商店。索引 URL 由操作者提供，安装只写 `<dataDir>/market`。bundle 是 gzip tar；索引发布 SHA-256 与 size，摘要不符、被截断或超过声明大小的包不会进入 `bundles/`。索引条目的 `kind` 声明它是插件（`plugin.json`）、技能（`SKILL.md`）还是工作台（`WORKBENCH.md`），缺省是插件；安装后对应的加载器会从 `<dataDir>/market/bundles` 发现它。安装不执行包里的脚本；插件只有在 `plugin start` / `plugin call` 时才会作为独立进程启动。安装记录会保存索引里的 `description`、`author`、`homepage`、`kind` 与 `source`，`list --json` / `search --json` 还会报告 `signedBy` 与 `signatureStatus`（`verified`、`unsigned`、`unknown-key`、`no-keyring`、`unusable-keyring`、`invalid`；搜索遇到坏 keyring 只降级状态，不报错）；`--require-signature` 与 `--trusted-keys` 控制是否强制校验签名；可信密钥环条目支持可选 `expiresAt`（UTC `YYYY-MM-DD`，到期当日及之后失效）与 `revoked`（立即拒绝旧 bundle），日期非法整环拒绝；`market keygen <id> --out <dir>` 生成混合 Ed25519 + ML-DSA-65 发布者密钥（`signing-key.json` 为私钥，`trusted-keys.json` 为公钥环，Unix 下私钥文件权限 0600，已存在时拒绝覆盖），`market sign <index.json> --key <signing-key.json>` 为索引内每个 bundle 写入并自验签混合签名；`market publish <dir> --out <dist> --base-url <url> --key <signing-key.json>` 批量打包目录下所有 bundle、生成索引并签名（拒绝覆盖已有索引），本地或 CI 可直接一步发布；`market keygen` 可加 `--expires YYYY-MM-DD` 写入 UTC 过期日；`market keyexpire <id> <YYYY-MM-DD>` 与 `market keyrevoke <id>` 可直接更新已有 `trusted-keys.json`（校验后原子替换，未知 id 或非法日期不落盘）。`market install <name>@<version> --force` 用事务性替换完成升级：先验证并解包新版本，再交换旧目录；当前版本被用户改过会拒绝，失败时旧版本保持不动并在错误里说明。替换成功后旧版本目录与记录保存在 `<market>/.previous/<name>/snapshots/<id>/`，每个 bundle 保留最近 5 个回滚快照（旧版扁平目录按 `0000` 读取）；`market rollback <name>` 校验当前安装与最新快照后换回旧版本，`rollback <name> --snapshot <id>` 可指定较旧快照，所选快照及更新快照会被丢弃；当前文件或快照被编辑过会拒绝，没有快照或未知 id 按未找到处理，成功会推进能力纪元让下一回合加载恢复后的文件，但不重置 `config.json` 里的插件配置。版本要求只接受精确版本或 `*`（仅当索引里该名字只有一个版本时可用），不猜“最新版”。

设置页把能力与扩展拆成独立面板，左侧按「偏好 / 配置 / 扩展 / 系统」分组：「配置」放模型、智能体、技能、MCP；「扩展」放插件、插件市场、接入与扩展、开发示例；「系统」放能力总览与诊断维护。其中「插件」只显示插件列表（内置/外部可折叠），「插件市场」只负责本地 bundle 的搜索、安装、回滚与卸载，「技能」「MCP」各自管理自己的配置，「接入与扩展」放连接器、Webhook、IM 桥、分享、Forge、桌面策略与语音，「能力总览」是只读快照，不再和插件列表挤在同一页。每个面板都带示例：技能给出代码审查、自我进化复盘、文档交付三个可编辑模板，MCP 给出文件系统、记忆、顺序思考和一个自写服务器的配置起点，插件市场给出 `plugin new` 脚手架命令。开发示例把工具、插件、页面三个最小样例和可点击的状态控件放在同一页，方便照着扩展。示例只填表单或展示本地代码，不安装、不连接、不写盘，点保存前仍可逐字段修改。

- **技能面板**：启停、新建、删除、从本地目录安装、编辑扫描根和单个技能；每张卡可以直接在系统里打开 `SKILL.md` 或技能目录。新建会选一个扫描根、写 `SKILL.md` 并立刻重扫。编辑器读取正文，保存 `name`、`description`、正文和可折叠的高级 frontmatter（`argument-hint`、`user-invocable`、`disable-model-invocation`、`context`、`paths`、`allowed-tools`、`license`、`compatibility`）；未知字段、注释、BOM 和换行风格保持原样。改技能名会**同时移动技能目录并更新 frontmatter**，和 VS Code / Claude Code 的 Agent Skills 身份规则一致；目标目录已存在就拒绝。删除只允许根内的真实子目录，前端做二次确认。扫描根只接受绝对路径或 `~` 开头的路径，留空回到默认的 `<dataDir>/skills`。停用技能写回 `SKILL.md.disabled`，写完会重新扫描，扫描器不接受就恢复原文件和目录。名册旁的「扫描诊断」会显示根的告警和被跳过的条目，不会把坏目录藏起来。现有的 `self-improvement` 与 `self-habit-review` 就是自我进化示例，模板里的 `session-retro` 则演示如何把一次复盘固化成新技能。
- **MCP 面板**：启停、添加、编辑和删除；编辑覆盖 `transport`、`command`、`url`、`env`、`headers`、`timeoutMs`、`allowedTools` 与 `deniedTools`，也可以修改服务器 ID——条目会在冲突检查后迁移键，`disabled` 与 `oauth` 原样保留，配置文件里的 `readTools` 也原样保留。白名单为空表示全部允许，黑名单始终优先且优先匹配服务器原始工具名；首轮注册和 `refresh` 桥刷新都会过滤，被列表隐藏的工具不会出现在模型工具面。`readTools` 是只读远程工具分类：被暴露的只读工具免审批，写入与未分类工具仍逐次审批。CLI 可用 `h-agent mcp preset list` 查看内置预置，`h-agent mcp preset install gws-gmail|gws-calendar|gws-contacts|m365-workiq` 安装 Google Workspace 或 Microsoft 365 Work IQ 托管 MCP 连接器（默认 `--access read-only`，`--access read-write` 暴露写入但写操作仍审批；`m365-workiq` 需要启用 Work IQ 的 Microsoft 365 租户与 Entra 委托登录），随后 `h-agent mcp login <name>` 走现有 OAuth 发现、token 存储与回环回调。每张卡有「测试连接」，真的执行 `initialize` 与 `tools/list`，显示服务器名、版本、耗时、工具清单和错误原文；被列表隐藏的工具会标「已隐藏」。配置完整不等于连得上，两者分开显示。工具栏的「连接日志」按需读取 `GET /api/mcp/log`，展示运行时装配与真实探测的最近连接尝试（状态、来源、工具数、隐藏数、错误），日志位于 `<dataDir>/mcp/connections.jsonl`、最多 200 条且不记录令牌/请求头值，CLI 用 `h-agent mcp log [--limit <n>] [--json]`。有 `oauth` 段的服务器会显示令牌状态，并可「登录 / 退出 / 刷新授权」；登录在后台启动浏览器，完成后刷新状态。

技能或 MCP 配置保存成功后，本进程的 Web 宿主会在**下一回合**重建工具表；正在执行的回合保留旧工具。市场面板读自 `<dataDir>/market`，搜索与安装使用同一份由操作者填写的索引 URL，已安装与搜索结果都会展示作者、主页、来源、短 SHA-256、bundle 类型和签名状态（异常状态带警示样式）；卸载与回滚同样拒绝被编辑过的文件。替换失败时面板会重新读取安装列表并把错误显示出来，确认旧版本仍在；索引里同名但版本不同的结果会提供「升级并替换」，需要二次确认。界面走 `/api/skills`、`/api/mcp`、`/api/market` 路由（含 `POST /api/market/rollback`），不另建商店，也不保存账号。

```text
h-agent market list
h-agent market search hello --index https://example.com/index.json
h-agent market install hello --index https://example.com/index.json
h-agent market install hello@1.2.0 --force --index https://example.com/index.json
h-agent market rollback hello
h-agent market verify hello
h-agent market remove hello
h-agent market pack examples/plugins/hello --out dist
h-agent market keygen acme --out keys
h-agent market sign dist/index.json --key keys/signing-key.json
```

版本要求是精确版本或 `*`；区间被拒绝，`*` 只在索引里该名字恰好一个版本时成立。`remove` 只删安装记录里的文件，任何文件被改过就拒绝（成功卸载也会清掉该名字的回滚快照）；`verify` 报告摘要不再匹配的文件；`rollback` 默认恢复上一次 `--force` 替换保留的最新快照，`--snapshot <id>` 可回滚到更早保留的快照（最多保留 5 个），所选快照与更新快照在成功后会被丢弃。信任边界是操作者选的索引 URL 加上可选的 `--trusted-keys` 公钥环，不是任何第三方账号。

技能与插件都是**数据不是代码**：技能不许 import 任何 crate；插件不启动就不跑它的代码。

仓库自带 `skills/office` 和 `skills/self-improvement`。后者把“评测失败 → `--brief`
简报 → 复现 → 最小修复 → 单卡与全量复测 → 把重复两次的流程固化成新技能”写成可执行
步骤；它只描述流程，不会自动改代码，也不会凭空授予工具。

`h-agent self repair <brief-dir>` 是这条流程的机器执行半段：它从当前 `HEAD` 开一个临时
git 工作树，在工作树里跑一个 `h-agent chat` 修复回合，写出 `repair.patch` 与检查日志，
并在工作树里重跑 `--task` 指定的卡和仓库门禁。主 checkout 在 `--apply` 之前不会被改动，
而 `--apply` 只有在修复回合确实改了东西、且每个实际跑过的检查都通过后才会 fast-forward。
工作树无论成败都会保留，路径在报告里。

`h-agent self cycle --task <id>` 再把“评测 → 失败简报 → 修复”串起来：它先跑一张 live
卡，失败时把最新简报交给 `self repair`，默认留下一个验证过的提案；显式 `--apply` 后才
合并，并按 `--rounds` 继续复测。没有简报就不修，已经通过也不硬造第二轮。它仍然需要人
选择卡、模型和是否合并，所以是编排半段，不是无人值守的自主进化。

`h-agent self evolve [--baseline <file>]` 把单卡循环扩到全量：先跑完整 general-live 卡集，
取第一张失败卡交给 repair，然后在修复工作树里重跑**全部卡**。只有卡总数不变、通过数严格
增加、且 baseline gate 通过，才允许 `--apply`；默认仍是 proposal。省略 `--baseline` 时
使用 `<data-dir>/evolve/baselines/<repo>-<hash8>.json`；文件不存在就先跑一次全量记录，
失败的全量运行不会被当成 baseline。它还会把每次运行写进
`<data-dir>/evolve/ledger.jsonl`：以前合并过的最高分是同一仓库下一次运行的下限，低于它
直接 `ledger-regressed`；确实要从低谷爬回来时用 `--restore`，但仍须回到最佳分并且比
修复前更高。成功合并会打本地标签 `evolve/gen-NNNN`，`h-agent self history` 按仓库列出
每一代的分数与标签，`git diff evolve/gen-0001..evolve/gen-0002` 就是两代之间的代码差异。
它仍不会自己挑新能力或造新技能，但已经不会因为“单卡变绿”就误合并，也不会在别的卡
退步时继续往前，而且每一代都能在本地 git 里对照。

- **MCP 变更通知**：服务器声明 `resources.subscribe` 或任一 `listChanged` 时，会多一个
  `mcp__<server>__changes` 工具。`action=poll` 取走本进程排队的通知；`subscribe` /
  `unsubscribe` 只在 `resources.subscribe` 已声明时发出请求，否则是带 `resources.subscribe`
  名字的协议错误。通知队列有界（128 条，最旧先丢；单条参数超过 64 KiB 被替换成截断标记），只在本进程
  内存里。服务器声明任一 `listChanged` 时还会多一个 `mcp__<server>__refresh` 工具：
  `tools/list_changed`、`resources/list_changed`、`prompts/list_changed` 之后调用它，
  只重读声明过的那几张列表。新增的工具从**下一次模型请求**起进入工具表，撤下的工具立刻从
  注册表消失；已有工具的描述和 schema 一起更新。资源/提示词桥工具也按最新列表重建或移除
  （列表变空时桥工具消失），它们的枚举与描述从下一次请求起生效。没声明 `listChanged` 的
  面仍固定在启动时；一个都没声明的 server 不会有 refresh 工具——一个只能失败的按钮比少一个按钮更糟。
  HTTP 传输在服务器声明变更面时，初始化后会开一条常驻 GET SSE 流；读线程把流里的通知放进同一个队列，
  流结束或读超时后按退避重连。服务器拒绝 GET（405/404/非 SSE）时不再重试，
  这类服务器仍只收集当次 POST SSE 流里的通知；已经错过的通知不会重放。

- **MCP OAuth**：给 HTTP server 写 `"oauth": {}` 就表示按 RFC 9728/8414 自动发现端点；
  也可以显式填 `authorizationUrl`/`tokenUrl`/`registrationUrl`/`clientId`/`scopes`。
  然后运行 `h-agent mcp login <server>`（`--no-browser` 只打印 URL；`--manual` 打印
  URL 后释放回环端口，从 stdin 读完整 redirect URL，必须带匹配的 `state`），
  `h-agent mcp status <server>` 看是否已登录，`h-agent mcp logout <server>` 删 token。
  设置页的 MCP 卡也提供「登录 / 退出 / 刷新授权」：登录在后台线程起浏览器流程，HTTP 请求
  立即返回，前端随后查询状态；不用回到终端。
  没有 `clientId` 时走 RFC 7591 动态注册；授权码流用回环回调 + PKCE S256，
  token 写到 `<dataDir>/mcp-oauth/<server>.json`（Unix `0600`，Windows DPAPI），
  过期前自动 refresh；刷新读写持有 `<token>.lock`，并发线程/进程只轮转一次 refresh token。`wiring` 只把 access token 作为 `Authorization: Bearer` 注入，
  token 不写进 `config.json`；发现失败或没有 token 时该 server 会在 notes 里被跳过，
  不会静默变成匿名请求。OAuth 只支持 `http` transport，stdio 配了会在启动校验时报错。
  授权写入或删除 token 后，本进程的 Web 宿主在下一回合重建连接。

  ```json
  {
    "mcp": {
      "servers": [
        {
          "name": "remote",
          "url": "https://mcp.example.test/mcp",
          "oauth": {}
        }
      ]
    }
  }
  ```

### 5.6 子代理与团队

- **子代理**：一次委派跑在全新的子日志上，有深度上限与并发上限。
  `h-agent subagent list|tree|resolve|timing|prompt|interrupt`，
  也可以进程外 worker 模式。设计见 [12-subagent-port.md](../records/12-subagent-port.md)。
- **团队**：共享任务板 + 并行 worker，每个 worker 一个信箱；看板通过
  `GET /api/collaboration/teams.ts`、`GET /api/teams/{board}` 读。它不依赖某个 provider，也不依赖异步运行时。

### 5.7 上下文压缩

长会话会在 200 事件处压缩：旧区间变成一个有名字的块，块能还原、能按关键词搜到。
压缩失败会写 `compaction/summary-error`，而不是安静地留一段没人命名的区间。

配置了 `context.contextWindowTokens` 时，轮次开始前还会按保守 token 估算判断一次：
超过 `compactAtTokens`（默认窗口的 80% 减输出预留）就压缩。token 模式开启后不再用
512 KiB 字节阈值，避免小窗口模型压得太晚、大窗口模型压得太早。估算与压缩都只在
轮次边界发生，步内不重建历史。

### 5.8 工作台

一个工作台是一个 Markdown 能力包：一份提示词、一份工具要求、一份界面声明。会话跑在哪个包下
是**日志里的事实**（`workbench/switch`），重启之后还在。

内置六个：`general`、`chat`、`coding`、`writing`、`ptc`、`creator`（源文件在 `workbenches/<slug>/WORKBENCH.md`，
用 `include_str!` 编进二进制）。`general` 是默认工作台，不预设行业或任务类型；`coding` 只是其中一个
可切换的 profile，不是产品身份。`chat` 是纯问答包：`tools: []`，也不注入仓库的 `AGENTS.md`，
所以问一句概念不会被两万 token 的工程上下文拖慢。自定义包放进配置根（默认 `<dataDir>/workbenches/`）。
`ptc` 是 **PTC 模式**预设：frontmatter 用 `plugins:` 组合插件（如 `files`、`shell`、`ptc-root`），
其中 `ptc-root` 会自动开启脚本引擎并只向模型暴露 `run_script`，其他工具在脚本里经 `tools.<名字>(参数)`
调用、完整 schema 用 `help(name)` 按需查。

**统一插件体系**：插件是一份能力包（工具运行时、界面面板、提示词段、钩子）；模式是「角色提示词 +
工具策略 + 选择装配的插件」。`plugins:` 既可写内置预设 id，也可写已安装的外部插件名
（`<dataDir>/plugins/<name>/plugin.json`，界面用 `contributes.ui` + `ui/index.html`，`h-agent plugin new <name> --ui`
可直接生成含面板的骨架，`--runtime ts` 生成零构建的 TypeScript 入口，`--runtime python` 生成 Python 入口；每种模板都带零依赖的本地 SDK（Node/TS 为 `sdk.mjs` + `sdk.d.mts`，Python 为 `sdk.py`），插件只需声明工具表与处理函数；`h-agent plugin dev <name>` 会在保存文件后自动停止旧子进程、重新启动并握手，可用 `--once` 只验证一次握手、`--json` 输出逐行事件；清单可选 `homepage` 填上游 http(s) 项目页）。面向其他编码 agent 的插件包可以先用 `h-agent plugin import <path>` 导入（`<path>` 可为插件目录、单个 Dify/Coze/Goose/Kiro 的 `.yml`/`.yaml`/`.json` 文件、本地 `.tar`/`.tar.gz`/`.tgz` 或 VS Code `.vsix` 归档，或 `npm:<pkg>[@version]`/`github:owner/repo#ref`/`git+<url>`/tarball URL 等远程规格；归档与下载内容解包到临时目录而导入记录保留原规格，npm tarball 会校验 SHA-1/sha256）：自动识别 H-Agent 原生、Agent Plugins/Codex、Claude Code、Gemini CLI 与 DSH/Cordis，以及 Cursor（`.cursor-plugin/plugin.json`、`rules/*.mdc`）、OpenCode（`opencode.json(c)`、内联 command/agent/mcp 与 `.opencode/`）、Windsurf/Devin（`.windsurf`/`.devin` 工作流、规则与技能）、Continue（`.continue/` 配置、prompts、rules、skills、mcpServers）、Roo Code（`.roo/`、`.roomodes`、`.roorules`）、Cline（`package.json` 的 `cline.plugins`、`.cline/plugins/*.ts|js`、`.clinerules`）与 GitHub Copilot/VS Code（`.github/plugin/plugin.json`、`.github/{prompts,agents,instructions,skills}`、`com.github.copilot/`）、VS Code 原生扩展（目录或 `.vsix` 归档：`package.json` 的 `contributes.languageModelTools`/`chatParticipants`/`chatSkills`）、JetBrains（`META-INF/plugin.xml` 元数据与 action 索引）、Qwen Code（`qwen-extension.json`）、Kimi Code（`kimi.plugin.json` / `.kimi-plugin/plugin.json`）、Kiro（`.kiro` agents/steering/skills/hooks/MCP）、Goose（`recipe.yaml` / `.goose/recipes`）、OpenHands（`.openhands` microagents/skills/agents/hooks/MCP）、通用 Agent 包兜底（`AGENTS.md`/`SKILL.md`/MCP/hooks 等通用目录约定）与 Dify/Coze 导出（`app.yml`、`bot.json`/`workflow.json` 等，单个 `.yml`/`.yaml`/`.json` 文件也可直接传入）；技能落到 `<dataDir>/skills`，commands 保留为生成技能、Web 斜杠菜单条目并提供带参数展开、行内 shell 和 `allowed-tools` 限制的 `command_<slug>` 工具，agents 同时落为 `<dataDir>/experts` 原生专家并强制工具隔离与模型，MCP 合并进 `config.json`（含 Gemini/MCP 工具过滤），context、`PreToolUse`/`PostToolUse`/`UserPromptSubmit` 钩子（`before_turn` 可阻断或追加 context）、Gemini `excludeTools` 由生成的 Node 适配器承载；DSH/Cordis 还支持进程外运行时子集（bundle patch YAML、`apply(ctx)`/Service、`ctx.tools.register`、tool guards、`tools/pre-execute`/`post-execute`、`agent/pre-step`），随插件 staging 自带单文件 sucrase 3.35.1，可直接加载未构建的 `.ts/.mts/.cts/.tsx`（完整 TS/TSX 语法，JSX 走 `@h-agent/cordis-jsx-runtime`，插件自带 React 时优先用它；Node 22.15+ 用 `module.registerHooks`，22.13–22.14 走 `module.register` 加载线程，旧 Node 才回退到内置类型擦除或本地 `typescript`/`esbuild`），未知服务静默降级，`ctx.tools.restrict` 生效，`presentAs("ptc")` 仅通过 `run_script` 暴露，`ask` 走宿主审批，配置里的 `!!js` 表达式（含 `!!js/function`、`!!js/regexp`）与动态/非布尔 `disabled` 条件在条目挂载前求值（静态 `disabled: true` 导入时剔除），声明 `dsh.client` 的 Web 客户端 bundle 会生成原生 `contributes.client` 适配器（bundle 同目录的相对 chunk/静态资源一并复制进 `client/`，单文件上限 16 MiB，sidecar 上限 512 文件 / 32 MiB），在 Web 端以 React 渲染并映射常见 DSH 槽位（`uiConversation.userText` 规则与 `conversation.user.text.node` 组件经原生 `conversation.user.text` 槽位合成为用户正文渲染），未映射槽位与未知 `@deepseek-ai/dsh-*` 模块惰性降级并记入 `globalThis.__H_AGENT_DSH_CLIENT__`（DSH 外壳与上游设置/侧栏包内部结构槽记入 `structuralSlots`；`remote.pluginManager` 的列表、启停、详情、卸载、检查与安装桥接到 H-Agent `/api/plugins`（本地目录、归档、npm/git/注册表规格与 tarball URL 经 `POST /api/plugins/import` 导入，更新按指定版本重新导入或经 `POST /api/plugins/{name}/update` 从导入记录的源码重新导入，版本列表与 registry 探测直连 npmjs/npmmirror），`modules`/`configForms`/`layout.selectPanel` 提供真实状态与页面导航（`ctx.on`/`$on` 事件总线并通过页面级 `h-agent:dsh-event` 跨适配器转发，primitives shim 提供 `Input`/`SegmentedTabs`/`StateDot`/`TerminalBlock`/`DetailDocument`/`Toast`/`Modal`/`Portal`/`Menu`/`ConnectionIndicator`/`ShortcutKeys` 等交互组件，`Icon*`/`PluginArtwork*`/`FishLogo` 渲染为内联 SVG 图标，Tooltip/外部点击收起/弹层栈/剪贴板写入也有真实行为，`remote.$host.isLoopback`、`modules.entries.releaseChange`/`dismissRelease`、`configForms.developerTools`、`configForms.get("ui-settings")`、`connection.reconnect` 与 `shortcuts.register`/`catalog` 本地降级，`remote.settings.describe` 返回包含 `ui-settings` 命名空间的合法文档，`mutate` 按 revision 写入/清除 `ui-settings.enabled`（持久化到页面 `localStorage` 并跨插件同步），`openSettingsDocument` 导航到 H-Agent 设置页），其余未桥接服务记入 `inertServices`/`inertServiceCalls`）；Cline AgentPlugin 与 OpenCode 代码插件由适配器随附的 `vendor_runtime.mjs` 在独立子进程加载（未构建 TS/TSX 同样走内置 sucrase，支持 Cline `registerTool`/`beforeRun`/`beforeTool`/`afterTool` 与 OpenCode `tool`/`tool.execute.before`/`tool.execute.after`/`event` 的兼容子集，未知 API 方法记 warning 后忽略，TUI/GUI/RPC 等宿主专有扩展不迁移）；VS Code 原生扩展由同一运行时通过 `vscode` shim 加载 `main`/`browser` 并桥接 `vscode.lm.registerTool` 工具（编辑器/UI/webview 等宿主 API 不模拟，标记 `partial: true`）；JetBrains 仅导入 `plugin.xml` 元数据与 action 索引作为参考 context（JVM 字节码不可执行）；Dify/Coze 导出把提示词与节点大纲转为生成技能（不调用其托管运行时）。`--dry-run` 只预览，`--as <name>` 改安装名，`--force` 只事务替换此前由导入器创建的目录；源包在导入过程中不会被执行。无法完整迁移的 DSH/Cordis 部分（非 Web/无法解析的 `dsh.client`、超过 16 MiB 的客户端 bundle/资源、超过 sidecar 预算的客户端目录等）会标记 `partial: true` 并给出 warning；含裸 `import` 的 ESM bundle 会自动生成静态 shim，缺失模块与未知服务在运行时以惰性兼容代理降级并记入诊断，需要原生进程内语义的部分必须手工改写为 H-Agent 插件。插件列表按来源分成「内置插件」和「外部插件」两组，组头可收起或展开（内置组默认收起、外部组默认展开，外部组显示已安装数量）；行内只保留名称、说明和工具/权限数量，完整工具名、权限和安装目录放在悬停提示里；外部插件会显示项目页链接和「更新」：
点更新只是新开一个 `creator` 会话，把插件名、上游链接和安装目录交给 agent，由 agent 去链接里检查新版并适配、
热更新，宿主本身不实现下载或版本比对。点击带 `contributes.ui` 的插件行会打开它的界面面板；面板运行在
`sandbox="allow-scripts"` 的 iframe 里，不能直接读宿主或读文件，只能通过父页面转发的受限
`postMessage` 桥（`plugin-call` / `plugin-open-url`）调用**自己所属**插件的工具。宿主提供
`POST /api/plugins/{name}/call`（只有 `process`/`market` 插件可调用），因此面板可以做真实表单：
例如订阅插件面板会调用 `list_lines`、`get_line`、`configure_line`、`probe_line`、`export_env`、
`account_*`、`login_*` 完成保存配置、探测 `/models`、管理账号池和设备码登录。模式引用一个插件即激活它；被当前模式引用却缺失或加载失败时，建运行时会直接
报错而不是静默跳过。插件工具以 `<plugin>.<tool>` 注册并并入显式允许名单，插件提示词段追加到系统提示词尾部。
模式级配置写在 `<dataDir>/workbenches/<slug>/plugins.json`：每个外部插件条目可带 `config`（任意 JSON，随
`initialize` 下发）、`env`（显式注入的环境变量）和 `permissions`（只能是清单声明权限的子集，用来收紧）；
内置插件、未列在 `plugins:` 的键、未知字段和未知权限都会在启动前报错。插件默认不继承宿主完整环境变量
（除非声明 `read_env`），只保留解释器必需变量；`filesystem` 决定能否写插件目录与私有数据目录
`<dataDir>/plugin-data/<name>`，否则只读运行；`network` 决定联网许可。宿主有可用 OS 沙箱后端时按这些
声明隔离插件子进程（AppContainer/Landlock/Seatbelt 等）；需要 OS 隔离却装不上时 fail closed（模式里该插件被跳过并在备注说明，`h-agent plugin` 命令直接失败）；只有显式 `--unsandboxed`、宿主没接执行沙箱、或带超时的真实启动探测失败时才退回只做环境隔离并在运行时备注说明。
未知格式或重复 id 在读取包时拒绝。

带 `contributes.client` 的原生 UI（含由 DSH 客户端 bundle 生成的适配器）与上面的受限 iframe 面板不同：它作为同源 ES 模块直接运行在宿主页面里，拥有与内置界面相同的访问能力，不在 iframe 沙箱中。因此它按**高信任**处理：设置页插件列表会显示原生 UI 徽标，点击启用时先弹出确认层说明与普通面板的权限差异，确认后前端才带 `trustNativeUi: true` 调 `POST /api/plugins/{name}/enable`；直接调 API 或 CLI 导入这类包/更新到这类包同样要求显式 `trustNativeUi: true` 或 `--trust-native-ui`，否则服务端拒绝（停用不受限）。`h-agent plugin import --dry-run` 与回复里的 `nativeUi` 字段可让客户端先识别再询问用户。

`creator` 是**创造模式**：拥有全部工具，并用 `plugin-dev` 插件指导新建/修改插件与模式。它写进
`<dataDir>/workbenches/` 或 `<dataDir>/plugins/` 的文件，在下一轮对话自动生效——Web 宿主每轮比较能力文件
指纹并重建常驻宿主；插件 `ui/` 静态资源以 `no-store` 提供，目录里的 `ui.revision` 随文件变化，设置页在面板打开期间轮询目录并让 iframe 原地重载（`h-agent plugin dev` 修改代码/面板也会触发同样的刷新）。原生 `contributes.client` 也会写入 `client.revision`：Web 运行时在同一入口内容变化时先撤销上一代模块/样式，再用带 `?v=<revision>` 的模块、CSS 与相对 import 地址加载新代；管理端调用缓存同样按安装目录修订换代，旧 v1 清单（没有 `revision`）仍可运行。插件热更新由创造模式自己
完成（改安装目录并同步源码副本、验证），不需要用户重启或重编宿主；但如果插件面板依赖新的宿主协议或
API 路由，仍需更新或重启宿主二进制。设置页的「插件」面板只保留插件列表，顶部可一键重新扫描；
「插件市场」是独立面板，可搜索、一键安装/卸载、看来源与签名状态，升级按二次确认替换、失败后保留旧版本并可通过「回滚到上一版本」恢复最新快照，有多个历史快照时面板还会列出较旧版本并允许逐个确认回滚（安装或卸载
会推进能力纪元）。设置页的“智能体定义”里可点“查看配置”看角色提示词、插件清单、来源（内置/进程/市集/
界面/缺失）、版本、权限与界面面板。改 Rust 源码或内嵌前端走两槽闭环：`h-agent source stage --source <repo>`
把副本放到 `<dataDir>/source/next`，在副本里修改并 `h-agent source verify --source <repo> -- <验证命令>`
记录指纹，再 `h-agent source promote --source <repo>` 应用改动并把旧版存进 `<dataDir>/source/backup`；
需要时 `h-agent source rollback --source <repo>` 恢复。对 H-Agent 源码树，`promote` / `rollback`
会自动构建需要更新的 `web/` 与 `cargo build --release -p h-agent-cli`，并重启受管 daemon；新二进制
起不来会恢复旧 daemon。`--no-build`、`--binary <path>`、`--build-cmd <cmd>`、`--no-restart`
可调整构建与重启；构建失败会恢复原活动源码并保留暂存供重试。

`general` 与 `coding` 都声明了 `search: true` 和一份 `core`：`core` 的工具每一步直接广告，
其余工具只出现在原生工具目录里，模型按名字发 `tool_search` 加载 schema 后再调用。`general`
的 `core` 是跨行业常用工具（含 `skill`：装了技能时技能名册随它每一步可见），`repo_map`、
`worktree`、`verify` 这类编码长尾留给 `coding` 或按需加载。

解析是**拒绝式**的：`tools` 必填（漏写等于完全不限制）、key 是闭集（`tool:` 这种 typo 会被拒，
而不是被忽略）、`slug` 必须等于目录名。

工具装配顺序：本构建注册的工具 → 按 `tools` 白名单收窄（`["*"]` 等于全量）→ 按 `deny` 减。
**deny 赢 allow**，过滤发生在子代理桥注册之前。包点名了本构建没有的工具时，这一轮**直接失败**。
**包只减工具，从不授权**——沙箱与审批仍是进程级的两个开关。

细节与未交付的部分（停靠 chrome、手稿页、完整设置页）见 [15-workbenches.md](../decisions/15-workbenches.md)。

工作台右栏的**桌面**页签（构建台里从**面板 → 桌面投屏**打开抽屉）是只读投屏：仅本机 Windows 的 `full-access` Web 会话提供，走
`GET /api/desktop/state` 与 `GET /api/desktop/frame` 轮询屏幕 BMP：`state` 列出全部显示器（`monitors`，含主屏标记与虚拟桌面坐标），面板右上角有多个显示器时可切换，`frame?monitor=N` 抓对应屏幕，不带参数仍抓主屏；叠层按所选显示器的虚拟矩形对齐，与 `computer` 工具的 `monitor` 参数一致；再叠上 `computer`
工具的指针/拖拽活动，页面上画虚拟指针、点击脉冲和拖拽线。它不接收输入，点击与拖拽
仍走模型工具调用及审批闸门；只读、远程会话或未接入桌面的进程打开该页时显示不可用说明。

### 5.9 终端

终端面板有两种模式：

- **命令行**：一次一条命令的行式通路，不是 shell 复用器：敲一行、跑、输出实时回传，结束就结束。
  `read-only` 会话没有终端。为什么不逐命令审批、它的非目标是什么，见 [14-adr-terminal.md](../decisions/14-adr-terminal.md)。
- **交互 PTY**：保持状态的持久伪终端，支持双向输入、`resize` 与全屏 TUI，浏览器端用 xterm 做完整
  VT 模拟；只在本机 `full-access` 会话提供，关掉面板/连接即结束进程，不写逐键事件日志，见同文档 §7。

独立的 `pty` 工具（§5.1）是给模型调用的会话表，与这条面板通路平行。

### 5.10 前缀缓存：声明、读数与测量

前缀缓存不是开关，是一条要守住的不变量：同一会话里相邻两次请求的字节前缀尽量不变，变了要被记账。
分三步用：

**① 声明。** 内置表认识 `api.openai.com`、`api.deepseek.com` 与 `api.anthropic.com`，其余线路默认 `unknown`——也就是「不知道，因此不许可改历史」。
给自建网关写一条（`host` 忽略端口；一条声明**整体替换**该 host 的内置行）：

```json
{"cache":{"providers":[{"host":"127.0.0.1:3425","mode":"automatic","scope":"unknown","allowsHistoryRewrite":false}]}}
```

`mode` 是 `automatic|explicit|unknown`，`scope` 是 `shared|account|unknown`；`ttlMs` 只在厂商给了明确寿命时才写，别把「通常 5–10 分钟」写成数字。
`explicit` 只对 Messages 线路有意义：`api.anthropic.com` 已内置 `explicit/account`，请求会在 system、最后一个工具、最后一条消息的最后一个内容块各打一个 `{"type":"ephemeral"}` 断点（最多三个）；`automatic` 与 `unknown` 的请求字节不变。`ephemeral` 是短寿命缓存（默认 5 分钟），隔太久再发会冷，本树目前不发续热请求。
`allowsHistoryRewrite` 管的是「这条线路改历史之后还能命中吗」，默认 `false`；打开它之前，先用下面第 ③ 步量出来。

**② 读数。** `h-agent trace <sessionId>` 里和缓存有关的四行：

```
tokens input=21453 output=9 cacheRead=13824 cacheWrite=0 uncachedInput=7629 hit=0.64
cache policy automatic/unknown (127.0.0.1:3425); history rewrite not allowed
prefix 0 breaks  compaction 0  requests 3
prune 0 requests trimmed 0 results
```

- `hit` 只在供应商报了缓存拆分时才算（`cacheRead/(cacheRead+uncachedInput)`）；没报就整段不显示，不拿 `inputTokens` 当分母猜。
- `cache policy` 优先读日志里记下的三个成员，所以换一台没装同一份 `config.json` 的机器，同一份日志的结论不变。
- `prefix N breaks` 只回答「哪一步、什么变了」，不修任何东西；第一次断裂通常是工具表变化（`tools +present`）。
- `prune` 是请求属性：裁了几条、省多少字节、被策略拒了几次；日志里的工具结果一个字节都没动。

界面里对应的是 composer 上方统计条右侧的**只读**徽标（`缓存 自动/未知 · 裁剪 N 条`），悬停给线路、改历史许可与字节数；它不提供任何能改策略的控件。

**②′ 让前缀别断。** 同一会话连跑用 `--continue`（或 `--resume <id>`）；要同时跳过压缩并看前缀报告，加 `--cache-friendly`：

```bash
h-agent chat --continue --cache-friendly "继续上一件事"
```

`--cache-friendly` 不选会话，只跳过压缩并比较上一条 `request/context` 的 `systemFingerprint` / `toolsFingerprint`：没变打印 `cache: prefix unchanged`，变了打印 `cache: prefix drift` 和第一处动过的指纹。动态内容（`AGENTS.md`、memory）在 system 末尾，工具表在同一会话里保持同一份，这两条是代码已经守住的；`--cache-friendly` 只是把「压缩改写历史」这个最大的本地漂移源关掉，并在发请求前把漂移说出来。

**②″ 并发首步只让一个请求先冷启动。** 团队 worker、兄弟子代理如果在同一进程里同时起步，**且 system 与工具表逐字节相同**，本来会各自付一次冷启动。线路声明了 `staticPrefix: true` 时，`H-Agent` 会让组内第一个请求先发，其余最多等 2.5 秒；第一个请求的首个流事件一到，其余立刻出发，吃到已经写好的前缀。它只协调**当前这一波**，不把历史消息算进缓存；没有 `ttlMs` 就不假定下一波还热，未声明 `staticPrefix` 的线路完全不受影响。分组键是完整的 system+tools 指纹；team worker 目前两者为空，所以不同专家的 worker 也会同组，是否命中取决于首条 user message 的公共前缀——同正文的 fan-out 才有实测的 3/4 命中。真实网关的 4 并发对照与 `GatedProvider` 的边界见 [24-adr-prompt-cache.md](../decisions/24-adr-prompt-cache.md) §5.5。

**③ 测量。** 要打开 `allowsHistoryRewrite`、或想知道一条线路的缓存能活多久，先量：

```bash
h-agent cache probe --model <name> --wait 25m,30m,35m --yes
```

它先发一个本轮唯一的前缀（保证基线是写入），再按绝对偏移重发，用 `cacheRead > 0` 判暖，最后只输出一个括号：`ttl between 25m and 35m` 或 `ttl >= 35m`。
只给括号不给中点——中点是穿了衣服的猜测。不带 `--yes` 只打印计划并退出 2，避免误花 token。
一条线路的数字不能搬到另一条线路上用。

## 7. 界面

浏览器界面在 `web/`：React 19 + TypeScript + Vite，**没有 UI 框架、没有 CSS 框架**，
虚拟化自己写。构建产物 `web/dist` 被编进二进制。

| 面板 | 组件（`web/src/components/`） | 做什么 |
| --- | --- | --- |
| 左栏 | `ChatViewHost`、`SessionHeader` | 会话列表、新建、搜索 |
| 聊天流 | `ChatFlow`、`Transcript`、`ChatAssistantMessage`、`ChatProcessGroup` | 消息、思考要点、产物卡、虚拟滚动 |
| 统计条 | `ChatStatsBar` | composer 上方的轮/步、模型与工具用时、token 用量与缓存命中；右侧一枚**只读**缓存徽标（策略、裁剪条数、被拒），悬停给线路、改历史许可与字节数 |
| 工具卡 | `ToolCard` | 一次工具调用的输入、输出、截断提示 |
| 输入区 | `Composer` | 发消息、计划模式开关、附件、斜杠命令 |
| 审批 | `ApprovalDialog` | 对一次待批动作裁决 |
| 改动 | `TurnChanges`、`DiffList` | 按轮的改动；统一文本与左右两列可切换 |
| 编辑器 | `EditorPane`（Monaco，懒加载）、`FileTree`、`Tabs` | 读写文件、草稿、外部写盘提示 |
| 搜索 | `SearchPanel` | 整个工作区按子串搜，点命中跳到那一行并高亮 |
| 工作台 | `Workbench`、`WorkbenchPicker` | 切换能力包、标签页、停靠区 |
| 终端 | `TerminalPanel` | 命令行一次一条命令；本机 `full-access` 另有交互 PTY（xterm） |
| 目标 / 子代理 / 团队 | `GoalPill`、`SubagentPanel`、`TeamBoards` | 目标状态、子代理树、共享任务板 |
| 交付物 | `Presents` | `present` 登记过的文件清单 |
| 设置 | `SettingsPage`、`CapabilityPanel` | 外观与本进程被配置成了什么 |
| 状态栏 | `StatusBar` | 连接状态、重新同步、统计 |

桌面壳在 `apps/desktop`：Tauri 3 alpha（显式 `tauri-runtime-wry`），自己的 cargo workspace，启动时拉起本机服务再装窗口。
它**谁都不许 import**，也**不进 `check.ps1`**（否则 Linux CI 要装 webkit2gtk）。
