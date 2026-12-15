---
name: self-improvement
description: 用 HAIJIWE 自己的评测失败驱动下一轮改进：读 `haijiawe eval --brief` 的简报，复现、改原因（必要时重构）、补检查、再用同一张卡和 gate 复测；把重复两次的流程固化成新技能。任何“我变强了”的结论必须有前后证据，不能只凭一次跑通或口头声称。
---

# 自我改进循环

自我改进不是“再跑一次评测”，也不是“改个按钮”。一次可验收的改进至少有四段：

1. 一次失败留下了证据；
2. 有人（或 Agent）按证据复现了它；
3. 改的是原因，不是期望值；
4. 同一张卡和全量门禁都给出了前后对比。

任何一段缺失，就只能叫“尝试”，不能叫“提升”。

## 0. 先确认底座在

在改动任何东西之前，先跑只读探测，确认自己不是在猜：

    haijiawe eval --general
    haijiawe eval --general --live --list
    haijiawe skill list
    haijiawe doctor

- 离线 `haijiawe eval --general` 只证明卡、fixture 和检查器一致，不证明模型会做。
- `--live` 需要真实 provider；没有模型或额度时，停在离线层，明确说“没跑真实模型”，不要伪造通过。
- `haijiawe skill list` 显示模型实际被提供的技能；`haijiawe doctor` 显示环境能力。两者都可能为空，为空就说为空。

## 0.5 先读自己的日常，再决定改什么

评测卡回答“这组任务过不过”，不回答“我平时把时间花在哪”。在给自己加功能之前，先让
`haijiawe self habit` 读一遍自己的 session 日志：

    haijiawe self habit --days 14 --brief

它把 `<data-dir>/sessions` 里真实发生的工具调用、失败、长回合、压缩和审批拒绝聚合成
`report.md` / `report.json` / `brief.md`，按证据给出 `H1`…`H5` 的摩擦提案。`errors` 是
基础设施错误，`outcomes` 是 `verify`/`browser_check` 正常报告的失败，`refusals` 是策略
拒绝；三者不要混成一个“工具坏了”。只选一个摩擦，核实后做真正消除原因的实现：如果现有
结构承载不了，就改结构，不要加一层遮住症状的补丁；再跑同一份复盘看计数是否下降。没有日志
证据就不要新增功能。

要把“选摩擦 → 写简报 → 隔离修复 → 门禁 → 合并 → 记账”也交给机器，用：

    haijiawe self habit --evolve --dry-run
    haijiawe self habit --evolve --model <model-id> --recheck
    haijiawe self habit --evolve --model <model-id> --apply --recheck

不带 `--apply` 是 proposal，补丁留在工作树；带 `--apply --recheck` 时，复测发生在
合并之前：只有 `better` 或 `flat` 才合并并创建 `evolve/gen-NNNN`、追加一条 `baseline`
为 `habit/v2:<id>` 的账本记录。`worse` 或读不出计数是 `rejected`，不合并、不打标签、
保留工作树，账本写 `applied: false`。`preScore` 是摩擦的原始计数，不是分数；对同一批
历史日志复跑通常得到相同计数，所以相等不是提升的证据，只是测量。`--no-verify` 不能与
`--apply` 同时用。没有 `--recheck` 的已应用代记为 `applied-unverified`，不要把它当成
`evolved`。

尺子有版本（`metricVersion: 2`）。v2 的 H1 只数用户会话里的长回合，`--recheck` 还会
排除刚跑完的修复会话，所以 `--apply` 自己不会抬高 H1。要排除整份报告里的修复会话，用
`--exclude-self` 或 `--exclude-session <id>`；被排除的会话会写进报告。v1 的
`H1=14 -> H1=15` 不能和 v2 的计数直接比；但在 v1 自己的方向里，原始计数从 14 涨到 15
就是变差，`self review` 会这样标。`--ruler 1` 可以复现旧尺子用于对照；`tests/ruler/`
固定了 v1/v2 的冻结输出，改规则必须加版本，不能只改旧 golden。

具体流程见 `self-habit-review` 技能。

## 1. 让失败留下简报

用 `--brief` 把失败变成可带走的证据，而不是终端里滚掉的一行：

    haijiawe eval --general --live --repeat 3 \
      --model <model-id> \
      --history .haijiawe/eval-history \
      --brief .haijiawe/improvements \
      --keep

每次命令会在 `--brief` 下建一个独立运行目录，里面有 `index.md` 和每张失败卡一份 Markdown。卡简报含：失败检查、最终答复、token/工具计数、保留的工作区（带 `--keep` 时）、复现命令，以及“不要改期望值”的约束。没有失败也会写索引，空结果同样留痕。

