---
name: office
description: 用内置的 `h-agent office` 原生读写、合并/拆分并原地编辑 DOCX/XLSX/PPTX：DOCX 段落/标题/表格/PNG·JPEG 图片、可选页眉页脚、批注、`{{key}}` 模板填充与 DOCX 合并（重绑图片/外部链接/批注/页眉页脚并合并样式）/按标题或块数拆分（CLI 与 `office_merge`/`office_split` 工具），XLSX 公式/列宽/表头加粗/冻结首行/数字格式、按工作表拆分与工作簿合并（重命名冲突/重映射共享字符串，拒绝带样式或富部件表），PPTX 标题/要点/图片/表格/演讲者备注、按页拆分与演示文稿合并（同名版式复用，缺失版式连同母版/主题导入，复制图片/备注/图表及其嵌入工作簿与图表样式，拒绝 SmartArt/音视频/OLE），以及三个格式的原地文本替换；原生格式不依赖 python-docx、openpyxl、python-pptx 或 LibreOffice，只有格式转换探测 LibreOffice。任何文档任务开始前先加载。
---

# Office 文档（原生）

H-Agent 内置 `h-agent office`，直接生成、解析并原地编辑 OOXML 包。这些操作
不需要 Python，不需要 Office 安装，也不需要联网。

在 `h-agent chat` / `h-agent web` 里优先用模型工具 `office_read({path, sheet?})`、
`office_write({path, spec, overwrite?})`、`office_edit({path, find, replace})`、
`office_merge({output, inputs, overwrite?})` 与
`office_split({path, into, by?, level?, blocks?, overwrite?})`：参数和结果与下面的 CLI 同构，
`spec` 直接传 JSON 对象。`office_write`/`office_merge`/`office_split` 默认拒绝覆盖已有输出（确认要覆盖时
传 `overwrite: true`），`office_write` 里的图片、幻灯片图片与模板路径按工作区解析，工作区外的路径会被拒绝；
`office_edit` 在既有文件上原地替换文本。工具不可用（例如只启用了 shell 的宿主或独立脚本）
时，再用下面的 `h-agent office` 命令。

先记住能力边界：

- **DOCX**：写段落、标题、表格、PNG/JPEG 内嵌图片、可选页眉页脚（`header`/`footer`）
  和批注（`comments`）；或把一个已有 `.docx` 当模板，用 `values` 替换 `{{key}}` 占位符
  （模板只读）；读段落、表格、页眉页脚文本和批注；支持 DOCX 合并（`merge` / `office_merge`）与按标题
  级别或固定块数拆分（`split` / `office_split`）。
- **XLSX**：写多工作表，值可以是字符串、数字、布尔、null、公式，可带列宽 `widths`（字符数）、
  表头首行加粗 `header`、冻结首行 `freezeHeader`、按列数字格式 `numberFormats`；读回这些值；
  支持按工作簿顺序拆分工作表（`split` / `office_split`）与合并工作簿（`merge` / `office_merge`，
  追加工作表重名加后缀并重映射共享字符串，导入单元格/行/列样式与数字格式，复制外部超链接及其工作表关系并保留同表位置链接，导入表格部件（分配新 table id、重名表名加后缀并重绑关系）；图片/批注等富部件或跨表链接的追加表返回 `office_unsupported`）。
- **PPTX**：读每页文本与演讲者备注；写每页的标题、可选的一种正文（要点 `bullets`、一张
  PNG/JPEG `image` 或一张首行加粗的 `table`）和可选的演讲者备注 `notes`，固定为 16:9、
  空白版式，不写主题字体；支持按演示顺序拆分（`split` / `office_split`）与合并（`merge` /
  `office_merge`，追加幻灯片优先复用同名基础版式，缺失版式连同母版/主题导入，复制图片、备注与图表（含嵌入工作簿和图表样式/配色）；SmartArt、
  音视频、OLE 等关系返回 `office_unsupported`）。
