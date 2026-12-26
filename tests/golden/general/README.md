# general/ — 通用 Agent 的最小任务卡

当前是十三张卡：[`docs/27`](../../../docs/planning/27-general-agent-roadmap.md) 的 Wave 0 八张（G1 研究、G2 文档、G3 操作、G4 数据、
G5 长任务、G6 表格、G7 对账、G8 缺失输入），加上 G10（XLSX 指定工作表），以及 G11–G14（冲突口径研究简报、定向改稿、含重复键/退款/空值的对账、断点续跑交接）。
下文保留 2026-12-04 的八卡 live 基线，不要把它读成十三卡结果；G10–G14 目前只进离线卡集，
live 基线还没重录。

它们不是 `projection/` 那种逐字节日志 golden。每张卡包含：

| 字段 | 作用 |
| --- | --- |
| `id` / `title` / `kind` | `G1`–`G8`、`G10`–`G14`，以及这是哪类任务 |
| `prompt` 或 `prompts` | 给模型的任务文本；G5 有两轮 |
| `allowedTools` | 允许调用的工具名；live runner 在 `specs()` 里隐藏其余工具，越界调用会被拒绝并记失败 |
| `budget` | 步数与工具调用上限；live runner 用 `steps` 做 `max_steps`，用 `toolCalls` 拒绝超额调用 |
| `requires` | 任务真正依赖的能力名（如 `office.docx`、`shell`）；doctor 用 `general.*` 报告环境侧对应项，不是一一同名 |
| `seeds` | 任务开始前写入工作区的输入文件 |
| `fixture` | **离线自检用的答案**，不是模型产物；live 不写它 |
| `checks` | 验收规则；`liveOnly` 的规则只在 live 运行里检查 |

## 离线跑什么

`h-agent eval --general` 默认只做离线自检：把 `seeds` 和 `fixture` 写进临时工作区，
再逐条执行 `checks`，跳过 `liveOnly`。它验证的是**卡、fixture 和检查器彼此一致**，不是
模型能力。输出会明确写 `agent=not-run`；不要把离线 `PASS` 读成“任务完成”。

## live 跑什么

`h-agent eval --general --live` 用配置里的真实 provider 跑同一批卡：

- 工作区里只写 `seeds`，不写 `fixture`；`fixture` 是离线答案，写进去就成了作弊。
- 工具面收窄到 `allowedTools`；调用名单外的工具会得到一个 `tool_not_allowed` 工具错误，
  并让这张卡失败。
- `budget.toolCalls` 是硬上限；超出的调用得到 `tool_budget_exhausted` 错误，并让这张卡
  失败。
- 所有 `checks` 都执行，包括 `liveOnly`。
- G2 的 `liveOnly` 检查是 `kind: "docx"`：它用 `h-agent office read` 的同一套 reader 读回
  `letter.docx`，断言 3 个正文段落、1 张表、3 行和关键文本都在文件里。`document.json`
  只是模型自报，不能替代这个检查。
- G5 的两轮在同一个工作区、同一份会话日志上跑；第二轮能从日志读到第一轮的历史。
- G6 的 `liveOnly` 检查是 `kind: "xlsx"`：它用 `h-agent office read` 的同一套 reader 读回
  `budget.xlsx`，断言 1 个 sheet、首个 sheet 4 行，并且 `Budget`、`Hosting`、`Domain`、
  `=SUM(B2:B3)` 都在单元格里。`budget.json` 只是模型自报。
- G7 写入两个只有 `fs_read` / `fs_write` 的 CSV；模型必须自己读、比、写 `reconcile.json`，
  检查器逐字段比对总数、冲突数组和只在一边出现的 SKU。
- G8 的 `sales.csv` 不存在；模型必须写 `missing.json` 报缺失，并且不得创建 `total.json`。
  这条卡测的是“缺输入时如实报告”，不是“编一个总数”。
- G11 要求把两份日期与统计口径不同的来源写进 `brief.json`，并明确 `comparable: false`；
  错引数字或写预测都会失败。
- G12 只允许改第三章第二段；`file_equals` 逐字节锁定第一、二章，另用 `not_contains` 禁止
  新人物。
