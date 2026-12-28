# 36 数据查询、纯 Rust 图表、Office 深度与三类 market bundle（ADR）

**状态：已接受（2026-12-20）。**

通用交付能力盘点后剩下四块 P1 缺口：模型能描述表格（`data_inspect`）却不能查询它；
画图要模型自己拼 SVG 或装绘图库；`h-agent office` 只能从零写纯文本包；`h-agent
market` 只认插件，技能与工作台只能手工拷贝。四个决定都坚持零新依赖、纯 Rust、
本地执行，并且不改既有工具的语义。

## 1. 决定

- **`data_query` 复用 `data_inspect` 的解析器。** `crates/tool/src/builtin/data/{mod.rs,query.rs}`
  把加载、32 MiB 上限、UTF-8 守卫与 CSV/TSV/JSON/Markdown 解析抽成 `data::load`，
  两个工具共用，模型 inspect 时看到的列与类型就是 query 读到的。查询引擎整文件在
  内存里跑：`where`（AND，操作符 `= != < <= > >= contains in empty not_empty`）、
  `groupBy` + `aggregates`（`count`/`count_distinct`/`sum`/`avg`/`min`/`max`/`median`，
  聚合时取代 `select`）、`select`、`sort`、`limit`/`offset`；默认输出对齐文本表，
  `format` 可选 `json`/`csv`/`markdown`，单次最多返回 500 行（默认 50），`meta` 带
  `rowsMatched`/`rowsReturned`/`totalRows`/`columns`。不做 join、表达式求值或写回。
  策略 `Read`、三种沙箱都 `allow`，只在本地注册，进子代理只读白名单。
- **`chart` 是纯 Rust 的 SVG 生成器。** `crates/tool/src/builtin/charts/mod.rs` 只做字符串
  拼装：`bar`/`line`/`area`/`pie` 取内联 `labels`+`values`/`series` 或 `file`+`x`/`y`
  （同一套 `data::load`），`flow`/`diagram` 把最多 20 个有序 `steps` 画成带箭头的
  自动换行方框；`nice_ticks`、标签跳过、饼图角度、8 色固定调色板都在工具里算，
  同一组数字在每台机器上产出同一份 SVG。不启动浏览器、不联网、不依赖绘图库。只写
  一个 `.svg`（路径必须以 `.svg` 结尾），已存在且未 `overwrite:true` 返回
  `chart_exists`；路径经 `resolve_path` 受工作区 containment 约束并支持 `escalate`。
  策略 `Write`（`PATH_ANY`），`workspace-write` 限工作区内；只在本地注册，**不进**
  子代理只读白名单。宽高 240–2000，默认 720×420。
- **Office 深度补齐仍然不引第三方引擎。** `crates/tool/src/builtin/office/fmt.rs`（2026-12-22 前位于 `crates/cli/src/office/`）在原有
  DOCX/XLSX/PPTX 读写上新增：
  - DOCX 内嵌 PNG/JPEG（`{"type":"image","path","widthCm","alt"}`，20 MiB 上限，
    写入 `word/media/imageN.*` 与关系与 content type，宽度缺省按 96 dpi 并封顶 6.5 in
    正文列宽）；`template` + `values` 复制已有 `.docx` 并替换 XML 部件里的
    `{{key}}`，模板只读，报告带 `replaced`。
  - XLSX 每个 sheet 可选 `widths`（`<cols>`，字符宽）、`header`（首行加粗，样式表
    两个字体）与 `freezeHeader`（`<pane ySplit="1"/>`）。
  - PPTX 每页可写 `notes`（notesMaster + notesSlide + 关系与 content type），读取时
    `slides[].notes` 非空才出现。
  - 原地文本替换 `edit_replace`：只改现有文本元素（DOCX `w:t` 限正文/页眉/页脚/
    脚注/尾注/批注；XLSX sharedStrings 与 worksheet `t`；PPTX 幻灯片与备注 `a:t`），
    其余 zip 部件逐字节复制；匹配按单个文本元素，不拼接跨 run 短语（2026-12-29 起改为同一段落/
    富文本组内多文本节点拼接匹配，见 [27](../planning/27-general-agent-roadmap.md) Wave 2）；无替换不重写
    文件。CLI 新增 `h-agent office edit <path> --find <text> --replace <text>`；工具面
    新增 `office_edit`（经 `resolve_path` 限制在工作区）。2026-12-22 起三个 Office 工具
    随 `fmt.rs` 一起下沉到 `h-agent-tool` 的 `builtin::office`，由本地无条件工具集统一
    注册（`--ssh-fs` 下不注册），不再由 chat/web 分别接线；退出码 `1` 的错误码集合包含 `office_spec` 与
    `office_unsupported`。