- **原地文本编辑**：`edit`（CLI）或 `office_edit`（工具）在现有包里把一段纯文本换成另一段，
  其它部件（样式、图片、主题、无关备注）逐字节保留。
- **PDF/ODT/旧格式转换**：不在 `h-agent office` 里。只有 `h-agent doctor` 报告
  `convert` 可用时，才走 LibreOffice；否则明确拒绝，不写空文件。

## 1. 先确认命令在

    h-agent office --help

`h-agent` 可能不在 `PATH` 上，因为宿主是用绝对路径启动的。如果 shell 回
`h-agent: not recognized`，就用完整路径跑同一个二进制，或者在源码树里跑
`cargo run -q -p h-agent-cli -- office --help`（包名是 `h-agent-cli`，二进制叫
`h-agent`）。不要跳过这次探测，也不要在没跑通时假装命令可用。

## 2. 读文档

    h-agent office read in.docx --json
    h-agent office read in.xlsx --sheet Summary --json
    h-agent office read in.pptx --json

`--json` 输出一个对象。`path`、`format`、`bytes` 始终存在；其余字段只在非空时出现：

- `paragraphs`：段落文本数组（DOCX）。
- `tables`：表格数组；每个表格是行数组，每行是单元格字符串数组（DOCX）。
- `header`/`footer`：页眉/页脚文本（DOCX，只在存在时出现）；多段按换行连接。
- `comments`：DOCX 批注数组（只在存在时出现），按包内顺序给 `{"id":"0","text":"...",
  "author":"...","initials":"..."}`；没有作者或缩写时对应字段省略，多段批注按换行连接。
- `sheets`：`[{"name":"Summary","rows":[["region","total"]]}]`（XLSX）。公式读回为
  以 `=` 开头的字符串，不重算。加 `--sheet <name>` 只返回这个工作表；名字不存在退出
  `2`，对非 XLSX 文件使用会被拒绝。它只筛选工作表，不做公式求值。
- `slides`：PPTX，按 `p:sldIdLst` 的演示顺序（包内没有 presentation 关系时退回按
  `slideN.xml` 编号）；每页 `{"index":1,"text":["标题","要点"],"notes":["备注段"]}`，
  没有演讲者备注时 `notes` 省略。

`replaced` 只在 `write` 的报告中出现（模板填充替换的 `{{key}}` 个数），`read` 不返回它；
读回模板结果时直接看 `paragraphs` 文本。

`paragraphs` 与 `tables` 是 `read --json` 的输出，不是 `write` 的 spec 输入。写 DOCX 的
spec 顶层是 `format` 与 `blocks` 或 `template`+`values`（见下一节）；把 `paragraphs`/`tables`
当写 spec 会被拒绝（`office_spec`），不会写出空文件。

读取是只读的，不会改文件。需要摘要给人看时，可以不加 `--json`，拿人类可读输出。

## 3. 写 DOCX

先写一个 JSON spec 文件，再让 CLI 写。不要把多行 JSON 粘进 shell 字符串：
`pwsh` 与 POSIX shell 的引号规则不一样。

```json
{"format":"docx","blocks":[
  {"type":"heading","text":"Quarterly report","level":1},
  {"type":"paragraph","text":"First line."},
  {"type":"table","rows":[["region","total"],["north","1250"]]},
  {"type":"image","path":"assets/chart.png","widthCm":12,"alt":"Revenue chart"}
]}
```

    h-agent office write out.docx --spec spec.json --json

`blocks` 支持四种：

- `{"type":"heading","text":"...","level":1}`：`level` 被夹到 1–6。
- `{"type":"paragraph","text":"...","style":"Normal"}`：`style` 可省略，默认
  `Normal`。
