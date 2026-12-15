# 28 自我进化的代际证据

这篇是记录，不是新的承诺。它回答两个问题：**每一次 `evolve/gen-NNNN` 到底改了什么**，
以及**凭什么说后一代比前一代强**。判断依据只有三样：全量卡分数、本地 git 标签之间的
diff、以及 `haijiawe self history` 读出的账本。没有第四样。

## 先看结论

截至 2026-12-05，评测卡闭环已经在两个故障克隆上跑通两轮；“日常习惯 → 隔离修复 →
全量门禁 → 合并 → 记账”的闭环在主仓库跑通一轮。前者留下两组 `evolve/gen-0001..0002`
标签，后者留下 `evolve/gen-0001`。

| 仓库 | 代 | 标签 | 提交 | 分数 | 这一代新增了什么 |
| --- | --- | --- | --- | --- | --- |
| `E:\haijiawe-target\grow-repair-repo-2` | gen-0001 | `evolve/gen-0001` | `9f27af6` | 8/9 → 9/9 | G9 卡 + 多 sheet XLSX 不再直接拒绝 |
| 同上 | gen-0002 | `evolve/gen-0002` | `e14db60` | — → codified | `xlsx-two-sheets` 的 `SKILL.md`（49 行） |
| `E:\haijiawe-target\grow-command-repo-4` | gen-0001 | `evolve/gen-0001` | `0eeb0a4` | 8/9 → 9/9 | G10 卡 + `office read --sheet`（36 行） |
| 同上 | gen-0002 | `evolve/gen-0002` | `29e1237` | — → codified | `skills/xlsx-sheet-selection/SKILL.md`（50 行） |
| `E:\GitHub\我的项目\haijiawe-master` | habit gen-0001 | `evolve/gen-0001` | `1a91900` | H1 14 → 15（v1；v2 重测 5，不可直接比） | `habit --evolve` 自己选中 H1、隔离修复、门禁、合并、记账 |

两轮 gen-0002 的 `git diff --stat evolve/gen-0001..evolve/gen-0002` 都只有一行：
一个 `SKILL.md`。这就是“技能代”和“代码代”分离的直接证据——固化没有偷偷改代码。

## gen-0001：命令级检查让“手工拼产物”失效

`grow-command-repo-4` 从主仓库 `82af552` 克隆。回放卡 G10 的要求是：

1. 用 `haijiawe office write` 写一个含 `Budget` 和 `Notes` 两张 sheet 的 `budget.xlsx`；
2. 用 `haijiawe office read budget.xlsx --sheet Budget --json` 只读 `Budget`；
3. 写 `selected.json`，内容为 `{"sheet":"Budget","rows":4,"total":135}`。

修复前的真实结果是 `8/9`：旧卡全过，G10 失败，失败原因是
`office read --sheet Budget: command exited 2 ... unknown flag "--sheet"`。这个失败不是
“模型不会写文件”，而是“产品没有这个 CLI 能力”；命令检查把这两件事分开了。

`self repair` 在隔离工作树里只改了 `crates/cli/src/office/officecmd.rs`：解析 `--sheet`，按名字
筛选 `summary.sheets`，未知名字返回退出码 2，并补了两个单测。修复后的全量是 `9/9`，
旧卡没有退步，`--apply` 合并并打了 `evolve/gen-0001`。

关键点：G10 的 `command` 检查要求当前 HAIJIWE 二进制真的执行 `office read ... --sheet`，
并从 stdout 读到 `Budget`、`Hosting`、`Domain`。模型不能靠提前写一个 `selected.json`
绕过它，因为命令本身会以退出码 2 失败。

## gen-0002：把已验证的卡固化成技能

G10 全绿之后，`self skill --from G10 --name xlsx-sheet-selection --smoke-card G10`
让模型只写 `skills/xlsx-sheet-selection/SKILL.md`。命令依次检查：

- `haijiawe skill install --force` 能把技能装进临时 root；
- 正文有 `When to use / Procedure / Verification / Pitfalls` 四段；
- `cargo test --offline -p haijiawe-cli` 通过；
- 在临时 `HAIJIWE_HOME` 下重跑 G10，技能被同一个扫描器加载，卡仍然 `PASS`。

