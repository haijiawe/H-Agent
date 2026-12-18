---
name: office
description: 用内置的 `h-agent office` 原生读写 DOCX/XLSX，读写 PPTX 的标题与要点；原生格式读写不依赖 python-docx、openpyxl、python-pptx 或 LibreOffice，只有格式转换探测 LibreOffice。任何文档任务开始前先加载。
---

# Office 文档（原生）

H-Agent 内置 `h-agent office`，直接生成和解析 OOXML 包。创建和读取 DOCX/XLSX，
以及写 PPTX 的标题与要点，不需要 Python，不需要 Office 安装，也不需要联网。

在 `h-agent chat` / `h-agent web` 里优先用模型工具 `office_read({path, sheet?})` 与
`office_write({path, spec, overwrite?})`：参数和结果与下面的 CLI 同构，`spec` 直接传 JSON 对象，
`office_write` 默认拒绝覆盖已有文件（确认要覆盖时传 `overwrite: true`）。工具不可用（例如只启用了
shell 的宿主或独立脚本）时，再用下面的 `h-agent office` 命令。

先记住能力边界：

- **DOCX**：写段落、标题、表格；读段落、表格。
- **XLSX**：写多工作表，值可以是字符串、数字、布尔、null、公式；读回这些值。
- **PPTX**：读每页文本；写每页的标题与要点（`slides` spec），固定为 16:9、
  空白版式、纯文本，不写图片、表格、备注或主题字体。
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

`--json` 输出一个对象。`path`、`format`、`bytes` 始终存在；其余字段只在非空时出现：

- `paragraphs`：段落文本数组（DOCX）。
- `tables`：表格数组；每个表格是行数组，每行是单元格字符串数组（DOCX）。
- `sheets`：`[{"name":"Summary","rows":[["region","total"]]}]`（XLSX）。公式读回为
  以 `=` 开头的字符串，不重算。加 `--sheet <name>` 只返回这个工作表；名字不存在退出
  `2`，对非 XLSX 文件使用会被拒绝。它只筛选工作表，不做公式求值。
- `slides`：`[{"index":1,"text":["标题","要点"]}]`（PPTX，按 `p:sldIdLst` 的演示
  顺序；包内没有 presentation 关系时退回按 `slideN.xml` 编号）。

`paragraphs` 与 `tables` 是 `read --json` 的输出，不是 `write` 的 spec 输入。写 DOCX 的
spec 顶层是 `format` 与 `blocks`（见下一节）；把 `paragraphs`/`tables` 当写 spec 会被
拒绝，不会写出空文件。

读取是只读的，不会改文件。需要摘要给人看时，可以不加 `--json`，拿人类可读输出。

## 3. 写 DOCX

先写一个 JSON spec 文件，再让 CLI 写。不要把多行 JSON 粘进 shell 字符串：
`pwsh` 与 POSIX shell 的引号规则不一样。

```json
{"format":"docx","blocks":[
  {"type":"heading","text":"Quarterly report","level":1},
  {"type":"paragraph","text":"First line."},
  {"type":"table","rows":[["region","total"],["north","1250"]]}
]}
```

    h-agent office write out.docx --spec spec.json --json

`blocks` 支持三种：

- `{"type":"heading","text":"...","level":1}`：`level` 被夹到 1–6。
- `{"type":"paragraph","text":"...","style":"Normal"}`：`style` 可省略，默认
  `Normal`。
- `{"type":"table","rows":[["a","b"],["c","d"]]}`：列数取最长一行，短行补空单元格。

写出的表格使用内置 `Table Grid` 样式，标题使用内置 `Heading1`–`Heading6` 样式。
不支持的字体、颜色、页眉页脚、图片、批注不会出现在 spec 里；不要声称它们被写入了。

## 4. 写 XLSX

```json
{"format":"xlsx","sheets":[
  {"name":"Summary","rows":[["region","total"],["north",1250],
                            ["formula","=SUM(B2:B2)"]]}
]}
```

    h-agent office write out.xlsx --spec spec.json --json

规则：

- 字符串以 `=` 开头时写成公式，例如 `"=SUM(B2:B2)"`；不要预先算好再写死。
- 数字写 JSON number；布尔写 `true`/`false`；`null` 留空单元格。
- `name` 省略时用 `Sheet1`；多工作表按数组顺序写。
- 写入器不设置数字格式。`1250` 读回来是数字，不会自动变成 `#,##0`、日期或货币。
  需要格式时，明确告诉用户这一片还不支持，不要把 `1250` 说成“已格式化为 1,250”。

## 5. 写和读 PPTX

```json
{"format":"pptx","slides":[
  {"title":"Quarterly report","bullets":["Revenue up 12%","Costs flat"]},
  {"title":"Next step","bullets":["Hire two engineers"]}
]}
```

    h-agent office write out.pptx --spec spec.json --json

规则：

- `slides` 至少一页；空数组返回 `office_format`，不创建文件。
- 每个元素只认 `title`（可省略）和 `bullets`（字符串数组，可为空）。
- 输出固定为 16:9、空白版式、纯文本框；标题字号 32，要点字号 20。
- 不支持的图片、表格、备注、超链接、主题字体、动画、母版定制不会被写入，也不要
  在报告里声称它们存在。
- 写完读回：

      h-agent office read out.pptx --json

  检查 `slides[].text`：第一项应是标题，后面依次是要点；数量不对就说明没写全。

## 6. 转换（PDF、ODT、旧格式）

先跑：

    h-agent doctor

只有报告 `convert` 可用时，才用：

    soffice --headless --convert-to pdf --outdir . in.docx

`convert=missing` 时是一次明确拒绝：这台机器没装 LibreOffice，它是独立应用，
不是 `pip install` 能补的，转换文件没有生成。绝不写 0 字节的 `.pdf`。

LibreOffice 是转换器，不是生成器：用它改格式，不要用它造内容。

## 7. 报告成功之前先验证

写完必须用同一个 CLI 读回：

    h-agent office read out.docx --json
    h-agent office read out.xlsx --json
    h-agent office read out.pptx --json

检查你被要求的东西真的在：DOCX 的 `paragraphs`/`tables` 计数与关键单元格；XLSX 的
`sheets[].name`、行数和公式字符串；PPTX 的 `slides` 数与标题文本。

- 计数为零：这个文件不是交付物，要说出来，而不是报成已完成。
- 只报告你实际打印/读到的字段。不要补一个没量过的“格式正确”“版式完美”。
- 命令失败时，stderr 的错误码是 `office_format`、`office_malformed` 或
  `office_io`；原样报告，不要改写成“文件已生成”。

## 规矩

- 一个文档一个 spec，写进工作区，跑一次；不要做 GUI 自动化。
- 除非命令真的跑过，否则绝不说某份文档被创建、被转换或被验证过。
- 写入会覆盖同路径文件；不要覆盖用户没同意覆盖的既有文档。需要保留时先换输出名。
- 这一片不支持原地编辑、图片、页眉页脚、批注、数字格式、合并/拆分；PPTX 只写
  标题和要点。遇到这些需求，先说明不支持，再给可验收的替代方案（例如只写文本与表格）。