先读 `index.md`。只选一个失败进入下一轮；不要同时改三张卡，否则无法归因。

## 2. 先分清“真失败”和“抖动”

同一张卡、同一个模型，按简报里的命令原样复现：

    haijiawe eval --general --live --task <id> --model <model-id> --keep

- 如果稳定失败：这是产品/卡的问题，继续第 3 步。
- 如果时好时坏：先按抖动处理。用 `--repeat 3` 再跑，找超时、临时目录、进程回收、网络重试一类原因；不要把检查改严来“消灭”抖动。
- 如果一次就过：不要立刻宣布修好了。至少再跑两次，并保留两次的 `--history` 记录。

## 3. 读证据，不读猜测

按这个顺序看：

1. 简报里的 `## What failed`：具体哪条检查、期望什么、实际什么。
2. 保留工作区里的真实文件：模型到底写了什么，缺了什么。
3. 任务卡 `tests/golden/general/<id>-*.json`：允许的工具、预算、检查规则。
4. 对应 runner/checker 代码：检查是否真的读文件，而不是读模型自述。

只改能解释失败的原因。如果结构本身就是原因，允许拆模块、移边界、改数据流，不做只掩盖
症状的局部补丁。不要为了让红变绿去改 `expected`、放宽检查、增加预算或删掉失败分支；如果
期望本身错了，要单独说明理由，并把它当成一次契约变更，而不是一次修复。

## 4. 修完必须复测

如果想让机器把“读简报 → 在工作树里改 → 跑门禁 → 复测同一张卡”走完，先用
`haijiawe self repair`：

    haijiawe self repair <brief-dir> --dry-run
    haijiawe self repair <brief-dir> --model <model-id> --task <id>

它从当前 `HEAD` 开一个临时工作树，模型只改工作树；`repair.patch`、`verify.log` 和
`eval.log` 都留在运行目录。默认不合并，先人工读 patch 和日志；确认后才加 `--apply`。
没有检查真正跑过的修复不能被 `--apply`，所以不要用 `--no-verify` 绕过复测。

自动修复不替代判据：`eval: PASS` 才是同一张卡复测通过，`verify: PASS` 才是仓库门禁通过。
两者都绿之前，仍然只能叫“尝试”。

如果连“跑评测 → 生成失败简报 → 修复”的编排也要机器走，用 `haijiawe self cycle`：

    haijiawe self cycle --task <id> --model <model-id> --dry-run
    haijiawe self cycle --task <id> --model <model-id> --rounds 1
    haijiawe self cycle --task <id> --model <model-id> --rounds 2 --apply

它先跑一张 live 卡；通过就结束，不调用修复。失败时读取该轮最新的 `index.md`，交给
`self repair --task <id>`。默认不合并，结果是 `proposal`：补丁和验证日志留在工作树里。
只有显式 `--apply` 才会合并，然后下一轮从合并后的 checkout 复测。没有简报的评测失败
直接退出 1，不会凭猜测改代码。

如果要求“别的卡也不能退步”，用全量版 `haijiawe self evolve`：

    haijiawe self evolve --baseline <baseline.json> --model <model-id> --dry-run
    haijiawe self evolve --baseline <baseline.json> --model <model-id> --rounds 1
    haijiawe self evolve --baseline <baseline.json> --model <model-id> --rounds 1 --apply

它先跑完整 general-live 卡集并过 baseline gate，取第一张失败卡交给 repair，然后在修复
工作树里重跑全部卡。只有卡总数不变、通过数严格增加、且 gate 通过才允许 `--apply`；
默认仍是 `proposal`。`regressed` 或 `not-stronger` 都会保留工作树但不合并，所以不能拿
“单卡过了”替代全量证据。

`--baseline` 可以省略：默认用 `<data-dir>/evolve/baselines/<repo>-<hash8>.json`，文件
不存在就先跑一次全量记录。失败的全量运行不会被接受为 baseline，结果是
`baseline-failed`，此时仍要显式提供一份健康的 baseline。

每次运行还会写 `<data-dir>/evolve/ledger.jsonl`，同一仓库上一次已合并的最高分是下一次
的下限。当前 checkout 低于它时是 `ledger-regressed`；确实要从低谷爬回来时加 `--restore`，
它允许 repair，但修复后必须回到最佳分且严格高于修复前，刚好回到最佳分是 `restored`。
`--no-ledger` 只用于一次性试验，不要用它绕过已经记录的下限。

成功 `--apply` 会打本地 lightweight 标签 `evolve/gen-NNNN`（`--no-tag` 关闭）。用

    haijiawe self history
    haijiawe self history --json
    haijiawe self review
    haijiawe self review --from evolve/gen-0001 --to evolve/gen-0002
    haijiawe self review --json
    git diff evolve/gen-0001..evolve/gen-0002