全部通过后才提交、打 `evolve/gen-0002`、写一条 `baseline="skill"` 的账本。技能正文明确
写了“`--sheet` 只筛选 sheet，公式仍是字面字符串，`total` 要自己按引用单元格算”，这把
G10 的隐性知识变成了下一次可复用的程序。

## 主仓库整合：把两代能力收回主线

上面的代际发生在故障克隆里，证明的是闭环能跑。主仓库随后把同一批产物收了回来：

- `04f304e`（标签 `milestone/self-evolve-command-check`）：命令级检查、`grow --card`、
  G10 卡、`office read --sheet` 与 `xlsx-sheet-selection` 技能一起进主线。
- 全量门禁 `check.ps1`：`check: ok`，日志 `E:\haijiawe-build\check-final-gen2.log`。
- `cargo test --offline -p haijiawe-cli`：495 passed；`cargo clippy --workspace
  --all-targets --offline -- -D warnings` 通过。
- 离线 `haijiawe eval --general`：9/9；G10 的 5 项全是 `liveOnly`，离线按设计
  `checks=0 skipped=5`。
- 主线单卡 live：`haijiawe eval --general --live --task G10` 返回 1/1、`checks=5`，
  说明主线二进制真的执行了 `office read --sheet`，不是只把卡和技能放进仓库。

## gen-0003：把“日常习惯”做成可检查的器官

前两代回答的是“给一张卡，能不能变强”。这一代换了一个入口：不问评测，先问自己每天
把时间花在哪。新增 `haijiawe self habit`，它读 `<data-dir>/sessions/*.jsonl`，不调用
模型，输出 `report.md` / `report.json`，`--brief` 再写一份可以交给 `self repair` 的
功能简报。

第一次在真实日志上跑（30 天、206 个会话）的结果：

- 82 个 turn、1,194 次工具调用；
- 11 次基础设施错误（`not_found`、`exec_failed` 等），11 次验证结果失败
  （`verify_failed`、`browser_check_failed`），15 次策略拒绝（`no_approver`、`denied`）；
- 11 个 turn 超过 120 秒；1 次压缩；
- 按证据排出的 H1 是“长回合没有可见预算”，H2 是 `fs_edit` 的 4 次策略拒绝，
  H3 是审批拒绝，H4 是未分类的运行时错误。

这一步刻意把三类失败分开：`verify_failed` 是检查的结论，不是工具坏了；`no_approver`
是策略/审批摩擦，不是参数错误。把它们混成一个“错误率”会得出错误的改进方向。

同代还新增 `skills/self-habit-review/SKILL.md`，把“先读日志 → 只选一个 HAIJIWE → 核实 →
最小实现 → 复跑同一份复盘 → 交给主人”写成可加载的流程，并安装了
`self-improvement` 的 0.5 节指向它。

运行证据：

```text
self habit: this is my work log, not a scorecard.
  window:   30 day(s), 206 session(s)
  work:     82 turn(s), 1194 tool call(s), 11 error(s) (0.9%), 11 validation outcome(s), 15 refusal(s)
  context:  25478098 input / 373989 output token(s), 11 long turn(s), 1 compaction(s)
  friction:
    H1 [medium] Turns run past two minutes without a visible budget
    H2 [medium] fs_edit keeps hitting a policy refusal, not a tool bug
```

产物：`C:\Users\MSUser\.haijiawe\habit\habit-1796474317489-18844-000\report.md`。
这是本机真实日志的摘要，不是基准排名；下一次复跑同一个 HAIJIWE 的计数是否下降，才是这一代
是否有效的判据。

## gen-0004：把 H1–H4 从提案变成运行时能力（2026-12-05）

`self habit` 的上一代输出还只是“我建议加这四个功能”。这一代把这四条落到代码里，
并用同一份 30 天日志复跑，确认报告没有退步、新增的统计确实出现。

改动按摩擦编号：

- **H1 回合预算（`crates/cli/src/chat/chat/turn.rs`）**：交互式 stderr 下每 15 秒打印
  `elapsed/turn/step/tool`，60 秒打印一次 `CHECKPOINT`，并明确说没有 deadline 会取消
  这一轮。它在 `!json && stderr.is_terminal()` 时才启动，所以脚本和测试输出保持安静。
