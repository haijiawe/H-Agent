# 性能基线（本机，2026-12-13）

这是一次测量记录，不是 CI 基准。所有数字来自同一台 Windows 机器、同一个本地网关
（`http://127.0.0.1:3425/v1`，模型 `auto/hy4flash-free`，`reasoningEffort=high`）。
采集工具在 `scripts/perf/`，只依赖 Node 标准库，不进运行时。

## 结论先说

1. **慢的不是工具，是模型首 token。** 8 张 live kernel 卡合计 wall 71.37 s，其中模型
   70.887 s（99.3%），工具 0.109 s（0.15%），循环与其它 0.214 s（0.30%）。
2. **模型时间也不是“生成慢”。** 每次调用的 `firstTokenMs` 通常占 `durationMs` 的
   95% 以上；输出只有二三十个 token 时，几乎整段等待都花在预填充/排队上。
3. **DSH 的同模型单轮更快，因为它的前缀更短。** 同一个网关、同一个模型、同一个提示词：
   我们一次请求带 20,428 个输入 token（20,416 个命中缓存），DSH 带 12,087 个
   （12,032 个命中缓存）。首 token 因此差了约一倍。同日的裁剪把工具轮降到
   11,867 个输入 token（见下文「前缀裁剪」），但那一轮的网关排队更重，不能拿它
   证明延迟已经变快。
4. **DSH 的“测试时间”不能直接对标。** 装好的 DSH 没有随包发布内核测试套件；
   `D:\Xsdsh-purge-main` 是插件 `dsh-purge`，只有一条 wallpaper 单测。能对标的是
   CLI 启动、历史会话轨迹和同模型单轮，不是测试套件耗时。

## 一次模型调用

`collect.mjs model` 直接请求网关，量 TTFT、总时长、decode、输出 token 与 tok/s。

| 场景 | 样本 | TTFT | 总时长 | decode | 输出 | tok/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 96 token，high | 3 | 1,621–1,964 ms | 1,921–2,234 ms | 约 0.28 s | 96 | 243–356 |
| 96 token，low | 3 | 1,779–2,354 ms | 2,086–2,644 ms | — | 96 | 172–331 |
| 512 token，high | 2 | 1,422–1,989 ms | 5,377–5,778 ms | 3,789–3,955 ms | 512 | 129–135 |

96 token、`low` 没有比 `high` 更快。样本只有 3 个，不能据此断言网关忽略 effort；
更大的可能，是每轮模型调用前的那两秒固定开销盖过了 effort 差异。

一组 512 token 的样本最能解释“为什么动不动几秒”：首 token 约 1.4–2.0 s，之后按约
130 tok/s 生成，512 token 就是 5.4–5.8 s。**总时长 = 首 token 等待 + 输出 token / 生成速率。**

## Agent 轮次：模型、工具、其它

`collect.mjs agent` 折 `~/.h-agent/sessions/*.jsonl`，从
`assistant/message.payload.durationMs` 和 `tool/result.payload.meta.durationMs` 分别求和。
新 live kernel 的 8 张卡：

| 卡 | 模型调用 | 工具调用 | 工具错误 | modelMs | toolMs | otherMs | wall | 输出 token |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| K1 | 5 | 3 | 0 | 13,033 | 33 | 80 | 13,146 | 892 |
| K2 | 5 | 4 | 1 | 7,681 | 17 | 12 | 7,710 | 377 |
| K3 | 3 | 2 | 0 | 6,101 | 9 | 14 | 6,124 | 246 |
| K4 | 4 | 2 | 0 | 7,244 | 9 | 8 | 7,261 | 357 |
| K5 | 3 | 2 | 1 | 5,830 | 10 | 38 | 5,878 | 449 |
| K6 | 3 | 2 | 0 | 15,451 | 11 | 9 | 15,471 | 650 |
| K7 | 2 | 1 | 0 | 8,564 | 10 | 9 | 8,583 | 1,000 |
| K8 | 3 | 2 | 1 | 6,983 | 10 | 44 | 7,037 | 856 |

聚合：`modelCalls=28`、`toolCalls=18`、`toolErrors=3`、`input=20,411`、`output=4,827`、
`cacheRead=12,352`、`modelMs=70,887`、`toolMs=109`、`otherMs=214`、`wall=71,370`、
`p50=7,261`、`p95=15,471`。按调用平均模型 2,531 ms，工具 6 ms。

3 次工具错误都是卡里写好的负路径（`fs_read missing.txt`、`fs_write ../escape.txt`、
`fs_read sales.csv`），不是环境抖动。