- `{"type":"table","rows":[["a","b"],["c","d"]]}`：列数取最长一行，短行补空单元格。
- `{"type":"image","path":"assets/chart.png","widthCm":12,"alt":"..."}`：内嵌 PNG 或 JPEG，
  文件不超过 20 MiB。`widthCm` 可省（默认按图片 96 dpi 尺寸，封顶 6.5 in 正文列宽），
  `alt` 可省。CLI 里相对 `path` 相对 `.docx` 所在目录解析，工具里按工作区解析。
  非 PNG/JPEG 返回 `office_unsupported`，超过 20 MiB 返回 `office_spec`。

`header` 与 `footer` 是可选顶层字段（仅 DOCX，字符串）：每一行写成一个页眉/页脚段落，
空行保留为空段落，纯空白忽略；不写 `header1.xml`/`footer1.xml` 以外的多套页眉页脚。
`comments` 是可选顶层数组（仅 DOCX，最多 100 条），元素：
`{"text":"请补充数据来源","paragraph":1,"author":"Ada","initials":"A"}`。`text` 非空白且
不超过 2000 字符；`author` 可省（默认 `h-agent`，最多 80 字符）、`initials` 可省（最多
16 字符）；`paragraph` 是非空段落/标题块的 0 起始下标，顺序与读回的 `paragraphs` 一致，
不能指向表格或图片块。每条批注写成 `word/comments.xml` 并在目标段落两侧加批注锚点。
非 DOCX 格式、`comments` 与 `template` 填充同时使用、下标越界或文本为空都返回
`office_spec`，不创建文件。

### 模板填充（DOCX）

```json
{"format":"docx","template":"templates/report.docx","values":{"customer":"Northwind"}}
```

    h-agent office write out.docx --spec spec.json --json

- 复制 `template` 指向的 `.docx`，把其 XML 部件里的 `{{key}}` 替换成 `values[key]`，模板本身只读。
- 模板填充只认 `values`（至少一个键），不能同时给 `blocks`；`template` 只支持 DOCX，
  `values` 没有 `template` 也是 `office_spec`。
- 写回报告带 `replaced`（替换次数）。零替换说明键名不匹配：读回检查实际文本，别直接报成功。

写出的表格使用内置 `Table Grid` 样式，标题使用内置 `Heading1`–`Heading6` 样式。
不支持的字体、颜色不会出现在 spec 里；不要声称它们被写入了。

## 4. 写 XLSX

```json
{"format":"xlsx","sheets":[
  {"name":"Summary","rows":[["region","total"],["north",1250],
                            ["formula","=SUM(B2:B2)"]],
   "widths":[24,12],"header":true,"freezeHeader":true,
   "numberFormats":["","#,##0.00"]}
]}
```

    h-agent office write out.xlsx --spec spec.json --json

规则：

- 字符串以 `=` 开头时写成公式，例如 `"=SUM(B2:B2)"`；不要预先算好再写死。
- 数字写 JSON number；布尔写 `true`/`false`；`null` 留空单元格。
- `name` 省略时用 `Sheet1`；多工作表按数组顺序写。
- `widths` 可省，是以字符为单位的列宽数组，按从左到右写入 `<cols>`。
- `header: true` 把首行加粗；`freezeHeader: true` 冻结首行。两者可省略，默认不加。
- `numberFormats` 可省，是与列对齐的数字格式代码数组（如 `["","#,##0.00","0.0%"]`）；空字符串
  或空白表示 General。首个非空格式按出现顺序拿到 `numFmtId` 164 起，各自生成一个单元格样式，
  作用于该列**表头以下**的数字与公式单元格；表头保持加粗，文本、布尔与空单元格不加数字格式。
- 格式码去掉首尾空白后必须是 1–64 个可打印 ASCII 字符，一个工作簿最多 200 种不同格式；不合规
  返回 `office_spec`，不创建文件。读回仍是原始数值与公式，格式化只是 Excel 的显示层。
- 不给 `numberFormats` 时不要声称数字已被格式化为 `#,##0`、日期或货币。