- **H2 路径拼写（`crates/tool/src/safety/path.rs`、`crates/tool/src/safety/policy.rs`）**：把 Git Bash 的
  `/C:/...` 归一化成 `C:/...` 再判工作区；同时修了 `clean_slash` 给盘符路径错误加前导
  `/` 的问题。真正越界的路径现在返回“改用工作区相对路径，或 `escalate:true`”，不再是
  一句无法执行的 `no rule matched`。
- **H3 审批预检（`approval.rs`、`chat.rs`、`facts.rs`）**：提示块列出工具、目标、
  工作区和原因；`[a]` 在本进程内记住“同工具同目标”；拒绝时打印具体替代。
  `--approve=never` 的提示也点名具体目标，而不是只说缺审批者。
- **H4 错误分类（`payload.rs`、`agent.rs`、`facts.rs`、`chat.rs`）**：每个新 `error`
  事件带 `category`（`retryable`/`configuration`/`terminal`）和 `nextAction`；CLI 在
  回合结束逐条打印，`--json` 增加 `errors` 与 `noApprover`。旧日志没有字段时按
  `code`/`retryable` 兜底，而不是拒绝文件。

同一份日志的对比（上一代报告 vs 本代重跑）：

```text
field                 gen-0003   gen-0004
sessions              206        206
turns                 82         82
tool calls            1194       1194
error events          8          8
long turns            11         11
unclassified errors   (absent)   8
error categories      (absent)   terminal 7, configuration 1
```

历史计数不变是预期的：这两份报告读的是同一批旧日志，功能改进不会改写过去。差别在
能力面：上一代只能把 8 条错误当一团，本代能说其中 7 条终局、1 条配置问题；H4 的
friction 也从“错误没有分类”改成“旧日志里的错误没有分类”，不再假装新事件仍然没有
字段。

验证命令与结果：

```text
cargo test --offline -p haijiawe-tool -p haijiawe-agent -p haijiawe-cli   ok
cargo clippy -- -D warnings                                        ok
.\check.ps1                                                        check: ok
.\target\debug\haijiawe.exe self habit --days 30 --limit 300 --brief  exit 0
```

诚实边界：

- 新报告仍列出 H1–H4，因为它是历史日志的复盘，不是新代码的验收。H1 的 15 秒/60 秒
  行、H3 的 `[a]` 路径、H4 的新字段都需要下一次真实交互式回合才会出现在日志里。
- H1 的 checkpoint 只对操作者可见，没有注入模型上下文；这是刻意的，避免模型收到
  一条没有记录在日志里的指令。
- H4 的旧日志兜底只在 `turn/start`–`turn/end` 区间内生效；更旧的日志如果连区间都
  没有，仍按 `turn=0` 处理，不会强行归属。

## gen-0005：把“选摩擦 → 修复”接成一条命令（2026-12-05）

gen-0004 让 `self habit` 能提出 H1–H4，也让 `self repair` 能在隔离工作树里修一张
已知失败的卡；但两件事之间仍要人把 `brief.md` 复制到 `self repair`。这一代补上
`haijiawe self habit --evolve`：它读自己的复盘、选中一条摩擦、生成 brief、调用
`repair --from-habit`，门禁通过后才允许合并，并写账本、打代际标签。

改动：

- **`crates/cli/src/habit/mod.rs`**（当时还是单文件 `habit.rs`）：`Friction` 增加 `count`（长回合数、拒绝数、未分类错误
  数等原始计数）；`--friction H1…H5` 可以选择 brief 写哪一条，且必须与 `--brief` 同用。
- **`crates/cli/src/selfcmd/`**：新增 `habit_evolve` 与 `HABIT_EVOLVE_USAGE`。它复用
  `habit::run` 生成 `report.json` / `brief.md`，解析 JSON 选摩擦，再拼
  `self repair <brief> --from-habit --json`。`--dry-run` 只选摩擦、写 brief，不调模型。
- **`repair --from-habit`**：修复 prompt 从“修 failed check”改成“实现 brief 里的
  proposed feature 并加 focused test”，并跳过 `infer_task`，避免把 habit brief 误判成
  G 卡。工作树、门禁、`--apply` 的规则完全复用，没有新增旁路。