## 同模型单轮：我们与 DSH

同一个网关、同一个模型、同一个提示词 `Reply with exactly: COMPARE-OK`。我们跑
`h-agent chat --no-tools`，DSH 跑 `--profile headless`，用一份临时 `--patch`
把 DSH 的 provider 指到本地网关。DSH 的补丁与 `MAGPIE_API_KEY` 都只在测试进程里，
没有写进安装目录。

| 运行 | 我们进程 wall | 我们日志 modelMs | 我们 TTFT | DSH 进程 wall | DSH 日志 modelMs | DSH 输入 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 7,820 ms | 4,395 ms | 4,267 ms | 5,079 ms | 2,717 ms | 11 + 12,032 cached |
| 2 | 10,179 ms | 6,761 ms | 6,672 ms | 3,984 ms | 2,422 ms | 11 + 12,032 cached |
| 3 | 6,737 ms | 2,270 ms | 2,158 ms | 3,804 ms | 2,042 ms | 11 + 12,032 cached |

我们的请求是 20,428 个输入 token（20,416 个 cacheRead，12 个未缓存），输出 22–26；
DSH 是 12,087 个（12,032 个 cacheRead，11 个未缓存），输出 40–65。两次都在同一小时
内跑，网关的 TTFT 本身也在 2.1–11.9 s 之间抖动；表中数字不能当精确的 A/B，但能说明
**前缀长度差 8.3k token 时，首 token 等待差一倍**。

进程 wall 与日志 modelMs 的差额包含进程启动、会话装配、输出与退出；这次没有单独插桩，
不要把差额当成“循环开销”。

## DSH 历史轨迹

`collect.mjs dsh` 折 `C:\Users\MSUser\.dsh\sessions` 的最新 20 个会话，17,627 个
zstd frame。DSH 每次追加一个 zstd frame，Node 的 `zstdDecompressSync` 只解第一帧；
工具先按 magic 切帧再逐帧解，否则只能读到 session 头。

- 17 个有模型调用的会话、4,384 次成功模型调用。
- 每次模型调用：加权平均 12,785 ms；按会话平均值取中位数 11,334 ms。
- 模型占比：按会话中位数 71.7%，加权 43.2%。加权被一个 3,495 次调用、wall 约
  29.9 小时的超大会话拉偏。
- 93 次 retry；470 条 `tool/result` 的写入时间比调用时间晚一小时以上。DSH 会成批
  刷盘，这些差值不是工具执行时间，因此只标 `suspect`，不计入 toolMs。

作为对照，我们的 live kernel 是 2,531 ms/次。模型不同、任务不同，这不是谁更快的
证明；它只说明 DSH 的模型等待绝对值更高。

## CLI 启动

`collect.mjs startup` 量 `--help` 的 p50/p95：

| 命令 | p50 | p95 |
| --- | ---: | ---: |
| `agent --help` | 61.7 ms | 76.6 ms |
| `dsh --profile headless --help` | 1,170.6 ms | 1,458.9 ms |

这是 Rust 单二进制与 Electron/Node 启动器的结构差，不是同一个运行时里的优化差距。
DSH 第一次 headless 任务还要加载 profile/插件；缺 `DEEPSEEK_API_KEY` 时它会以
`MISSING_CREDENTIAL` 结束，不会发起模型调用。

## 前缀裁剪（同日）

测量发现两处可避免的前缀：系统提示把工作区根的 `AGENTS.md` 和两级目录下的所有
`AGENTS.md` 一起注入（上限 32 KiB），以及 `--no-tools` 仍然通过
`Host::from_runtime` 装回了运行时默认的 31 个工具。改动是：

- 系统提示只带根 `AGENTS.md`；包的嵌套规则在模型真的要改那个目录时用 `fs_read` 读。
- `--no-tools` 不再渲染原生工具目录，并且用
  `Host::from_runtime_without_default_runner`，不再把 31 个 schema 装回请求。
- 工作台没有工具时，也不再向模型宣称 `memory` 工具可用。

同一提示词、同一网关，改动前后：

| 配置 | systemBytes | 请求里的工具数 | 输入 token | 输出 token | 日志 modelMs |
| --- | ---: | ---: | ---: | ---: | ---: |
| 改动前，`--no-tools` | 40,915 | 31 | 20,428 | 23 | 11,944 |
| 改动后，`--no-tools` | 4,976 | 0 | 1,214 | 35 | 26,540 |
| 改动后，工具轮 | 23,992 | 18 | 11,867 | 32 | 38,951 |

