---
dir: crates/tool
layer: L2
role: registry, executor, policy, approvals and the builtin tools
public: [Tool, Call, Result, Limits, DefaultLimits, Registry, Executor, Policy, Rule, Rules, Decision, Approver, ApprovalRequest, AllowAll, Dangerous, builtin, Options, names, WebFetchTool, WebSearchTool, SearchConfig, SearchKind, WorktreeTool, RemoteWorktreeTool, PresentTool, ReadImageTool, GoalEndTool, BrowserCheck, BrowserSessionTool, CheckpointTool, RepoMapTool, LspTool, PtyTool, ComputerTool, OfficeReadTool, OfficeWriteTool, OfficeEditTool, LspServer, GOAL_META_KEY, MAX_IMAGE_BYTES, ALLOWED_MEDIA_TYPES, serve_job_daemon, stop_job_daemon]
may_import: [h-agent-core, h-agent-exec, h-agent-llm, h-agent-net, h-agent-run]
must_not:
  - import a crate from a higher layer
  - write event-log or approval events; session owns the log
  - claim behaviour that does not exist yet
gate: cargo run -q -p archcheck --offline
---

## 做什么

工具系统：`Tool` trait、注册表、一个在真正执行之前先落实策略与审批的执行器，以及内建工具。有
二十七个在本地永远注册（`fs_read`、`fs_write`、`fs_edit`、`fs_apply_patch`、`fs_glob`、`fs_grep`、`read_image`、`read_media`、`video_understand`、`read_pdf`、`data_inspect`、`data_query`、`chart`、`office_read`、`office_write`、`office_edit`、`office_merge`、`office_split`、`shell`、`todo_write`、`progress`、`environment`、`verify`、`worktree`、`present`、`checkpoint`、`repo_map`）；`session_trace` 在有会话日志时注册，`goal_end` 在目标循环里注册；平台工具只在对应能力被配置时才出现——`web_fetch` 需要一个网络客户端，`web_search` 还要再加一个端点或内置 `duckduckgo` 提供方，`research` 与 `web_search` 同条件注册（默认两轮：查询计划 → 搜索 → 先抓取一半来源 → 从第一轮标题/节选提取词项生成最多 2 条后续查询 → 搜索并补齐到 `maxSources`，`rounds:1` 可回退单轮；配置 `search.fallbacks` 时每条查询还会发给最多 4 个 fallback 后端，按归一化 URL 合并命中并用 `Search engines` 标明命中它的后端，随后按域名类别预排序（政府/教育/军政/政府间域名优先，其次 Wikipedia 与 MDN/Python/Rust 等参考文档，HTTPS 同类别加 1 分，同分保持后端与结果页顺序；2027-01-01 起 `web_fetch` 与 `research` 接受可选 `headers` 对象（Cookie/Authorization/API-key 等显式凭据，最多 16 项，拒绝 `Host`/`Content-Length`/`Transfer-Encoding`/`Connection`/`Upgrade` 与 CR/LF，跨源重定向丢弃凭证），`research` 每个成功来源新增 `Quality: N/10 (label; page-level heuristic)` 页面级质量行（按正文长度、`article`/`main` 结构、标题与段落、发布时间线索和链接密度打分）；单后端失败只记 `Search failures`，不影响其余结果）；输出带 URL/抓取时间/标题/节选的 Markdown 报告，PDF 来源走与 `read_pdf` 同一文本层抽取并标出页数，HTML 来源先经 `h_agent_net::article_text` 取正文（`article` 优先，其次 `main`；都没有时去掉 `nav`/`footer`/`aside`/`form` 后用容错元素树按段落字数/逗号/段落数/class-id 线索/链接密度做 Readability 风格打分，选主正文块并降权评论区与侧栏），扫描件/加密件与打不开的来源如实标成失败、不编造；HTML 来源另列最多 5 条同站链接，只列不抓、`meta.links` 计数，留给 `web_fetch` 跟进），`browser_check` 需要 Node 22 和本机 Edge/Chrome/Chromium，由 `BrowserCheck::available()` 在启动时探测；`lsp` 需要操作者配置 `lsp.servers`，`transcribe` 需要 `H_AGENT_ASR_CMD`，`image_gen` 需要 `H_AGENT_IMAGE_CMD`，`email` 需要 `H_AGENT_EMAIL_ADDRESS`、`H_AGENT_EMAIL_PASSWORD` 与至少一个 `H_AGENT_EMAIL_IMAP_HOST`/`H_AGENT_EMAIL_SMTP_HOST`（`H_AGENT_EMAIL_IMAP_SECURITY`/`H_AGENT_EMAIL_SMTP_SECURITY` 可选 `implicit|starttls`，默认 `implicit` 端口 993/465，`starttls` 默认 143/587；可选 `H_AGENT_EMAIL_CA_FILE` 追加私有根证书），`pty` 只在 Windows `full-access` 注册。`browser_session` 是同一 helper 的 `--serve` 模式：一个进程最多一个持久页面，动作 `start`/`navigate`/`snapshot`/`click`/`type`/`press`/`screenshot`/`status`/`close`，URL 与截图路径规则相同，进程重启即失；在 `Options.data_dir` 与 `Options.session_log` 都存在的本地 turn 里，`navigate`/`click`/`type`/`press`/`screenshot` 接受可选 `idempotencyKey`，receipt 落在 `<dataDir>/receipts/browser_session/`，同 key 同请求重放返回记录并标 `meta.idempotentReplay=true` 而不再驱动浏览器，`started` 无结果返回 `idempotency_ambiguous`，不同请求返回 `idempotency_conflict`，无 store 时返回 `idempotency_unavailable`；`start`/`snapshot`/`status`/`close` 拒绝 key，schema 只在有 store 时广告字段。`browser_check` 用无头浏览器打开一个默认只允许 loopback `http(s)` 或工作区内 `file://` 的页面；显式 `allowRemote:true` 时才接受普通 `http(s)`，最终重定向仍必须是无 userinfo 的 `http(s)`。它核对 selector / 文本 / wait·click·type·press 动作、截一张工作区内的 PNG，并读控制台错误；它在 shell 沙箱之外启动浏览器，所以受限模式下策略是 `ask`。`goal_end` 只在设置了 `Options.goal` 时注册，因为它的唯一读者就是开启这一轮的那个循环。`environment` 只读 `.h-agent/environment.json`，把 setup / maintenance / verify 命令作为声明交给模型；它自己不执行任何一条命令，执行仍走 `shell` 和沙箱。`shell` 可以带 `escalate:true` 请求一次无沙箱执行；策略把它变成一次 `ask`，执行器只在操作者同意后给这一次 `Call` 盖上内部证明（`approved_escalation`，不参与反序列化），没有证明的工具调用不会启动进程。`Options.data_dir` 与 `Options.session_log` 都存在时，`shell` 还接受 `idempotencyKey`：进程启动前在 `<dataDir>/receipts/shell/<session-hash>/<workspace-hash>/` 写 `started`，结束后改写为带结果的 `done`；同 key 同身份的重试返回记录并标 `meta.idempotentReplay=true`，`started` 无结果返回 `idempotency_ambiguous`，不同命令复用 key 返回 `idempotency_conflict`，写完 `done` 失败则保留输出并返回 `idempotency_receipt_failed`。`Options.remote` 被设置时，`shell` 把同一条命令交给 OpenSSH（`BatchMode=yes`、`StrictHostKeyChecking=yes`，目标与工作区由 `RemoteShell` 校验），在远端 `cd <workspace> && /bin/sh -lc <command>` 执行；结果 meta 记 `sandbox:"ssh"`、`remoteTarget`、`remoteWorkspace`，`escalate` 在远端模式下被拒绝。默认远端账户是边界；`--ssh-sandbox` 是显式 bubblewrap opt-in，探测失败即拒绝执行。`Options.remote_fs` 被设置时，五个 `fs_*` 工具换成 `RemoteFsRead`/`RemoteFsWrite`/`RemoteFsEdit`/`RemoteFsGlob`/`RemoteFsGrep`，直接操作同一 SSH 工作区；`read_image` 换成远端实现（8 MiB 上限、返回 image part）；`read_media` 换成远端实现（同一套容器解析读文件头尾，`attach` 可带 ≤8 MiB 整文件，远端不跑 frames/transcript）；`read_pdf` 只在本地注册，远端模式没有对应替代，`environment` 读远端 `.h-agent/environment.json`，`verify` 读同一份远端清单并在远端执行命令，`present` 校验远端常规文件后把 `host:/workspace/...` 路径与 `remote` 元数据追加到本地 `presented.jsonl`；`Options.data_dir` 与 `Options.session_log` 都存在时，本地与远端 `present` 都接受 `idempotencyKey`，在追加前认领、写入后记录结果，同 key 同身份的重放只返回记录而不再追加，`started` 无结果返回 `idempotency_ambiguous`，不同文件/主机/workspace 复用 key 返回 `idempotency_conflict`，`worktree` 用远端 `git` 做 create/list/remove，`browser_check` 在远端 Node 22 + Chromium 探测通过时注册为第十五个工具（helper 与截图留在远端）。本地同名工具不注册。远端 `worktree` 的 checkout 不改变 `fs_*` 的活动根，模型要用 `shell` `cd` 进它。同一个 `RemoteFs` 还实现 `list`/`read`/`write_atomic`/`git`/`sha256`/`search_substring`，供 `h-agent web --ssh-fs` 的 `WorkspaceBackend` 使用，所以浏览器文件面不是第二套 SSH 代码。远端图像的历史钩子用同一个 `RemoteFs` 按相对路径重读，因此下一轮不会从本地工作区找图。远端脚本用 `realpath` 检查 workspace 边界，写路径逐段创建父目录；远端 `fs_write` 先读目标，字节相同就返回 `unchanged` 而不发写脚本。默认远端账户是边界，`--ssh-sandbox` 是显式 bubblewrap opt-in，探测失败即拒绝。`fs_*`、`read_image`、`read_media`、`read_pdf`、`video_understand` 与 `transcribe` 也在 `workspace-write` 下用同一个证明打开一次工作区外路径；`full-access` 下执行器在策略允许后直接给这九种路径工具无界证明，和 `shell` 一样不再保留第二道 containment。本地 `read_image` 获批后会留下绝对 `imagePath` 与 `outsideWorkspace` 标记，供下一轮重读；远端 `read_image` 与远端 `read_media` 都不接受 `escalate`，记录相对路径。执行器从不写事件；循环从 `Call` 和 `Result` 值里记录这次调用与结果。`Result.parts` 是唯一不进日志的字段：在每一种线格式上，工具结果都是一条文本消息，所以产出像素的工具（`read_image`、`read_media --frames`）把像素放在这里返回，由循环把它们作为后续的 user 消息转发出去。