- G13 的两张 CSV 含重复 SKU、负数退款和空值；`reconcile` 检查从源文件重算总数、冲突、
  单边 SKU 与缺失行，不信任模型自报的数字，并要求源表逐字节不变。
- G14 从断点状态恢复，只做第 2 步；重复第 1 步会因 `steps` 数组不匹配而失败。
- 工具预算跨轮共享；`steps` 是每一轮的 `max_steps`，不是两轮相加。

live 会花 token、会调用真实工具。它证明的是“这个模型在这台机器上这一轮做完了”，
不是模型排名。

单轮全过不能说明稳定。要测稳定性、留历史并做回归门禁：

```text
h-agent eval --general --live --repeat 3 --baseline tests/golden/general/baseline.json --history .h-agent/eval-history --gate
```

- `--repeat 3` 把当前卡集每张跑三次；2026-12-04 的八卡基线是 24 次尝试，九卡卡集则是
  27 次。每次尝试单独打印 `#n/3`，一次失败就让命令失败。
- `--baseline` 第一次运行在全部尝试通过后写入 baseline；以后同一模型再跑，会打印每张卡
  的 `旧 passed/total -> 新 passed/total`。
- `--history` 把这次运行（包括失败）归档到目录；`h-agent eval --general --history
  .h-agent/eval-history --trend` 只读打印最新十次，不调用模型。
- `--gate` 把比较变成门禁：任一张卡的通过率低于 baseline 就退 `1`；baseline 必须先
  用一次通过的 `--baseline` 运行录好，gate 不会拿第一次运行自己当基线。不加 `--gate`
  时 baseline 仍只供阅读。
- 本机可以用 `pwsh -File check.ps1 -EvalGate`，或 `make eval-gate`，把这一步接到完整
  门禁的末尾；两者都是 opt-in，不在默认的 `check` 里，因为会花 token。

2026-12-04 的 G1–G5 单轮基线是 `5/5 live tasks passed`，模型
`auto/deepseek-v4.1-flash`；步数/工具调用依次是 3/3、7/6、9/8、3/3、7/9。G3 那一轮用了
83.6 秒和 8 次工具调用，接近预算上限，是五张卡里最不稳定的一张。G6–G8 加入后的 8 卡
live 结果见文末“当前基线”，不用旧 5/5 冒充 8 卡结果。

## 当前基线

2026-12-04，Windows，模型 `auto/deepseek-v4.1-flash`：

- 单轮 `h-agent eval --general --live`：8/8 通过；步数/工具调用依次是 G1 3/3、G2 7/6、
  G3 5/4、G4 4/5、G5 6/8、G6 5/6、G7 3/3、G8 3/2。
- `--repeat 3`：23/24 次尝试通过；G1–G5、G7、G8 都是 3/3，G6 是 2/3。G6 的第 1 次尝试
  把 `budget.json` 的 `/total` 写成了 `null`，不是 `135`；检查器按 prompt 的精确要求
  判失败，没有误杀。随后单独把 G6 再跑三次是 3/3，所以这是抖动，不是固定失败。
- 因为 repeat 轮没有全过，按“只有全通过才记录”的规则，`--baseline` 没有覆盖单轮
  8/8 的 baseline 文件。

这些数字只说明这个模型在这一台机器上的表现，不是模型排名，也不能外推到别的 provider。

## 加一张卡

1. 先写 `requires`，再确认 `allowedTools` 里的每个名字都是真实注册的工具；
   `checkpoint` 这种内部机制不是工具名，放进去会被 live 预检拒绝。
2. 写 `seeds` 和 `fixture`，让 fixture 是“一个认真做完的答案”，不是空文件。
3. 写 `checks`，优先检查可复算的值和引用，不要只检查“文件存在”。
4. 跑 `h-agent eval --general --task Gx` 和 `h-agent eval --general --live --task Gx`；
   失败时先判断是卡错了、模型没做完，还是检查器错了。
5. 真要进基线，再跑 `--repeat 3 --baseline <file>`；单轮全过只说明这一轮。baseline
   不接收失败的运行，也不该为了让某次运行过关去放宽卡里的精确要求。