- **账本**：`EvolveLedgerEntry` 增加可选 `friction`。当时（v1）`habit --evolve --apply`
  写的条目 `baseline` 为 `habit:<id>`；尺子 v2 之后改为 `habit/v2:<id>`。
  `preScore` / `postScore` 是摩擦计数而不是分数；`--recheck` 才写 post，否则写
  `not-rechecked`。这些条目不会进入评测分的 `strictly_stronger` 比较。
- **文档与技能**：`docs/contracts/cli.md` / `.zh.md` 增加命令、结果值和边界；
  `skills/self-improvement` 与 `skills/self-habit-review` 增加 `--evolve` 的用法。

同一批日志上的真实 dry-run：

```text
$ haijiawe self habit --evolve --dry-run --friction H1 --json
result        dry-run
friction      H1 "Turns still run past two minutes"
count         11
brief         ...\habit-1796478527746-29348-000\brief.md
```

它没有调用模型，也没有改写代码；证明的是“选择 + 简报 + 编排参数”这一段。

随后在主仓库真跑了七次 `--apply`。前六次都没有合并；第七次成功。原因不是模型突然
变聪明，而是前六次把“工作树缺依赖、命令被拆坏、步数不够、格式没跑、Node 不在 PATH、
web 测试抖动”逐条变成了编排器或环境修复。

1. **`repair-failed`，补丁已写出。** H1 的 brief 让模型改了
   `crates/cli/src/chat/chat/turn.rs`（101 行：把 60 秒 checkpoint 通过 steering 送到模型，
   不只打印到 stderr）。门禁在 `check.ps1` 的 web 段失败：
   `'tsc' is not recognized`、`'vitest'`、`'vite'`，因为隔离工作树只有源码，
   没有 `web/node_modules`。证据：
   `C:\Users\MSUser\AppData\Local\Temp\haijiawe-repair\2026-12-05T13-49-54Z-38048-000\`。
2. **`repair-failed`，第二次。** 修 worktree 依赖时，Windows 的 `mklink` 被
   `cmd /C` 的逐参数引号规则拆坏（`Invalid switch - "GitHub"`），工作树没建起来。
   改成一条 `raw_arg` 命令行后通过；单测在临时仓库上建 junction 并读回源文件。
3. **`repair-failed`，max_steps。** 第三次模型换了实现路径，在第 64 步被
   `agent: turn exceeded 64 steps` 终止；它没有写出可解析的 repair JSON，也没有合并。
   工作树保留在
   `C:\Users\MSUser\AppData\Local\Temp\haijiawe-repair\2026-12-05T14-03-50Z-30552-000\`。
   这次暴露的是 repair 回合的步数预算，而不是门禁造假；`--from-habit` prompt 已加
   “只读要改的文件 + 一个测试，12 步内说不清就停”的约束。
4. **`repair-failed`，只差 fmt。** 第四次模型 51 步写完 95 行 `chat.rs`，门禁只在
   `fmt` 段失败：一行 `budget.poll(120_000).expect(...)` 超过 rustfmt 的宽度。测试、
   lint、web 全过。随后 `repair` 在模型回合结束后自动跑 `cargo fmt --all`
   （提交 `9b702e4`），把“模型要记得格式化”变成编排器的职责；补丁在
   `...\2026-12-05T14-31-48Z-33520-000\repair.patch`。
5. **`repair-failed`，环境与测试崩溃。** 第五次模型 58 步、只改 `chat.rs` 与
   `habit.rs`；门禁的 Rust 段通过，但 web 段报
   `Could not determine Node.js install directory`（后台 shell 没带 Node 路径），
   `test` 段还被一次异常退出打断。补丁本身没有语法错。
6. **`repair-failed`，web-test 单项抖动。** 第六次只失败在
   `src/App.test.tsx > routes #/morrow to the Morrow preview shell` 的 2 秒
   `waitFor` 超时；该测试单独重跑 9/9 通过。门禁没有放过它，这是 fail closed 的
   正确行为，不是补丁把页面改坏了。
7. **`evolved`。** 第七次在带 Node 路径、`VITEST_MAX_THREADS=1` 的环境里跑：
   模型 58 步，4 文件 `+104/-41`，`check.ps1` 退出 0；`--apply` 合并为
   `1a91900`，打 `evolve/gen-0001`，账本写 `H1=14 -> H1=15`。
   日志 `E:\haijiawe-build\habit-evolve-apply-7.log`，门禁
   `...\2026-12-05T15-31-23Z-10760-000\verify.log`。