## 5. 写和读 PPTX

```json
{"format":"pptx","slides":[
  {"title":"Quarterly report","bullets":["Revenue up 12%","Costs flat"],
   "notes":["Mention the one-off rebate."]},
  {"title":"Regional totals","table":{"rows":[["region","total"],["north","1250"]]}},
  {"title":"Revenue chart","image":{"path":"assets/chart.png","widthCm":10,"alt":"Revenue"}}
]}
```

    h-agent office write out.pptx --spec spec.json --json

规则：

- `slides` 至少一页；空数组返回 `office_format`，不创建文件。
- 每个元素认 `title`（可省略）、`bullets`、`image`（`path` 必填，可带 `widthCm`/`alt`）、
  `table`（`rows`）和 `notes`（演讲者备注段落数组，可省）。正文 `bullets`/`image`/`table`
  最多给一种，同时给多个返回 `office_spec`，不创建文件。
- `image` 支持 PNG/JPEG（≤20 MiB）；不给 `widthCm` 时按 96 dpi 原始尺寸，比正文区大就等比
  缩小并居中。`table` 每行单元格数必须一致且非空，最多 12 行、8 列，首行加粗。
- 输出固定为 16:9、空白版式；标题字号 32，要点字号 20；图片作为 `ppt/media/imageN.*`
  内嵌；`notes` 写进每页自己的备注页。
- 不支持的超链接、主题字体、动画、母版定制不会被写入，也不要在报告里声称它们存在。
- 写完读回：

      h-agent office read out.pptx --json

  检查 `slides[].text`：第一项应是标题，后面依次是要点或表格单元格文本；有备注时
  `slides[].notes` 应按写入顺序读回；数量不对就说明没写全。图片不会出现在 `text` 里，
  需要时说明已按 `image` 写入，不要声称读回了图片。

## 6. 原地编辑文本（DOCX/XLSX/PPTX）

    h-agent office edit report.docx --find "Draft" --replace "Final" --json
    h-agent office edit budget.xlsx --find "Hosting" --replace "Cloud" --json

在模型工具里对应 `office_edit({path, find, replace})`。规则：

- `--find` 不能为空（退出 `2`）；`--replace` 可以为空（删除匹配）。
- 只替换文本元素内部的纯文本：DOCX 正文/页眉/页脚/脚注/尾注/批注里的 `w:t`；XLSX 的
  sharedStrings 与工作表 inlineStr 的 `t`；PPTX 幻灯片和备注页的 `a:t`。其它部件（样式、
  图片、主题、无关备注）逐字节保留。
- 在同一个段落或富文本组（DOCX `w:p`、XLSX `si`/`is`、PPTX `a:p`）内，先把多个 run
  的文本拼起来再匹配，所以被其它编辑器拆到多个 run 的短语仍能命中；替换写入首个被覆盖
  的 run，残余文字与 run 格式保留。
- 只替换已有文字，不新增段落、表格、图片或公式，也不重排版式。
- `--json` 报告有 `path`、`format`、`bytes`、`replacements`、`partsChanged`。没有命中时退出 `0`、
  `replacements: 0`，文件字节不变；读回确认后再决定是否要换写法重试。
- 与所有编辑一样，先确认要改的是既有文件，不要用它去“创造”新文件（用 `office_write`）。

## 7. 合并与拆分（DOCX/PPTX/XLSX，CLI 与模型工具）

    h-agent office merge out.docx base.docx extra.docx [--overwrite] [--json]
    h-agent office merge out.xlsx base.xlsx extra.xlsx [--overwrite] [--json]
    h-agent office merge out.pptx base.pptx extra.pptx [--overwrite] [--json]
    h-agent office split report.docx --into parts/ [--by heading] [--level 1] [--json]
    h-agent office split report.docx --into parts/ --by blocks --blocks 20 [--overwrite] [--json]
    h-agent office split deck.pptx --into parts/ [--json]
    h-agent office split deck.pptx --into parts/ --by blocks --blocks 4 [--overwrite] [--json]
    h-agent office split book.xlsx --into parts/ [--json]
    h-agent office split book.xlsx --into parts/ --by blocks --blocks 2 [--overwrite] [--json]