**这不是延迟 A/B。** 改动后的两次 `firstTokenMs` 是 26,430 和 38,834 ms，网关当时
在排队；输入 token 降了 94%，体感却没有变快。前缀裁剪只证明“请求变小了”，不证明
“当前网关下更快”。要证明延迟收益，必须在网关空闲时段重复至少 5 轮，取 TTFT 中位数。

## 输出形状为什么不同

同一条 `Reply with exactly: COMPARE-OK`，两边 stdout 都是最终答案，但终端里看起来不一样：

- DSH 的 headless 会把模型的 reasoning 打到 stderr（前缀 `dsh: reasoning:`），再带
  Electron/crashpad 的诊断行；我们只在 stderr 打
  `h-agent chat: model=... session=... usage=...`，不回显 reasoning。
- DSH `--json` 是 newline-delimited 的 run event 流；我们的 `chat --json` 是单份聚合
  报告。两者不是同一个 wire 形状。
- 性能表里 DSH 用 `non-model` 而不是 `tool time`：它的 `tool/result` 会成批晚写，
  470 条结果的写入时间比调用时间晚一小时以上，不能拿来算工具耗时。我们的
  `tool/result` 带 `meta.durationMs`，所以能拆出 `toolMs` 与 `otherMs`。

这些是**记录口径**的差别，不是模型行为或内核循环的差别。

## 工具调用与缓存（2026-12-14）

`eval --live --live-task tool_call` 用同一句「你好，调用一个工具」跑三次，任务要求
至少一次工具调用、最多两次、零工具错误。三次都 PASS，模型都选了 `environment`：

| 次 | 步骤 | 工具 | 错误 | 输入 token | 输出 token | cacheRead | 命中调用 | wall | 模型 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 2 | 1 | 0 | 10,349 | 542 | 5,120 | 1/2 | 7,743 ms | 7,737 ms |
| 2 | 2 | 1 | 0 | 10,349 | 855 | 10,240 | 2/2 | 7,640 ms | 7,636 ms |
| 3 | 2 | 1 | 0 | 10,365 | 303 | 10,240 | 2/2 | 4,253 ms | 4,236 ms |

第一次两步只有一步命中（5,120 / 10,349），后两次两步全命中（10,240 / 10,349），
说明缓存已热；`cacheWriteTokens` 三次都是 0，提供方没有报告写入量，不能据此说
「没有写缓存」。这不是延迟基准：样本只有三次，而且第一、二次的输出长度不同。

## 工具 ACI（同日）

三条 live ACI 任务各跑一次，全部通过：

| 任务 | 步骤 | 工具调用 | 工具错误 | 实际工具 | firstToken | 累计首 token | 未缓存 | wall |
| --- | ---: | ---: | ---: | --- | ---: | ---: | ---: | ---: |
| `tool_select_grep` | 2 | 1 | 0 | `fs_grep` | 5,178 ms | 24,898 ms | 74 | 25,236 ms |
| `tool_error_recovery` | 4 | 3 | 1 | `fs_read` → `fs_write` → `fs_read` | 1,652 ms | 4,991 ms | 148 | 6,211 ms |
| `tool_search_discovery` | 4 | 3 | 0 | `tool_search` → `fs_glob` → `fs_glob` | 1,223 ms | 5,038 ms | 1,976 | 5,690 ms |

`tool_select_grep` 的 25 秒不是工具慢，是第一次模型请求的首 token 等了 5.2 秒、后续
解码/网关拖长；工具本身只有毫秒级。`tool_error_recovery` 的 `toolErrors=1` 是任务故意
制造的缺失文件错误，不是回归；它证明模型看到错误后继续写入并读回。

这三条现在也是 `eval --live --live-task <name>` 的一部分；任务还会把实际工具名写进
`toolNames`，所以“通过但选错工具”可以在基线里看见，而不是只看最终文本。默认 live 任务集
是 7 条 correctness；`latency_probe` 需要显式 `--live-task latency_probe` 才运行，只作延迟
样本，不进入 correctness 通过率，也不会因为一次慢样本把正确性回归判红。

## 已补的前缀预算与基准（2026-12-19）