对照每一代的分数与代码差异。`self history` 只列账本；`self review` 才把两个 tag 的
提交、文件、行数、分类和账本条目并在一起，并按指标的真实方向判断 `better` / `worse` /
`flat`：习惯摩擦计数是越低越好，评测通过数是越高越好。它不会把 `H1=14 -> H1=15` 说成
提升。标签创建失败是 `tag-failed` 并退出 1，不要把它当成一次干净提升。

要从零造一张更难的卡，用 `haijiawe self grow`：

    haijiawe self grow --from G6 --model <model-id> --dry-run
    haijiawe self grow --from G6 --model <model-id>
    haijiawe self grow --from G6 --model <model-id> --apply

它让模型在隔离工作树里只新增一张卡，先要求新卡在当前 checkout 上真实失败，再交给
`self repair`；修复前后都要求旧卡集完整通过，最终 `旧卡 + 新卡` 全绿才合并。新卡直接
通过会报 `already-capable` 且不合并。`grown` 才是一条可验收的新代际；`pre-regressed`、
`repair-failed`、`regressed` 都只算失败证据。

要回放一张自己写的卡，而不是让模型出卡，加 `--card <file>`：

    haijiawe self grow --from G6 --card .\g10.json --model <model-id> --dry-run
    haijiawe self grow --from G6 --card .\g10.json --model <model-id> --apply

`--card` 仍然要求 `--from` 作为名义来源；卡会被复制成
`tests/golden/general/<id 小写>-harder.json`，之后走同一套“先失败、再修复、旧卡不退步、
全量通过”的门禁。它不是跳过门禁的捷径。

卡里的检查可以写 `{"kind":"command","argv":[...],"stdoutContains":[...],"liveOnly":true}`。
命令检查会用当前 HAIJIWE 二进制在卡工作区里真的执行，能挡住“模型提前拼好产物文件”这种
绕过；`path` 只是报告标签，不是文件路径。它没有超时，命令挂起会拖住评测。

要把已验证的流程固化成技能，用 `haijiawe self skill`：

    haijiawe self skill --from G9 --name <slug> --smoke-card G9 --dry-run
    haijiawe self skill --from G9 --name <slug> --smoke-card G9
    haijiawe self skill --from G9 --name <slug> --smoke-card G9 --apply

它只允许写 `skills/<name>/SKILL.md`，检查 frontmatter 和四段正文，先装到临时 root，
再跑仓库门禁；`--smoke-card` 用临时 `HAIJIWE_HOME` 复测该卡。`codified` 才表示安装、
门禁和 smoke 都过了；任何一步失败都不合并。

手工路径仍然是：

先单卡：

    haijiawe eval --general --live --task <id> --model <model-id> --keep

再全量：

    haijiawe eval --general
    haijiawe eval --general --live --gate --baseline <baseline.json>

再代码门禁（在 HAIJIWE 仓库里）：

    powershell -File check.ps1

报告里要写清：改前是什么、改后是什么、哪条命令证明了它、还有哪些没覆盖。没有前后对比，就不要写“已提升”。

## 5. 把重复流程固化成技能

当同一套步骤连续两次成功，才值得把它变成技能；一次性的技巧留在会话里，事实性偏好写进 memory，不要塞进 SKILL.md。

技能目录至少要有 `SKILL.md`，开头是：

    ---
    name: <短名>
    description: <一句话说明何时加载；写触发场景，不写营销词>
    ---

正文写可执行步骤、命令、边界和失败处理。技能只描述流程，不能凭空授予新工具或新权限；需要新能力时，改代码或装插件，不要只在文档里声称有。

写完先装到临时 root 让同一个 scanner 验一遍：

    haijiawe skill install --from skills/<name> --root <tmp-skill-root>
    haijiawe skill list --root <tmp-skill-root>

扫描器拒绝时，按它给的原话修 frontmatter 或正文，不要绕过。确认可用后，再装到真实 root：

    haijiawe skill install --from skills/<name>

装完用 `haijiawe skill show <name>` 读回正文，确认模型看到的是你写的那份。

## 6. 停止条件

出现以下任一情况就停，不要用更多动作掩盖：

- 没有真实模型或额度，无法产生 live 证据；
- 复现三次仍不能稳定复现，且没有抓到日志/工作区证据；
- 修复需要改契约、权限或数据格式，但用户还没确认；
- 全量门禁有与本次无关的红色，且尚未分清是不是自己引入的。

停下来时，把“已经确认的事实”“还没确认的假设”“下一步需要谁做什么”分开写。诚实的未完成，比虚假的“已完成”有用。