模型工具：`office_merge({output, inputs:[...], overwrite?})` 与
`office_split({path, into, by?, level?, blocks?, overwrite?})`，返回与 CLI `--json` 同构的摘要。
合并与拆分的规则：

- `merge` 至少需要两个输入，格式与输出扩展名一致。输出 `.xlsx` 时，第一个工作簿是基础包，
  后续工作簿按工作簿顺序追加工作表：重名工作表加 ` (2)` 等后缀，sheetId/关系 id 去重，共享字符串
  追加到基础 `xl/sharedStrings.xml` 并重映射索引（基础没有该部件时补建）；单元格/行/列样式导入基础
  `xl/styles.xml`（追加字体/填充/边框/数字格式/cellStyleXfs/cellXfs 并重映射 s/style/xfId 引用，
  主题或自定义索引色不一致时返回 `office_unsupported`；基础无 `xl/styles.xml` 时补建）；追加表的外部超链接
  （`TargetMode="External"`）随工作表关系部件一起复制为 `xl/worksheets/_rels/sheetN.xml.rels`，同表内
  `location` 链接原样保留，引用其它工作表/工作簿的 `location` 拒绝；追加表的表格（`tableParts` 与
  `.../table` 关系）复制到 `xl/tables/tableN.xml` 并登记 Content Type，`table` 的 `id` 重新分配、
  `name`/`displayName` 重名时加 `_2` 等后缀，工作表关系重绑到新表部件；带查询表/自定义 XML 关系的表格
  拒绝；追加表含图片/批注/数据校验/条件格式/外部链接或跨表公式时返回 `office_unsupported` 且不写输出。
  输出 `.pptx` 时，第一个演示文稿是基础包，后续演示文稿按演示顺序追加幻灯片：版式与基础同名时复用，
  否则复制该版式及其母版/主题并去重母版与版式 id，图片、备注与图表以新部件名复制并重绑关系（基础没有备注母版时从来源复制；图表复制到 `ppt/charts/chartN.xml`，同时复制嵌入工作簿到 `ppt/embeddings/merged-N.<ext>` 与可选图表样式/配色部件）；
  SmartArt、音视频、OLE、自定义 XML 等关系返回 `office_unsupported` 且不写输出，合并上限 512 张、最多导入 64 个外部版式。
  输出 `.docx` 时至少两个 `.docx` 输入，把后续文档的顶层 `w:p`/`w:tbl` 块按顺序追加到第一个
  （基础）文档最终 `<w:sectPr>` 之前；基础文档的完整 OOXML 包（页眉页脚、批注、图片、主题等）
  原样保留。