1. **按工作台守住“核心工具 + `tool_search` 长尾”预算。** 写作工作台之前是
   `tools: ["*"]` 且没有 `search`，会把全部非 shell 工具 schema 都塞进每一步；
   现在改为 `search: true`，核心只保留读写、问用户和交付共 8 个工具（含
   `tool_search`），网页等长尾工具按目录搜索加载。通用工作台修正了
   `ask_user` 名字（真实工具名是 `ask_user_question`），并把 `read_media`、
   `checkpoint`、`browser_session` 移到长尾。`crates/runtime` 新增门禁测试
   `every_builtin_search_pack_stays_within_its_prefix_budget`，在测试构建下：

   | 工作台 | 首步工具数 | 工具表字节 | 系统提示字节 | 注册表工具数 |
   | --- | ---: | ---: | ---: | ---: |
   | general | 15 | 14,340 | 4,633 | 27 |
   | coding | 13 | 16,850 | 7,245 | 27 |
   | writing | 8 | 6,602 | 4,878 | 25 |

   真实 CLI 请求里（`scripts/perf/tool_turn.mjs`，JSON wire 口径）general 首步
   15 个工具 / 18,906 字节，`tool_search` 加载后 17 个工具 / 22,442 字节（会话
   `request/context` 记录的系统/工具表为 7,106 / 21,085 字节）；writing 首步
   8 个工具 / 9,908 字节，加载后 10 个工具 / 13,444 字节。`request/context`
   新增 `toolsBytes`，`collect.mjs agent` 的 `prefix` 列同步显示系统/工具表字节
   与工具数。

2. **多轮带工具基线已可复现。** `scripts/perf/tool_turn.mjs` 起本地 loopback
   provider，驱动真实 `h-agent chat` 走完三步：`tool_search("浏览器会话")` →
   `fs_read("notes.md")` → 最终文本。它不花网关 token，校验第二次请求带上了
   加载的长尾 schema、第三次请求的 `fs_read` 结果含文件标记、会话日志有
   `toolsBytes`。开发机三次运行都通过，wall 为 379.1 / 245.2 / 258.3 ms，
   p50 258.3 ms；这是循环/前缀回归基线，不是模型延迟。DSH 的同条件多轮对照
   仍需要给它一份同样的 loopback provider patch，历史 DSH 轨迹继续只作形状参考。

3. **并发会话读取有独立门禁。** `crates/server/tests/list_latency.rs` 的
   8 个并发读者 × 25 次请求、100 个真实会话用例要求 p95 < 250 ms；单读者
   预算为 p95 < 100 ms。列表路由复用 `DirEntry` 元数据与缓存里预计算的
   `SessionSummary`（不再每次克隆整份会话投影），开发机实测单读者
   p50 9.9 ms / p95 10.4 ms、并发 p50 9.7 ms / p95 11.7 ms（此前为并发
   p50 46.8 ms / p95 63.6 ms，单读者 p50 20.4 ms / p95 51.4 ms）。前端长列表已有约束：会话侧栏每页 50 条加载，转录区 5,000 行
   虚拟滚动测试要求 DOM 行数 < 60，不新增时间敏感的前端门禁。

4. **延迟样本默认至少 5 个。** `collect.mjs model` 的 `--samples` 默认改为 5，
   少于 5 个会在报告里写抖动警告；真实网关空闲时段的 A/B 对照仍需在对应
   网络环境跑，不能拿本地 loopback 的 wall 代替。

## 复现

```powershell
# 模型探针（会花真实 token；默认 5 个样本）
node scripts/perf/collect.mjs model --yes --samples 5 --max-tokens 96

# 确定性多轮工具基线（不花 token，需要先编译 h-agent）
node scripts/perf/tool_turn.mjs --binary "E:\path\to\h-agent.exe" --runs 3
node scripts/perf/tool_turn.mjs --binary "E:\path\to\h-agent.exe" --workbench writing --runs 1

# 并发会话列表门禁（Rust 集成测试）
cargo test -p h-agent-server --test list_latency -- --nocapture

# 折我们的会话
node scripts/perf/collect.mjs agent --h-agent-sessions "$env:USERPROFILE\.h-agent\sessions"

# 折 DSH 最新 20 个会话
node scripts/perf/collect.mjs dsh --limit 20 --dsh-sessions "$env:USERPROFILE\.dsh\sessions" `
  --dsh-bin "D:\dsh\resources\runtime\cli\bin\dsh.cmd"

# CLI 启动
node scripts/perf/collect.mjs startup --h-agent-bin "E:\path\to\h-agent.exe" `
  --dsh-bin "D:\dsh\resources\runtime\cli\bin\dsh.cmd"

# 全部；没有 --yes 时模型段会拒绝发请求
node scripts/perf/collect.mjs all --yes --out E:\agent-target\perf
```