这一代真正新增的代码是 `crates/cli/src/chat/chat/turn.rs` 的 `TURN_LANDING_MS = 120_000`：
回合越过两分钟时打印一次 `LANDING`，要求“把手上的活收尾，不要再开新步骤”，并补了
`a_turn_past_two_minutes_gets_one_landing_notice`。`habit.rs` 的 H1 证据与 feature
也改成描述这条通知。它仍然是 advisory：不会取消回合，也不会替模型做决定。

验证命令与结果：

```text
cargo test --offline -p haijiawe-cli --lib                 509 passed; 0 failed
cargo test --offline -p haijiawe-cli --lib habit_evolve    1 passed
cargo test --offline -p haijiawe-cli --lib friction_is...  1 passed
cargo test --offline -p haijiawe-cli --lib a_worktree...   1 passed
.\check.ps1                                              check: ok
```

第一次 `check.ps1` 的 `test` 段在
`a_declared_cache_policy_reaches_the_trace` 失败：测试进程收到
`llm openai: transport: 远程主机强迫关闭了一个现有的连接 (os error 10054)`。该测试
单独重跑通过，随后第二次全量 `check.ps1` 全绿；失败日志在
`E:\haijiawe-build\check-habit-evolve-1.log`，成功日志在
`E:\haijiawe-build\check-habit-evolve-2.log`。worktree 修复后的门禁在
`E:\haijiawe-build\check-worktree-deps.log`，自动格式化后的门禁在
`E:\haijiawe-build\check-autofmt.log`。

诚实边界：

- **第一次合并了，但没有证明 H1 下降。** 账本写的是 `H1=14 -> H1=15`：成功的修复
  回合本身跑了十几分钟，又被 H1 记成一次长回合。`--recheck` 读的是同一批日志，
  它不知道“这一条长回合是修复过程自己产生的”。所以这不是“改完就更强”的分数证据。
- **H1 的计数被自我修复污染。** `s_self_*.jsonl` 与用户会话一起进入 habit 分析；
  只要修复回合超过两分钟，它就会把 H1 抬高。这是 gen-0006 当时最明确的未完成项；
  尺子 v2 已把 `s_self_*` 从 H1 的分子里排除，并给整份报告加了 `--exclude-self` /
  `--exclude-session`。
- **LANDING 通知不等于模型看见。** 它打印在 CLI 的 stderr，交互式回合能看到；
  repair 子代理的工具输出里不一定有这一行。H1 的实现是否真的减少长回合，要等
  下一次用户会话的日志，而不是这次修复回合的日志。
- 前六次 `--apply` 都没有合并，第一份 101 行补丁是真实模型写的，但门禁没有通过，
  所以它不是一代。第四次只差 fmt；第五、第六次是环境与 web 测试抖动。把失败写进来，
  是因为“每一代都更强”不能只靠成功样本证明。
- `--evolve` 一次只处理一条摩擦，没有 `--rounds`。连续多代需要调用方重复执行，这是
  刻意避免无人值守的连续改码。
- H1 的 brief 当前是“验证 15 秒/60 秒/120 秒提示是否被看见”，不是一个新的代码功能；
  habit 的 feature 文本仍需要人读一遍再决定是否值得自动修，不能把任何 brief 都当成
  明确需求。
- 第三次 repair 回合本身跑了十多分钟，于是同一天最后一次 dry-run 的 H1 从 11 变成
  12；到第七次成功时已经变成 14/15。复盘确实在读新日志，连“修复尝试造成的长回合”
  也会被记进去。这不是提升，是观察面在扩大；v2 下同一批日志重测为 5。

## gen-0006：第一次由 habit 自己合并的一代

这是主仓库的第一条 `evolve/gen-0001`，也是第一次不需要人把 `brief.md` 复制给
`self repair`：`haijiawe self habit --evolve --apply --recheck --friction H1` 自己完成了
选摩擦、写 brief、建工作树、改代码、跑全量门禁、合并、打标签、写账本。

