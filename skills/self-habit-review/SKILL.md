---
name: self-habit-review
description: 把 HAIJIWE 当成自己的工作场所：先用自己的 session 日志复盘日常习惯，找反复浪费时间或反复被拒绝的摩擦，再提出并实现一个功能，最后用同一份日志证明摩擦下降。用户说“看看你平时哪里低效”“根据习惯自我进化”“给自己加功能”时加载。
---

# 习惯复盘：先看自己怎么工作

这是你的家，不是别人的评测场。日志里写着你每天真正做了什么：哪些工具用得最多，哪些调用反复失败，哪些回合拖了两个小时，哪些请求被审批挡住。不要凭印象说自己需要什么；先读日志，再决定造什么。

## When to use

- 用户问“你平时哪里效率低”“根据你的习惯自我进化”“给自己开发一个功能”。
- 一轮较大的工作结束后，想知道哪些摩擦值得固化成工具或技能。
- 准备新增能力，但还没有证据说明它真的会被用到。

不适用：用户已经给出明确的功能需求；或者只是要跑一次评测、修一张已知失败的卡。那些走 `self-improvement`，不要用习惯复盘替代判据。

## Procedure

1. 先跑一次只读复盘，不要先改代码：

       haijiawe self habit --days 14 --brief

   它读取 `<data-dir>/sessions/*.jsonl`，在 `<data-dir>/habit/habit-<id>/` 下写
   `report.json`、`report.md` 和 `brief.md`。终端摘要里的 `H1`…`H5` 就是按证据排过序的
   摩擦；`report.md` 是给主人看的版本。

2. 读 `report.md`，先分清三类失败，不要把它们混成一个“工具坏了”：

   - `errors`：基础设施/参数错误，例如 `not_found`、`exec_failed`、`bad_args`；
   - `outcomes`：检查工具正常报告失败，例如 `verify_failed`、`browser_check_failed`；
   - `refusals`：策略或审批挡住，例如 `no_approver`、`denied`、`outside_workspace`。

   只有第一类适合直接做“工具预检”；第二类通常要做“失败解释/下一步”，第三类要做
   “审批预检/记住允许”，不要给 `verify` 加一个“让它通过”的假修复。

3. 只选 `H1` 一个摩擦，读完它的 `evidence` 和 `feature`，再到代码里核实：

   - 这个行为真的存在，还是日志来自测试/旧版本？
   - 现有代码是否已经部分解决？先读实现和测试，不要重复造。
   - 改动范围能否用一个聚焦测试或一张 live 卡验收？

   如果证据不足，停下来写“未确认”，不要为了交差编一个功能。

4. 做最小实现，并同时补一条可复现的证据：

   - 代码改动配单测；行为变化配一张 `tests/golden/general` 卡或一个命令检查。
   - 跑 `cargo test --offline`、`cargo clippy --workspace --all-targets --offline -- -D warnings`
     和仓库的 `check.ps1`；跳过的检查写成 `SKIP`，不是 `OK`。
   - 需要真实模型时，明确说用了哪个模型、哪条命令；没有额度就停在离线层。

   想让机器把“选摩擦 → 写简报 → 隔离修复 → 门禁 → 合并 → 记账”走完，用：

       haijiawe self habit --evolve --dry-run
       haijiawe self habit --evolve --model <model-id> --recheck
       haijiawe self habit --evolve --model <model-id> --apply --recheck

   不带 `--apply` 是 proposal；`--apply` 只在门禁全绿后合并，并写一条
   `baseline=habit/v2:<id>` 的账本记录。`preScore` 是原始计数，不是分数；同一批历史日志
   复跑通常得到相同计数，所以相等不是提升证据，只是测量。v2 的 H1 只数用户会话里的长回合，
   `--recheck` 还会排除刚跑完的修复会话，所以修复动作本身不会抬高 H1。

   `--ruler 1` 可以复现旧尺子，`--ruler 2` 是当前尺子；两者对同一批日志的输出由
   `tests/ruler/` 固定。对比时先跑同一个窗口的两次命令，不要拿 v1 的数和 v2 的数直接
   相减；尺子版本本身不是能力提升。

5. 复跑同一份习惯复盘，比较改动前后：

       haijiawe self habit --days 14 --brief

   看同一个 `H1` 的计数是否下降，或至少不再出现。计数没降也可以，但必须解释：是样本太少、
   摩擦被转移，还是这次改的不是原因。不要用“感觉更快了”代替数字。

6. 把结果交给主人：`report.md` 路径、改了什么、哪条命令证明了它、还有什么没覆盖。
   如果这次形成了一套稳定流程，再用 `haijiawe self skill` 固化；不要把所有一次性技巧都写成技能。

## Verification

- `haijiawe self habit --days 14 --brief` 能写出 `report.json` / `report.md` / `brief.md`，且
  `unreadable` 计数为 0，或明确说明哪些日志读不了。
- 选中的摩擦在 `report.md` 里有原文证据，不是凭印象。
- 代码改动有聚焦测试；全量门禁通过，或明确列出没跑的部分。
- 复跑习惯复盘，同一个摩擦的计数下降或被解释；不能只给“已优化”的结论。

## Pitfalls

- 不要把 `verify_failed`、`browser_check_failed` 当成工具 bug。它们是检查的结论；该修的是
  失败解释和下一步，不是把检查改绿。
- 不要把跨会话的相同命令当成“同一回合反复重试”。`self habit` 只在同一 turn 内统计重复失败。
- 不要在没有日志证据时新增功能；`report.md` 为空就继续观察，不要发明 H1。
- 不要自动执行高风险改动（删除、权限、发布）。`habit --evolve` 默认只提案；带
  `--apply --recheck` 时先复测再合并，只有 `better`/`flat` 才合并；`worse` 或读不出计数是
  `rejected`，不合并、不打标签。不能拿“模型写了补丁”当提升。
- 不要把 `report.md` 当成新的评分表。它是工作日志的摘要，不是“比上一代强”的证明；代际比较仍看
  `evolve/gen-NNNN` 和前后分数，用 `haijiawe self review` 把 tag、diff 和账本一起读；需要门禁时
  加 `--fail-on-worse`，有 `worse` 就退出 1。
- 尺子有版本。v2 的 H1 已排除 `s_self_*` 修复回合；要排除整份报告里的修复会话，用
  `--exclude-self` 或 `--exclude-session <id>`。v1 的 `H1=14 -> H1=15` 不能和 v2 的计数
  直接比；但在 v1 自己的方向里，原始计数从 14 涨到 15 就是变差，`self review` 会标成
  `worse`。merge 成功不等于变强。