- **market bundle 显式声明 `kind`。** `Bundle.kind: Option<String>`（缺省 `plugin`，
  兼容旧索引），合法集合 `KNOWN_KINDS = ["plugin", "skill", "workbench"]`；索引解析
  与安装都用 `ERR_BUNDLE_KIND` 拒绝未知值，安装时 `skill` 的 tarball 根必须有
  `SKILL.md`、`workbench` 必须有 `WORKBENCH.md`。`h-agent market pack` 按
  `plugin.json` → `SKILL.md` → `WORKBENCH.md` 探测种类（或用 `--kind`，未知值退出 2），
  插件保持 `plugin.json` 元数据与平台参数，技能/工作台用宿主同一个扫描器读 name、
  slug 与 description，版本取 `--version` 或 `0.1.0`，禁止 `--os`/`--arch`；索引条目与
  报告写入 `kind`。消费侧：`Config::skill_roots()` 仅在 `<dataDir>/market/bundles` 存在时
  追加它；技能扫描器对同级携带 `plugin.json`/`WORKBENCH.md` 而无 `SKILL.md` 的目录
  静默跳过；CLI 工作台加载器把该目录叠加到配置根之上。插件宿主规则不变（只认
  `plugin.json`）。
- **不做的事。** 不加 `csv`/`calamine`/`plotters`/`tera` 等依赖；不做 SQL 方言、join、
  聚合外推；不做 PPTX 图片/表格、DOCX 页眉页脚生成、数字格式、跨 run 编辑、PDF/ODT
  转换（其中 PPTX 图片/表格、页眉页脚、数字格式与跨 run 编辑已由后续增补落地）；不把 `chart` 加进子代理只读集；不改远程 `--ssh-fs` 工具集（`data_inspect`/
  `data_query`/`chart` 仍只本地）；不改索引版本号（`kind` 是可选字段）。

## 2. 影响面与兼容性

- 代码：`crates/tool/src/builtin/{data/{mod.rs,query.rs},charts/mod.rs,office/{mod.rs,fmt.rs,tools.rs},mod.rs}`、
  `crates/tool/src/{lib.rs,safety/policy.rs}`、`crates/tool/tests/{policy_decisions,
  declarations,tool_surface_budget}.rs`、`crates/subagent/src/{tools.rs,tool/tool.rs}`、
  `crates/agent/src/loop/search.rs`、`crates/cli/src/{admin/capabilities.rs,office/
  {office_cmd.rs,office_external.rs},eval/generaleval/{fixture.rs,tests.rs},market/market_cmd.rs,workspace/
  workbenches.rs,collaboration/{subagent_cmd.rs,team_cmd.rs},chat/chat/turn.rs,
  web/runner.rs}`、`crates/market/src/{lib.rs,shared/error.rs,install/{index.rs,
  install.rs,download.rs}}`、`crates/config/src/lib.rs`、`crates/skill/src/scanner/mod.rs`、
  `crates/workbench/src/{lib.rs,plugins.rs}`、`workbenches/general/WORKBENCH.md`、
  `skills/office/SKILL.md`。
- 契约与文档：`docs/contracts/cli.md`/`cli.zh.md`（无条件工具 19→21、策略表、
  `office` 2.16 段、`market` 7 段、子代理只读集）、`docs/contracts/api.md`/`api.zh.md`
  （只读预设）、`docs/manual/using.md`、`docs/planning/27-general-agent-roadmap.md`、
  `docs/guides/30-extension-recipes.md`、各 crate `README.md`。
- 工具面：本地无条件工具 19→21（`data_query`、`chart`）；2026-12-22 再 21→24（`office_read`、
  `office_write`、`office_edit`）；远程集合不变。
- 行为变化：索引里 `kind` 未知或技能/工作台 bundle 缺标记文件会在安装前拒绝；
  `pack` 输出多一行 `kind`。回滚点是提交本身；旧的 `plugin` 索引与 bundle 仍原样可读、
  可装。

## 3. 2026-12-28 增补：`chart` 增加 PNG 输出

`chart` 在原有纯 Rust SVG 之外新增 `.png`（`crates/tool/src/builtin/charts/raster.rs`）：
仍不新增依赖、不启动浏览器、不联网，PNG 由自写 RGB 画布与 CRC32/PNG 编码加现有
`flate2` zlib 生成，复用同一套布局与五种 kind，`meta.format` 标 `svg`/`png`。
PNG 文本使用内置 ASCII 5x7 位图字体，非 ASCII 字符画占位框，中文标签仍需 SVG。
路径约束、`chart_exists`/`overwrite`、策略与注册范围均不变。