- 提交：`1a91900`（`haijiawe self repair: apply verified worktree change`），父提交
  `9b702e4`；标签 `evolve/gen-0001`。
- 改动：4 文件 `+104/-41`，核心是 `chat.rs` 的两分钟 `LANDING` 通知与一个单测；
  `habit.rs` 的 H1 证据/feature 同步描述这条通知。
- 门禁：`check.ps1` 退出 0；日志在
  `...\2026-12-05T15-31-23Z-10760-000\verify.log`。
- 账本：`H1=14 -> H1=15`，`gen 1`，`baseline=habit:H1`，`applied`；`self history`
  从 0 条变成 1 条。

**它证明的是编排闭环，不是分数提升。** 修复回合本身又被 H1 记成一次长回合，所以
`postMetric` 比 `preMetric` 大 1。把这次成功当成“H1 变强了”会是假证据；它只证明
“选择 → 修复 → 门禁 → 合并 → 记账”这条链路能自己走完。

## 尺子 v2：先让度量不被修复过程污染

尺子也会错。v1 的 H1 把 `s_self_*` 修复会话和用户会话一起数：修复回合跑过两分钟，
就把 H1 加一。于是“修 H1”这个动作本身会让 H1 变大，账本上的 `14 → 15` 就是这么来的。

v2 的改动不是让分数好看，而是让尺子只量它声称要量的东西：

- `metricVersion: 2`；H1 只数用户会话里的长回合，`s_self_*` 不算用户摩擦。
- `--exclude-self` 可以从整份报告排除修复会话；`--exclude-session <id>` 按名字排除
  单个会话，可重复。排除数量会写进报告，不静默丢弃。
- `habit --evolve` 的账本 `baseline` 改为 `habit/v2:<id>`；`--recheck` 自动排除刚刚
  跑完的修复会话，避免它抬高自己的 `postScore`。
- 同一批日志在 v2 下重测：`H1=15`（v1）变成 `H1=5`（v2），其中 5 是真实用户长回合。
  这不是“修好了 10 次”，是同一批日志换了一把尺子；v1 与 v2 的计数不可直接比较。

这一步只解决“尺子被污染”，不解决“连续进化是否真的更强”。后者仍需要留出集、
合并门槛、回滚和跨代对照；当前账本只能证明闭环与测量，不能证明认知能力在增长。

## 尺子代码的骨架：collect / ruler / report

v2 之前，采集、判定、渲染和账本是同一个 `habit.rs`（1473 行，现在是
`crates/cli/src/habit/` 下的四个模块）。版本号挡不住“改判定”和“改措辞”混在一次提交里。
现在按职责拆开：

- `habit/collect.rs`：只把 session 日志变成事实（调用、错误、回合、压缩、审批）；
- `habit/ruler.rs`：`RulerSpec` 保存版本、纳入规则、全部阈值和输出上限，`build_frictions` 是纯判定，判定函数里没有裸阈值；
- `habit/report.rs`：只把已完成的 `HabitReport` 渲染成文本/JSON；
- `habit/mod.rs`：`self habit` 的参数与编排，不懂阈值。

`--ruler <n>` 可以选择冻结的版本：`--ruler 1` 复现旧规则，`--ruler 2` 是当前规则。
同一批真实日志上，v1 的 H1 是 15，v2 的 H1 是 5；`frictions` 语料在 v1/v2 下输出相同，
因为它的阈值没有变。`tests/ruler/` 是冻结语料：

- `h1/` 固定 v1=2、v2=1 的长回合计数；
- `frictions/` 固定重复失败、工具错误、拒绝、压缩、运行时错误五条阈值；
- 每版一份 golden，改规则但不加版本会让测试红，而不是让报告悄悄变好看。

这条边界仍然不是完整的“双钥匙”：代码提交仍可能同时改 `ruler.rs` 和 golden。门禁能
抓住语义漂移，抓不住一次被批准的规则变更；那需要独立评审和留出集。当前至少做到：
采集与判定分开、旧版可复现、同一输入有冻结输出。

## 失败过的地方，也留在这里

同一张 G10 卡前两次没有成功，原因不是卡坏，而是工具链还缺东西：