`IdempotentTool<T>`（`src/safety/receipt.rs`）是所有外部动作的统一幂等包装器：有 receipt store 时给内层工具 schema 补可选 `idempotencyKey`，调用时校验并剥掉 key 再转交，按 `scope_prefix:<approved_escalation>` 与规范化参数认领；同 key 同请求重放返回记录（`meta.idempotentReplay=true`）且不再执行，`started` 无结果返回 `idempotency_ambiguous`，不同参数返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`，非字符串 key 返回 `bad_args`。`transcribe` 与 `image_gen` 在 `Options.data_dir` 与 `Options.session_log` 都存在时分别接入 `<dataDir>/receipts/transcribe/`、`<dataDir>/receipts/image_gen/`；`email` 的 `send` 动作接入 `<dataDir>/receipts/email/`（`list`/`search`/`read` 拒绝 key），其余动作不带 key 时行为不变。`runtime` 的 MCP 桥、CLI 的运行时 MCP 刷新桥也复用这个包装器（见 `crates/runtime/README.md`）。

`data_inspect` 描述而不是查询：读一个 ≤32 MiB 的文件（更大的 CSV/TSV/JSONL/NDJSON 改走逐行流式读取前 50000 行并在 `note` 标明前缀，其余格式仍拒绝），识别 CSV、TSV、JSON（对象数组、位置数组、单对象、标量）、JSONL（`.jsonl`/`.ndjson`，每行一个 JSON 值、对象键可不同）与 Markdown 表格，还可用只读连接读取 SQLite 数据库里的一个表或视图（`table` 可选，默认第一张用户表并在 `note` 里列出全部表名；最多读 50000 行，超过时明确标出只读前缀）。返回行数、列名、推断类型（integer/number/boolean/date/text/null）、空值计数、数值列异常值摘要（≥4 个有限值按 Tukey IQR 1.5 倍围栏，文本列行内给计数/围栏/样例，`meta.outliers` 按键给 `count`/`low`/`high`/`examples`）与有界样本。CSV/TSV 解析按 RFC 4180 处理引号、双引号与字段内分隔符；空表返回 `data_malformed`，不冒充“零列”。`rows` 默认 8、上限 50，样本被截断时结果明确说明；它只读本地文件，`--ssh-fs` 下不注册。

`data_query` 用同一套加载入口（`data::load`）查询同一批表格（含 JSONL 与 SQLite 表/视图，SQLite 用同一个可选 `table` 参数；超过 32 MiB 的 CSV/TSV/JSONL/NDJSON 流式读取前 50000 行前缀并显式注明）：`where` 过滤（`= != < <= > >= contains in empty not_empty`，多个条件按 AND）、`groupBy`（一列或多列）+ `aggregates`（`count`/`count_distinct`/`sum`/`avg`/`min`/`max`/`median`，聚合时取代 `select`）、`select`、`sort`、`limit`/`offset`；默认输出对齐文本表，`format` 可选 `json`/`csv`/`markdown`，单次最多返回 500 行（`limit` 默认 50），结果 `meta` 带 `rowsMatched`/`rowsReturned`/`totalRows`/`columns`。SQLite 还可传 `sql` 执行单条只读 `SELECT`/`WITH`（不能与结构化条件同用）：只读连接 + `query_only` + defensive 配置 + 仅允许 SELECT/READ/FUNCTION/RECURSIVE 的 authorizer + 5 秒进度回调（或调用截止时间）中断，最多读 50000 行并标 `truncated`，结果 `meta` 回显 `sql` 便于复算。策略 `Read`，三种模式 `allow`，只读本地文件，`--ssh-fs` 下不注册；子代理只读白名单包含它。

`chart` 纯 Rust 渲染独立 SVG/PNG（不启动浏览器、不依赖绘图库、不走网络）：SVG 为字符串拼装，PNG 由 `raster.rs` 画进 RGB 像素缓冲并用现有 `flate2` 编码（内置 ASCII 5x7 位图字体，非 ASCII 标签画占位框，中文标签请用 SVG）；`bar`/`line`/`area`/`pie` 取内联 `labels`+`values`/`series`，或 `file`+`x`/`y` 读同一套表格解析器；`flow` 把有序 `steps` 画成带箭头的框；支持 `title`、`width`/`height`（240–2000，默认 720×420）、`overwrite`。按扩展名写一个 `.svg` 或 `.png` 文件（已存在且未 `overwrite` 返回 `chart_exists`；`meta.format` 为 `svg`/`png`），策略 `Write` 且写路径受工作区 containment 约束，`--ssh-fs` 下不注册；子代理只读白名单不包含它。

`office_read`、`office_write`、`office_edit`、`office_merge`、`office_split` 是本地原生 OOXML 工具，和 `h-agent office` 命令共用 `src/builtin/office/fmt.rs`：不依赖 Office、Python 或 LibreOffice，只处理 DOCX/XLSX/PPTX。`office_read` 返回文档段落/表格/页眉页脚文本/批注、工作表单元格（公式保留字符串，不重算）或幻灯片文字/备注；`office_write` 按 JSON 规格创建文件（DOCX 文本块/表格/图片/页眉页脚/批注/模板占位符、XLSX 列宽/表头加粗/冻结首行/数字格式、PPTX 标题/要点/图片/表格/演讲者备注），默认拒绝覆盖已有文件；`office_edit` 只在现有文本元素内替换并逐字节保留其余包内部件；`office_merge` 合并两个以上 DOCX、XLSX 或 PPTX（DOCX 追加合并：追加方的图片/外部链接/批注/页眉页脚复制部件并重绑关系、冲突样式导入 `MergedN_<styleId>`、批注 id 重编号并保留独立节；脚注/尾注合并并重编号、域与正文节内分节符原样保留、修订 `w:ins`/`w:del` 保留并统一重编号（正文/批注/脚注尾注/页眉页脚）、编号定义合并重编号并同步正文 `w:numId`（含图片项目符号图片与关系）、书签 id/名称重映射并同步内部锚点；文本框/VML `w:pict`/`mc:AlternateContent` 保留并补齐基础文档缺失的命名空间、嵌入对象（`w:object`/`oleObject`/`package`）复制 `word/embeddings/*` 部件并重绑关系；XLSX：保留首个工作簿，追加后续工作表，重名加后缀，共享字符串追加并重映射，带非默认样式或富部件的追加表返回 `office_unsupported`；PPTX：保留首个演示文稿，追加幻灯片（同名版式复用基础版式，否则复制其版式、母版与主题），复制图片/备注，拒绝图表/音视频/OLE 等关系），`office_split` 对 DOCX 按标题级别或固定块数拆分、对 PPTX 按演示顺序逐页或每 N 页拆分、对 XLSX 按工作簿顺序逐表或每 N 表拆分并复制完整包部件，二者与 CLI 共享 `office_exists` 默认拒绝覆盖与工作区路径解析。五者的路径都经共享工作区解析器（支持已批准的一次工作区外操作），`--ssh-fs` 下不注册，子代理只读白名单不包含它们。策略：`office_read` 为 `Read`（`workspace-write` 下只读放行），其余四个为 `Write`（`workspace-write` 放行、`read-only` 拒绝）。在 `Options.data_dir` 与 `Options.session_log` 都存在的本地 turn 里，四个写工具接受 `idempotencyKey`：receipt 落在 `<dataDir>/receipts/office_<write|edit|merge|split>/`，同 key 同请求的重放直接返回记录（`meta.idempotentReplay=true`）而不再改盘，`started` 无结果返回 `idempotency_ambiguous`，不同参数复用 key 返回 `idempotency_conflict`；带 key 但本轮没有 receipt store 时返回 `idempotency_unavailable`；无 receipt store 时 schema 不广告该字段。

`read_image` 默认把图片作为 image part 交给模型；`ocr:true` 时不附图片，改走本机 OCR 命令（默认 `tesseract {input} stdout -l {lang} tsv`，可用 `H_AGENT_OCR_CMD` 覆盖，模板必须含 `{input}`，`lang` 默认 `eng`、支持 `eng+chi_sim` 这类 Tesseract 语言码），把 Tesseract TSV 解析为逐行文本、像素坐标框与置信度（文本上限 40000 字符并标 `ocrTruncated`，`meta` 给出行数/词数/平均置信度/字符数）；缺命令或无法启动返回 `ocr_unavailable`，命令失败或输出不是 TSV 返回 `ocr_failed`，非图片在启动引擎前仍以 `binary` 拒绝；`--ssh-fs` 远端实现没有 OCR，OCR 只在本地注册。受限模式下 `ocr:true` 和 `read_media` 的抽帧/转写一样需要操作者审批（`ask`）。

`read_pdf` 是本地工具：手写解析对象、对象流、页树与内容流，解 Flate/ASCIIHex/ASCII85/RunLength/LZW，按 `/ToUnicode` 还原文本；`pages` 是 1-based 选择，`max_chars` 默认 40000、上限 200000，文件上限 64 MiB。它拒绝加密 PDF，扫描件返回“没有可提取文本”并标 `likelyScanned`，不提供 OCR、解密或渲染；DCT/JPX/CCITT 图片滤镜只记 note。`--ssh-fs` 不注册它，远端 PDF 仍要另想办法。

`read_media` 是本地工具：读文件头与尾各最多 8 MiB，解析 WAV、MP3、FLAC、OGG、MP4/MOV/M4A、MKV/WebM、AVI、FLV、ASF/WMV、MPEG-TS（含 H.264/HEVC SPS 裁剪后分辨率、MPEG-1/2 序列头及 MPEG-4 Part 2 VOL / VC-1 序列头分辨率）的
容器、时长、视频编码/分辨率、音频编码/采样率/声道；不把整个视频读进内存。`frames` 用 `H_AGENT_FFMPEG`（或 PATH 里的 `ffmpeg`）按时间抽 1–12 张 PNG，单帧上限 8 MiB、合计上限 16 MiB，作为 image parts 返回；`transcript` 用 `H_AGENT_ASR_CMD`（命令里必须有 `{input}`）读音频并返回 stdout。没有引擎时分别返回 `media_decoder_unavailable` / `media_asr_unavailable`；它不内置解码器或 ASR。`attach` 把整个文件（≤8 MiB）作为 Audio/Video part 返回，交给支持 inline media 的 provider；`--ssh-fs` 不注册它。

`transcribe` 是一等音频转写工具：输入本地音频路径，命令来自 `H_AGENT_ASR_CMD`（模板必须含 `{input}`，可选 `{start}`/`{end}` 占位符接收分段起止秒数）。长音频按字节上限与时长（默认 600 秒，可用 `chunk_seconds` 覆盖，10–3600）分段，逐段调用引擎并按字节占比回填起止秒数，合并为带每段 `start`/`end`/`text` 与全文的结果；分段临时文件写在系统 TEMP 下，调用结束即清理，不留在仓库。非音频容器（WAV/MP3/FLAC/OGG/MP4/MOV/M4A/AVI/MKV/WebM 魔数之外）在启动引擎前以 `binary` 拒绝；缺命令/无法启动返回 `asr_unavailable`，命令非零退出、超时、输出超限或无可用文本返回 `asr_failed`；全文 40000 字符封顶并标 `transcribedTruncated`，`meta` 记段数、时长、引擎、字符数与截断标记。未配置 `H_AGENT_ASR_CMD` 时工具不注册；`--ssh-fs` 远端模式不注册。受限模式下它和 OCR/抽帧一样需要操作者审批（`ask`）。

`video_understand` 是一等视频证据工具：只在本地面注册（`--ssh-fs` 不注册），读本地 MP4/MOV、MKV/WebM、AVI、FLV、ASF/WMV、MPEG-TS 容器并要求含视频轨，复用 `read_media` 的解析与 ffmpeg 按时间点抽最多 12 帧（默认 4，`frames:0` 仅元数据）作为 image part 交给模型，并在有音轨且 `H_AGENT_ASR_CMD` 可用时经 `transcribe` 附上转写；`question` 可选（≤2000 字符）回显，`transcript:true` 无音轨报 `bad_args`、缺 ASR 报 `asr_unavailable`，缺 ffmpeg 报 `media_decoder_unavailable`，坏容器报 `media_malformed`；仅元数据受限模式 allow，抽帧/转写受限模式 ask、`full-access` allow，接受 `escalate:true` 读一个工作区外路径。不内置视频模型、不调用云端，只返回证据，不编造描述。

`image_gen` 是一等图像生成/编辑工具：输入 `prompt` 与工作区相对输出 `path`（`.png`/`.jpg`/`.jpeg`/`.webp`），可选 `input` 作为编辑源图以及 `negative_prompt`/`width`/`height`/`seed`/`overwrite`。命令来自 `H_AGENT_IMAGE_CMD`，模板必须含 `{prompt}` 与 `{path}`；编辑时模板还必须含 `{input}`，非图片源图在启动命令前以 `binary` 拒绝。引擎先写同目录临时文件，只有嗅探为 PNG/JPEG/WebP/GIF/BMP/TIFF/ICO 且非空、≤64 MiB 才原子发布到目标；已有目标未传 `overwrite:true` 返回 `image_exists`，缺命令/模板不合法返回 `image_unavailable`，命令非零退出、超时、输出超限、未写文件或非图片字节返回 `image_failed`，失败会清理临时文件。它不内置生成模型、不调用云端服务；未配置 `H_AGENT_IMAGE_CMD` 时不注册，`--ssh-fs` 远端模式不注册；受限模式下 `workspace-write` 为 `ask`，`read-only` 拒绝，`full-access` 为 `allow`。

`fs_apply_patch` 接受 `*** Begin Patch` / `*** Add File` / `*** Update File` / `*** Delete File` / `*** End Patch` 的 Codex 风格补丁，把整份补丁和每个 hunk 先在内存里试应用；路径越界、文件缺失、非 UTF-8 或 hunk 不匹配都会在写盘前拒绝整份补丁。写盘阶段按文件顺序执行，跨文件不是事务：中途 I/O 失败会返回 `partial` 和已经写过的路径，不冒充原子。它没有单一路径参数，因此策略按模式放行或拒绝整件工具，路径 containment 由工具自己执行；远端 `--ssh-fs` 不注册它，远端多文件修改仍走 `RemoteFsEdit` 逐次编辑。

`job` 只在 `Options.sandbox` 存在且不是 `--ssh-fs` 时注册：后台命令必须和 `shell` 一样先过同一个 enforcer，不能成为绕过沙箱的第二条路。它用 `start` / `list` / `status` / `output` / `kill` / `runs` 六个动作管理作业：`runs` 读取统一运行记录并可按 `kind` / `status` 过滤，返回 process job 与 workflow 两类记录；其余动作的管理对象是进程作业，每个作业是独立线程里的 `Pipe::run_with_cancel_capture`，stdout 与 stderr 合流写进 `<workspace>/.h-agent/jobs/<id>.log`，超过 8 MiB 截断并标记，`output` 按字节偏移分页；同时把状态写进 `.h-agent/jobs/<id>.json` manifest，并同步到统一运行记录 `.h-agent/runs/<id>/run.json`（`kind: "process"`，冻结的 job manifest 继续作为 CLI 兼容视图）。没有 daemon 时作业属于当前进程：重启后 `list` / `status` / `output` 会读 manifest，旧记录标成 `orphaned`。`kill` 对当前进程拥有的作业直接取消；对另一个仍存活进程拥有的作业，则通过统一运行记录写入持久取消请求，由拥有进程的监控线程续租并轮询 `run.json`，看到请求后取消子进程树；owner 已死或没有运行记录时仍拒绝，并说明没有声称作业已杀。`builtin::serve_daemon` 是另一个显式持有者：`h-agent job daemon` 为同一工作区、同一 sandbox 名写 `.h-agent/jobs/daemon.json`（pid + 每秒心跳）并消费 `.h-agent/jobs/requests`；工具看到活心跳就把 start/kill 写进请求目录，后续进程从 manifest 读到 `running -> killed` 的真实状态。`builtin::stop_daemon` 是 `h-agent job stop` 的实现：写一个 stop 请求并最多等五秒看 pid 退出，超时说明请求可能之后仍被执行。心跳过期、pid 已死或 sandbox 名不同就不接管，宁可报 `orphaned` 也不声称一个不属于自己的句柄。`Options.data_dir` 与 `Options.session_log` 都存在时，`job` 的 `start` 也接受 `idempotencyKey`：在发出进程或 daemon 请求之前认领，返回后把含 job id 的结果写成 receipt；同 key 同身份的重放返回原结果并标 `meta.idempotentReplay=true`，只找到 `started` 则返回 `idempotency_ambiguous`，命令、超时或沙箱不同则 `idempotency_conflict`。重放不验证 job 是否仍在运行，状态仍以 `status` 与 manifest 为准。最多同时跟踪 64 个作业；`parallel_safe` 为 false，因为启动顺序和日志起点需要可解释。

`session_trace` 只在 `Options.session_log` 被设置时注册，读的就是这一份 append-only 日志，没有路径参数。它按序号、事件类型和轮次过滤，未知事件类型作为 `known:false` 的数据返回，未知版本则拒绝整份读取而不是解释一半；它从不改写日志。默认返回 30 条、最多 200 条，输出仍受 `Limits` 截断。

`checkpoint` 在 `.h-agent/checkpoints/<id>/` 写 `manifest.json` 与按索引命名的 blob，动作是 `create`/`list`/`restore`/`discard`。`fs_write`、`fs_edit`、`fs_apply_patch` 在写盘前调用 `before_write`；快照失败就不写。最多 64 个文件、单文件 32 MiB、合计 128 MiB、保留 64 份；恢复逐文件写，中途失败返回 `checkpoint_partial`，且恢复前不再自动快照，所以 restore 本身是破坏性动作。已批准的工作区外写不快照，meta 写 `checkpointSkipped: "outside_workspace"`，因为快照只表示工作区相对路径。

`fs_edit` 在 `Options.data_dir` 与 `Options.session_log` 都存在时接受 `idempotencyKey`，本地与远端工具集都是：在读写之前认领 `<dataDir>/receipts/fs_edit/` 下的 receipt，写完把结果记成 `done`；同 key 同身份的重放返回记录并标 `meta.idempotentReplay=true`，不再碰文件，只找到 `started` 返回 `idempotency_ambiguous`，路径、文本、本地审批范围、远端主机或远端 workspace 不同返回 `idempotency_conflict`。不带 key 时行为不变，`old` 已不存在仍是错误，不猜成“已经应用过”。receipt store 在打开时清理：超过 30 天的删除；单个会话最多 2048 份，超出只最旧优先淘汰 `done`，`started` 只按年龄退休；解析不出的文件永远不删。

`fs_apply_patch` 在同一对条件下也接受 `idempotencyKey`，receipt 落在 `<dataDir>/receipts/fs_apply_patch/`。它先做纯语法解析，再认领 key，然后才读文件、建 checkpoint、逐个写；同 key 同 patch 的重放直接返回记录，不再解析 hunk，也不会再读或写文件。只找到 `started` 返回 `idempotency_ambiguous`，不同 patch 或 workspace 返回 `idempotency_conflict`；规划失败的结果会作为 `done` 记录，因为那次尝试确实没有写入。

本地 `worktree` 的写动作（`create`/`remove`/`merge`/`reclaim`）在同一对条件下也接受 `idempotencyKey`，receipt 落在 `<dataDir>/receipts/worktree/`：名称校验通过后才认领 key，同 key 同动作与名字的重放返回记录并标 `meta.idempotentReplay=true`，不再运行 git；`started` 无结果返回 `idempotency_ambiguous`，不同动作或名字复用 key 返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`。只读 `list` 不接受 key，schema 只在有 store 时广告该字段。远端 `worktree` 的 `create`/`remove` 也接受 `idempotencyKey`（同一 `<dataDir>/receipts/worktree/`，按远端主机与 workspace 定身份）：同 key 重放不再发起 SSH；`list` 同样不接受 key。

`repo_map` 是只读启发式结构图：按源码扩展名扫描，跳过 `.git`/`target`/`node_modules`/`bin`/`.h-agent`/`dist`/`build`/`.cache`/`vendor`，跳过二进制与超过 1 MiB 的单文件；用 regex 抽定义，按引用计数与 `focus` 邻近度排序。`maxFiles` 只限制展示，不提前停止扫描；扫描总预算 64 MiB / 20 秒，输出在 `Limits` 之外再有 16 KiB 默认上限。策略在三种模式都 `allow`，声明 20 秒 deadline，`parallel_safe=true`。

`lsp` 的客户端在 `src/lsp/{protocol,client}.rs`：Content-Length 帧、initialize/initialized、同步请求、超时与 server 请求应答；`LspManager` 最多 4 个客户端、10 分钟空闲回收。`builtin/files/lsp.rs` 提供 `symbols`/`definition`/`references`/`hover`/`diagnostics`，位置是 1-based 行与 UTF-16 列。语言服务器只来自 `Options.lsp`（CLI 从 `lsp.servers` 的可用项构造），`read-only`/`workspace-write` 为 `ask`，`full-access` 为 `allow`；`diagnostics` 只走 pull，不支持就返回 `lsp_unsupported`。stderr 当前丢弃，不进日志。

`pty` 只在 `Options.pty`（CLI 仅在 Windows `full-access` 设置）注册，`h-agent-exec` 的 ConPTY 会话提供 `start`/`write`/`resize`/`kill`/`status`。工具层维护最多 4 个进程内会话，输出写到 `<workspace>/.h-agent/pty/<id>.log`，8 MiB 封顶并按字节偏移分页；`parallel_safe=false`、无 deadline。Unix 上 `PtySession::start` 返回 typed unsupported。Windows enforcer 无法装进 pseudoconsole 的 `CreateProcessW`，所以受限模式不注册它，策略里还显式 `deny`，避免手写包把它放回来。

`email` 是内置本地邮件工具（不依赖工作区，`--ssh-fs` 下仍按配置注册），只在操作者环境变量给齐账号与至少一个端点时出现：`address` 与 `password` 只从 `EmailConfig` 取，不进入参数 schema/结果；`H_AGENT_EMAIL_IMAP_SECURITY`/`H_AGENT_EMAIL_SMTP_SECURITY` 选择隐式 TLS（默认，993/465）或 `starttls`（143/587），可选 `H_AGENT_EMAIL_CA_FILE` 在公网根之外追加私有 PEM 根证书（不可读/无可用证书时视为配置不完整，工具缺席）。端点经 `h_agent_net` 建立 TLS（`Connection::upgrade_tls` 在 STARTTLS 协商后原地包装同一 TCP 流），不回退明文，STARTTLS 服务器未宣告或缓冲里有多余字节时直接失败；主机名限 ASCII 字母数字与 `.-_:` ，非法或不完整配置返回 `email_unavailable`，网络/认证/协议失败返回 `email_failed`。动作只有 `list`（`LIST "" "*"` 解析邮箱）、`search`（`UID SEARCH ALL` 取最新 `limit` 封顶 50 的 UID 并只用 `BODY.PEEK[HEADER.FIELDS (...)]` 读摘要）、`read`（`UID FETCH <uid> (BODY.PEEK[])`，解码头部 RFC 2047、multipart 递归、base64/quoted-printable，HTML 经 `h_agent_net::to_text` 转文本，正文截 20000 字符）与 `send`（`to` 1–20 个去重 addr-spec，单行无控制字符的 `subject` 非 ASCII 用 RFC 2047 UTF-8 base64，`body` 非空且 ≤200000 字节，SMTP `EHLO`/`AUTH LOGIN`/`MAIL FROM`/`RCPT TO`/`DATA` 点填充/`QUIT`；STARTTLS 后重发 `EHLO`）。默认用 `EXAMINE`（只读信箱）与 `BODY.PEEK`，不标记已读；所有模式策略均为 `ask`，凭据只在操作者本地环境。边界：不支持明文/SMTP 535 之外的认证方式、附件/草稿/删除/移动、HTML 发信与 IPv6 方括号主机；IMAP/SMTP 状态机（含 STARTTLS 能力检查与升级前登录）有脚本化流测试，但无真实 TLS 账号联调。

`computer` 与 `pty` 同一道门：只有 Windows `full-access` 且没有远端文件面时注册。它把 Win32 的 GDI 抓屏、显示器/窗口枚举、窗口聚焦和 `SendInput`/`mouse_event` 放在 `h-agent-exec::computer`（本 crate `forbid(unsafe_code)`），自己只做参数检查与报告。`monitors` 列出每块显示器的 `index`、`primary` 标记与虚拟桌面物理矩形（可含负原点）；`windows` 列出可见顶层窗口的 handle、标题、进程号、矩形和最小化状态；`focus` 按 handle 尝试切前台，Windows 拒绝时如实报错。`screenshot` 写主屏 32 位 BMP（传 `monitor` 抓指定显示器）到 `<workspace>/.h-agent/screenshots/`，`screenshot_window` 按 handle 写窗口 BMP（`PrintWindow`，含被遮挡窗口），均返回 `path`/`width`/`height`，可交给 `read_image`；`move`/`click`/`drag`/`scroll`/`type`/`key` 坐标是虚拟桌面物理像素，传 `monitor` 时坐标改为相对该显示器左上角且必须落在其中，越界或 GDI/SendInput 失败都如实报错。显示器索引在每次枚举按 x/y 排序后分配；OS 级显示器事件由 `h-agent-exec::computer::display_event_state()` 监听（隐藏顶层窗口接收 `WM_DISPLAYCHANGE` 与显示器接口设备到达/移除通知并累加序号），观察时记录布局指纹（索引/主屏/矩形）与事件序号，任一变化后下一次破坏性输入前清空观察状态并以 `COMPUTER_CODE_OBSERVE_FIRST` 要求重新观察；`monitors` 成功结果带 `meta.layout` 与 `meta.displayEvents`（`sequence`/`watcher`）；仍仅支持 Windows。在 `Options.data_dir` 与 `Options.session_log` 都存在的本地 turn 里，`move`/`click`/`drag`/`scroll`/`type`/`key` 这些输入动作接受可选 `idempotencyKey`，receipt 落在 `<dataDir>/receipts/computer/`：同 key 同请求重放直接返回记录并标 `meta.idempotentReplay=true`，不再向桌面发送输入；`started` 无结果返回 `idempotency_ambiguous`，不同请求复用 key 返回 `idempotency_conflict`，无 store 时带 key 返回 `idempotency_unavailable`；观察、`focus` 与 `release` 不接受 key（分别避免跳过截图/窗口状态或释放动作），schema 只在有 store 时广告该字段。

## 目录

`src/lib.rs` 只保留模块清单和公开 re-export；协作者按“边界、执行、安全、内建工具”分目录：

| 目录 | 负责什么 |
| --- | --- |
| `src/boundary/` | `Tool`/`Call`/`Result`/`Meta` 的冻结契约和参数解码 |
| `src/execution/` | 审批、asker、batch、executor、registry、远端 shell、输出截断、状态目录常量 `state.rs`，以及 `ExecutionWorld`（文件面/进程面在哪台机器上的唯一描述） |
| `src/safety/` | 工作区路径解析、策略规则和幂等 receipt |
| `src/ptc/` | 语句级工具绑定的脚本引擎（`mod.rs`，`rquickjs` + `Bridge`）与 `run_script` 适配器（`tool.rs`） |
| `src/lsp/` | LSP 帧协议、客户端和 server 管理 |

内建工具另有独立分层：

`src/builtin/mod.rs` 仍是内建工具的唯一清单；工具实现按“文件与代码、运行时、媒体、数据、图表、Office、网络、工作区、会话”分目录。`#[path]` 只改变文件位置，模块名仍是 `crate::builtin::fs`、`crate::builtin::browser` 这些平面路径，`all()` 和外部引用不用改。

| 目录 | 负责什么 |
| --- | --- |
| `src/builtin/files/` | `fs_*`、`fs_apply_patch`、行号映射、repo map、LSP |
| `src/builtin/runtime/` | `shell`、`pty`、后台 `job`、桌面 `computer` |
| `src/builtin/media/` | 图片、音视频、PDF 读取 |
| `src/builtin/data/` | `data_inspect` 与 `data_query`：CSV/TSV/JSON/JSONL/Markdown 表与 SQLite 表/视图的结构描述、查询与聚合 |
| `src/builtin/charts/` | `chart`：纯 Rust SVG/PNG 柱状/折线/面积/饼图与流程图（`raster.rs` 负责 PNG） |
| `src/builtin/office/` | `office_read`/`office_write`/`office_edit`/`office_merge`/`office_split` 与原生 OOXML 读写层（`fmt.rs`，`h-agent office` 命令共用） |
| `src/builtin/web/` | `web_fetch`/`web_search`、`research`（研究编排，复用前两者的抓取与检索，PDF 复用 `read_pdf` 的文本层抽取）、浏览器检查与会话，以及内嵌的 `browser_helper.mjs` |
| `src/builtin/comms/` | `email`：本地 IMAP/SMTP 隐式 TLS 邮件读取与发送 |
| `src/builtin/workspace/` | checkpoint、worktree、present、verify、environment 和远端文件面 |
| `src/builtin/session/` | ask、danger、final_answer、goal、progress、session_trace、todo |

新增工具先选目录，再在 `builtin/mod.rs` 里加 `#[path = "<dir>/<file>.rs"] pub mod <name>;`；模块名不要跟着目录改。`browser_helper.mjs` 必须和 `browser.rs`、`browser_session.rs` 留在同一个目录，`include_str!` 才不需要额外路径。

## 公开面

`Tool`、`Call`、`Result`、`Limits`、`DefaultLimits`、`Registry`、`Executor`、`ExecutorOptions`、`Policy`、`PolicyFunc`、`Rule`、`Rules`、`Decision`、`Approver`、`ApprovalRequest`、`AllowAll`、`RemoteShell`、`RemoteSandbox`、路径助手、截断助手、`Dangerous`，以及 `builtin` 模块的 `all(&Options)`、`names(&Options)`、`Options`、`FsApplyPatch`、`SessionTrace`、`BrowserCheck`/`RemoteBrowserCheck` 等平台工具和 `SearchConfig`。

两样东西故意住在这里而不是各层各写一份：`is_edit_tool(name)`（哪些工具算“编辑”）与
`Result::with_auto_verify(verify)`（怎么把一次 `verify` 折叠进编辑结果）。宿主、子代理、
team worker 三个 runner 都要用，拷贝已经漂过一次——一份传 `truncated`，一份不传。

`Registry` 的常规入口仍是 `register_arc`（重名 panic）。为“服务器在会话中途换了工具表”这类原地刷新，另有 `upsert_arc` 与 `remove`：前者替换同名项并返回旧值，后者按名字移除并返回它。调用方必须拥有那个名字；用它们覆盖内置工具是调用方的错误，不是 registry 的便利。

## 外部动作回执试点（G06）

`external_action.rs` 为“支持回查的连接器”提供独立于本地文件/命令 receipt 的意图账本。调用方在 `perform` 时给出稳定 `intentId`、操作名与参数；账本先落 `pending` 再调用 `VerifiableConnector::execute`。连接器明确返回完成后记 `confirmed`；明确拒绝记 `rejected`；如果请求可能已被服务受理但回包丢失，记 `needs_verification`，绝不自动重试 `execute`。同一意图再次 `perform` 或重启后 `resume` 时，只调用 `query(intentId)`：查到完成/拒绝才推进终态，`Pending`/`NotFound`/查询失败都保持待核验；`NotFound` 不被当作未执行证据。同一意图换操作或参数直接拒绝，新动作必须用新的 `intentId`，因此重复意图不会重复执行，而明确的新意图可以再次执行。该试点默认不接入任何真实连接器、不发起网络调用，测试只用本地模拟连接器；宿主或 MCP 适配器接入时负责把它的查询能力映射到这个 trait。

## 依赖与边界

不要让执行器自己决定策略。策略是数据（`Rule`），由调用方合并进来；一个把 shell 硬编码成 `ask` 的执行器，离开 shell 就没法测试。shell 与 worktree 命令只用 `h-agent-exec`。文件系统路径一律在调用方给出的 workspace 下解析，绝不从进程 CWD 推断。

网络访问是 `h-agent-net` 的职责，不是本 crate 的：一个自己伸手够网的工具，等于第二套 TLS 栈，还自带一套关于信任根、deadline 和重定向的看法。需要网络的工具接收一个 `Arc<h_agent_net::Client>`，调用方没有它时这个工具就不注册，于是「没有网络」在工具列表里就能看见，而不是一次一次调用地失败。

## 不要做

- 不要导入 `h-agent-session`、`h-agent-agent`、`h-agent-server` 或任何更高层。
- 不要在工具真正允许执行之前先跑它；需要审批时，也要先拿到审批人的同意。
- 不要产出无界输出；每个工具结果都要经过 `truncate`。
- 不要在没有对应能力时注册平台工具。一个总是失败的工具比一个不存在的工具更糟，因为模型会一直去试它。