- 追加文档可以带图片、外部超链接、批注、页眉页脚和不同的 `word/styles.xml`：图片/页眉页脚
  以新部件名复制并重绑关系，外部超链接保留目标，冲突样式 id 导入为 `MergedN_<styleId>`
  （完全一致的样式复用），批注 id 重新编号，每个追加文档保留自己的最终节（最终节与当前节
  不同时插入分节符段落，相同则直接沿用）。追加文档的书签 id 会重新编号、重名书签以 `mN_<原名>` 重命名并同步改写内部超链接 `w:anchor`。追加文档的脚注/尾注会并入 `word/footnotes.xml` / `word/endnotes.xml`：正 id 递增重编号（特殊分隔符 `-1`/`0` 只保留一份），正文 `w:footnoteReference`/`w:endnoteReference` 跟随改写，基础文档没有该部件时补建 Content Type 与关系。域（`w:fldSimple`、`w:fldChar`、`w:instrText`）原样保留，外链关系仍会重绑。追加文档正文里已有的节内分节符（段落 `w:pPr/w:sectPr`）原样保留，其页眉页脚引用继续随关系重绑。修订标记 `w:ins`/`w:del` 原样保留，正文、批注、脚注/尾注与页眉页脚内部的修订 `w:id` 从基础文档最大 id 起递增统一重编号。追加文档的编号（`word/numbering.xml`）会并入基础包：`w:abstractNum` 与 `w:num` 递增重编号，`w:num` 内 `w:abstractNumId` 与正文 `w:numId` 同步改写；基础文档没有该部件时复制 Content Type 并补建关系。图片项目符号（`w:numPicBullet`）会重新编号 `w:numPicBulletId` 并同步 `w:lvlPicBulletId`，其图片经 `word/_rels/numbering.xml.rels` 复制到 `word/media/merged-N.<ext>`、重绑 `r:id` 并复制 Content Type，基础编号根缺失的 `xmlns:*` 声明也会补齐。文本框（`w:txbxContent`）、VML `w:pict` 与 `mc:AlternateContent` 原样保留，基础文档根缺少的 `xmlns:*` 声明会自动补齐（同前缀不同 URI 明确报 `office_unsupported`）。嵌入对象（`w:object`，含 OLE 的 `oleObject`/`package` 关系）会复制 `word/embeddings/*` 部件并重绑 `r:id`，预览图关系同样重绑；不在 `word/embeddings/` 下的 package 目标仍报 `office_unsupported`。未知部件、除 styles/comments/header/footer/footnotes/endnotes/numbering/numbering-rels/image/embeddings/外部 hyperlink
  之外的文档关系仍返回 `office_unsupported` 且不写输出。
- `split` 支持 `.docx`、`.pptx` 与 `.xlsx`；`--into <dir>` 必填。DOCX 默认 `--by heading --level 1`，
  在每个顶层 `HeadingN` 段落前切块；`--by blocks --blocks N` 按顶层块数切块，每个输出复制
  输入完整包部件并只把 `word/document.xml` 改写为对应块加基础文档最终 `<w:sectPr>`。
  PPTX 默认按演示顺序 `p:sldIdLst` 每页一个部分；`--by blocks --blocks N` 每部分 N 页，
  每个输出复制完整包并只重写 `ppt/presentation.xml` 的幻灯片 id 列表与 `docProps/app.xml`
  的 `Slides` 计数。XLSX 默认按工作簿顺序每个工作表一个部分；`--by blocks --blocks N`
  每部分 N 个工作表，每个输出复制完整包并只重写 `xl/workbook.xml` 的 `<sheets>` 列表；
  PPTX/XLSX 不能带 `--level`。至少产生 2 个部分、最多 200 个，否则 `office_spec` 且不写
  文件。输出名为 `{stem}-01.docx`/`{stem}-01.pptx`/`{stem}-01.xlsx`、`{stem}-02…`。
- 输出文件已存在时默认拒绝（`office_exists`）且在写任何文件前失败；`--overwrite` 或工具
  `overwrite: true` 才覆盖。`--by heading` / `by:"heading"` 不能带 `--blocks`/`blocks`，
  `--by blocks` 必须带 `--blocks N` 且不能带 `--level`；CLI 非法组合退出 `2`，工具返回 `bad_args`。
- `--json` 输出：合并为 `path`、`format`、`bytes`、`inputs`、`paragraphs`、`tables`（XLSX 为 `sheets`，PPTX 为 `slides`）；
  拆分为 `path`、`format`、`by`（DOCX 为 `heading`/`blocks`，PPTX 为 `slides`，XLSX 为
  `sheets`）、`parts[]`（每项 `path`、`bytes`、`paragraphs`、`tables`、`slides`、`sheets`）。写入后用 `h-agent office read` 读回核对段落、表格和部件。