1. **`grow-command-repo-2`：`repair-failed`。** 模型尝试实现公式求值，`officefmt.rs`
   出现 3 个 Rust 编译错误；补丁没有合并。证据：
   `C:\Users\MSUser\AppData\Local\Temp\haijiawe-repair\2026-12-05T11-14-50Z-22924-000\`。
2. **`grow-command-repo-3`：`repair-failed`。** 修复后的 G10 单卡已经 `PASS`，但
   `cargo test -p haijiawe-cli` 失败：三个测试硬编码“正好 8 张卡”，而工作树里多了 G10。
   这不是修复补丁的错，是评测测试不允许运行时加卡。主仓库随后改成“基线 8 张必须在、
   id 唯一、额外 live-only 卡允许”，`82af552` 提交。
3. **`grow-command-repo`：`invalid-card`。** 克隆基线早于命令检查，工作树里的旧二进制
   不认识 `"kind":"command"`。这是基线选错，不是卡错。

把失败写进来，是因为“每一代都更强”不能只靠成功样本证明；失败的模式同样说明门禁在
哪里 fail closed。

## 怎么自己复核

```powershell
git -C E:\haijiawe-target\grow-command-repo-4 log --oneline --decorate --graph -5
git -C E:\haijiawe-target\grow-command-repo-4 diff --stat evolve/gen-0001..evolve/gen-0002
git -C E:\GitHub\我的项目\haijiawe-master log --oneline --decorate -3
E:\haijiawe-build\haijiawe-command-driver.exe self history --json
cargo test --offline -p haijiawe-cli --lib habit::
E:\haijiawe-build\debug\haijiawe.exe self habit --days 0 --ruler 1 --json
E:\haijiawe-build\debug\haijiawe.exe self habit --days 0 --ruler 2 --json
```

期望看到：`grow-command-repo-4` 的 `gen-0001` 改 `officecmd.rs`，`gen-0002` 只加一个
`SKILL.md`；主仓库 `1a91900` 带 `evolve/gen-0001`，`self history` 里有一条
`H1=14 -> H1=15` 的 `evolved`；账本里 `grow-command-repo-4` 有 `8/9 -> 9/9` 的
`grown` 和一条 `codified`，`haijiawe-master` 有一条旧 v1 的 `habit:H1` 的 `evolved`；
v2 之后新写的条目会用 `habit/v2:H1`，旧条目不改写。`habit::` 的 12 个测试通过；
同一批日志 v1 报 `H1=15`、v2 报 `H1=5`。

## 边界

- 这些分数是 `auto/hy4flash-free` 在这台机器上的单次 live 结果，不是基准排名。
- `command` 检查没有超时；一个挂起的命令会挂起整次评测。这是已知缺口，没在这一代修。
- G10 的 `--sheet` 只做筛选，不做公式求值；`total=135` 由模型按单元格自己算，再由
  `selected.json` 的 JSON 相等检查验收。
- 两个代际仓库都是本地克隆，没有远端；标签是轻量标签，只用于本地比较。

## 主仓库 gen-0001 → gen-0002：实际差异

`self history` 只显示 `H3=2 -> H3=2`，但 `git diff evolve/gen-0001..evolve/gen-0002`
是 29 个文件、`+2522/-1375`。这个数字是把两个 tag 当成一条线读出的；祖先检查表明它们
其实是两条旁支，所以下面只能说明两个分支里各有什么，不能当主线代际证据。两个 tag 之间
不只有 H3 修复，还有四个前置提交：

- `4f7ac87 ruler: split collection, judgment and rendering; freeze v1/v2`：把 1305 行的
  `habit.rs` 拆成 `habit/collect.rs`（采集事实）、`habit/ruler.rs`
  （纯判定与版本化阈值）、`habit/report.rs`（渲染）和 `habit/mod.rs`（CLI 编排）。
  这是架构变化：采集、判定、渲染分开；ruler v1/v2 可复现；`tests/ruler/` 冻结输出。
- `237e4ef`、`f32c4f7`：Linux CI / clippy 修复。
- `5e8e0e8`：压缩范围之外的消息不再被误删。
- `3b2c7d0`：H3 上下文压力预警，`+263/-4`，含 163 行 `context_warning` 测试。

所以“gen-0002 的分支里有什么”不能只看 H3。该分支里的主要结构变化是 ruler 拆分；
`H3=2 -> H3=2` 只说明复测读的是同一批历史日志，不能证明压缩摩擦已经下降。以后
`self repair` / `self habit --evolve` 会把这类结构变化写进 `agentSummary` 的
`Architecture:` 行。

## 用 `self review` 审核两代（2026-12-06）

`self review` 是只读审核：它把两个 tag 之间的 `git log`、`git diff --numstat` 和账本
条目放在同一张表里，并按指标的真实方向判断分数移动。习惯摩擦计数是越低越好，评测通过数
是越高越好，因此它不会把 `H1=14 -> H1=15` 说成提升。

下面这段是**旧版输出**，保留作对照；祖先检查和门禁是之后才加的，所以现在这条命令会先被
祖先检查拒绝，而不是复现这段 diff。

```text
（节选：完整输出还包含每代 result / change / files 和 ledger 路径）
self review（只读审核）: evolve/gen-0001..evolve/gen-0002
  提交: 5 (1a919001f1f8..3b2c7d0e9fff)
    3b2c7d0  haijiawe self repair: apply verified worktree change
    5e8e0e8  fix(session): keep messages outside a compaction range
    f32c4f7  ci: drop needless return in non-Windows detach
    237e4ef  ci: fix linux-only clippy failures
    4f7ac87  ruler: split collection, judgment and rendering; freeze v1/v2
  差异: 29 个文件, +2522 -1375
    代码     11 个文件  +1905 -1322
    测试     11 个文件  +413 -1
    文档      5 个文件  +186 -49
    技能      2 个文件  +18 -3
  起点: evolve/gen-0001 @ 1a919001f1f8
    分数:  H1=14 -> H1=15  变差 (原始摩擦计数，越低越好)
  终点: evolve/gen-0002 @ 3b2c7d0e9fff
    分数:  H3=2 -> H3=2  持平 (原始摩擦计数，越低越好)
  判定: 0 变好，1 变差，1 持平，0 未知
```

这段旧输出里有一处必须点名：gen-0001 的分数已经标成 `变差`，结果行却仍写
`已进化`。新版审核不会再把两者混在一起：变差的一代显示 `已应用（复测变差）`，
只有 `better` 才显示 `已进化`。

旧版默认就是中文输出；当前版本仍默认中文，`--lang en` 或 `HAIJIWE_LANG=en` 会切回英文帮助和英文报告，`--json`
的键不受影响。需要把审核当门禁时用 `self review --fail-on-worse`：报告照常打印，只要有一侧
是 `worse` 就以 1 退出。审核还要求 `--from` 是 `--to` 的祖先，并只把 `HEAD` 历史里的
`evolve/gen-*` 当作主线代际。

这组结果说明两件事，不能混着说：

- **旧审核读的是旁支对旁支。** 29 个文件、`+1905/-1322` 的数字来自当时把两个 tag 当成
  一条线的 diff；它们真正的关系是两条从旧基线分出的修复分支，不能作为主线代际证据。
- **分数上这两代没有证明变强。** gen-0001 的 H1 从 14 涨到 15，是变差；gen-0002 的
  H3 持平。它们分别记录了一次“修复被应用”，不是一次“摩擦下降”。旧账本里的
  `habit:H1` 和 `H3=2 -> H3=2` 现在会被审核直接标出来，而不是藏在 `evolved` 后面。

审核的祖先检查还发现一件旧账本没有说清的事：这两个 tag 当前落在各自的
`haijiawe-repair-*` 分支上，不在 `master` 的历史里。所以
`self review --from evolve/gen-0001 --to evolve/gen-0002` 现在会以“不是祖先”拒绝，
而不是继续给出一份旁支对旁支的 diff。旧账本和旧标签保留为历史证据；`self` 命令现在
统一解析主工作树根目录，后续代际不会再被留在旁支分支上。

这处门禁已经修掉：`habit --evolve --apply --recheck` 现在先复测再合并；`worse` 或
读不出计数会以 `rejected` 结束，不合并、不打 tag、保留工作树，账本写 `applied: false`。
只有 `better` 记 `evolved`，相等记 `evolved-flat`，没有 recheck 记
`applied-unverified`。旧账本条目不会回写：gen-0001 的 `H1=14 -> 15` 仍是历史证据，
不是新门禁会放过的结果。