## 8. 转换（PDF、ODT、Office 格式与旧格式）

先跑：

    h-agent doctor

只有报告 `convert` 可用（本机装有 LibreOffice）时，才用：

    h-agent office convert report.docx --to pdf --into out/ --json
    h-agent office convert docs/ --to odt --into out/ --json
    h-agent office convert a.docx b.docx --to pdf --into out/ --overwrite --json

- 输入可以是一个或多个文件或目录；目录会递归扫描 Office 文档（`.docx`/`.odt`/`.rtf`/`.doc`、
  `.xlsx`/`.ods`/`.xls`、`.pptx`/`.odp`/`.ppt`），`.txt`/`.csv` 只有显式指定时才转换。
- 目标 `--to` 为 `pdf`、`png`、`docx`、`odt`、`xlsx`、`ods`、`pptx`、`odp`。Writer 目标
  只能转 Writer 文档，Calc/Impress 同理；`pdf`/`png` 接受全部。
- 输出默认按相对目录镜像到 `--into` 下（`docs/sub/a.docx` → `out/docs/sub/a.pdf`）；已有
  输出没有 `--overwrite` 时会在任何转换前以 `office_exists` 拒绝。输入文件不会被修改。
- 单个文件失败不影响其余文件，报告 `failed[]`，有失败时退出 `1`；缺少 LibreOffice 返回
  `office_converter_missing`（退出 `1`）。绝不写 0 字节的 `.pdf`。
- `--json` 报告有 `to`、`into`、`converter`、`total`、`converted[]`、`failed[]`、
  `missingFonts[]`。

`convert=missing` 时是一次明确拒绝：这台机器没装 LibreOffice，它是独立应用，
不是 `pip install` 能补的，转换文件没有生成。

LibreOffice 是转换器，不是生成器：用它改格式，不要用它造内容。原生 `read`/`write`/`edit`/
`merge`/`split` 不依赖 LibreOffice。

## 9. 报告成功之前先验证

写完或改完必须用同一个 CLI 读回：

    h-agent office read out.docx --json
    h-agent office read out.xlsx --json
    h-agent office read out.pptx --json

检查你被要求的东西真的在：DOCX 的 `paragraphs`/`tables` 计数与关键单元格、`header`/`footer`、
`comments`（批注数、正文、作者与 id；模板填充看 `replaced` 及读回文本）；XLSX 的
`sheets[].name`、行数和公式字符串；PPTX 的 `slides` 数、标题文本与 `notes`；原地编辑后看
`replacements` 与读回的文本。

- 计数为零：这个文件不是交付物，要说出来，而不是报成已完成。
- 只报告你实际打印/读到的字段。不要补一个没量过的“格式正确”“版式完美”。
- 命令失败时，stderr 的错误码是 `office_format`、`office_spec`、`office_unsupported`、
  `office_malformed`、`office_exists`、`office_converter_missing` 或 `office_io`；原样报告，
  不要改写成“文件已生成”。

## 规矩

- 一个文档一个 spec，写进工作区，跑一次；不要做 GUI 自动化。
- 除非命令真的跑过，否则绝不说某份文档被创建、被编辑、被转换或被验证过。
- 写入会覆盖同路径文件；不要覆盖用户没同意覆盖的既有文档。需要保留时先换输出名。
- 模板填充只替换 `{{key}}` 占位符；图片只支持 PNG/JPEG；数字格式只认 XLSX 的 `numberFormats`
  （按列、作用于表头以下的数值与公式）；批注只支持 DOCX 段落/标题块级锚点（不能锚定到
  表格单元格或文字范围）。其余不支持的能力——
  未知包部件/关系以及非 DOCX 的合并/拆分——遇到时先说明不支持，再给可验收的
  替代方案（例如先把追加文档整理成纯段落/表格再合并）。
  转换走 `h-agent office convert`，需要本机 LibreOffice。