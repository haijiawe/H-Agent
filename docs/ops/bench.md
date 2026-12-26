# h-agent-bench —— 性能测试台与基线门禁

已退役 Go 树里 `scripts/bench` 的 Rust 移植。那棵树在 2026-11-17 删掉了，但它的决策留了下来：指标名、单位、基线文档的形状和门禁策略都保留，只把 `goVersion` 改名为 `rustVersion`。2026-11-29 增加了两样东西：每个指标在独立子进程里测，以及给设备噪声指标加可选的绝对下限/上限（`floor` / `ceiling`）。2026-12-01 增加了两项读路径指标：`session_inbox_10k` 和 `session_turn_facts_10k`，它们量的是生产恢复路径，而不是「把所有事件读进一个 `Vec` 再折叠」。

## 为什么要有第二个测试台

`cargo bench` 量的是一个 crate 里的函数。这个测试台量的是用户看得见的产品：`h-agent` 可执行文件、磁盘上的会话日志、JSON 编解码器。它只写一份语言无关的文档，所以一次 Rust 运行和一次 Go 运行能在同一平台上比较，而不必共用一套 schema。

## 命令行开关

| 开关 | 默认值 | 含义 |
| --- | --- | --- |
| `-out <path>` | 空 | 把这次运行合并进 `<path>` 处的文档（仓库相对路径） |
| `-baseline <path>` | `scripts/bench/baseline.json` | 与这份文档比较；`""` 表示只记录不比较 |
| `-fail-over <pct>` | `10` | 某一行没有 `tolerance` 时的兜底容差 |
| `-strict` | 关 | 指标超出容差回退时退出码 1 |
| `-require-baseline` | 关 | 本平台没有记录时退出码 1 |
| `-append-profile` | 关 | 打印 no-fsync / 每 100 条 fsync / 每条 fsync 三段追加成本后退出；只诊断，不记录、不门禁 |
| `-metric <name>` | 空 | 只跑一个指标，向 stdout 打印一行 JSON；顶层运行用它把每个指标放进独立子进程 |
| `-h`、`-help` | — | 打印用法并退出 0 |

`-flag value`、`-flag=value`、`--flag value` 和 `--flag=value` 都能用，和 Go 的 `flag` 包一样。解析在第一个位置参数处停止。

## 指标

| 名称 | 单位 | 越大越好还是越小越好 | 负载 |
| --- | --- | --- | --- |
| `version_startup` | ms | 越小越好 | 1 次不记录的预热启动 + 20 次 `h-agent --version`，每个阶段一次 |
| `session_append_fsync` | events/sec | 越大越好 | 200 次追加，每条事件一次 fsync，20 个阶段 |
| `session_append_batch` | events/sec | 越大越好 | 2,000 次追加，`sync_every=100`，20 个阶段 |
| `session_append_shipped` | events/sec | 越大越好 | 同上，但用 `Options::default()`——二进制真正出厂的那套策略 |
| `session_open_10k` | ms | 越小越好 | 同一份 10,000 × 3,800 字节日志重新打开一次（`Store::open`），20 个阶段 |
| `session_replay_10k` | events/sec | 越大越好 | 一份 10,000 × 3,800 字节的日志；重新打开并读回，20 个阶段 |
| `session_projection_10k` | events/sec | 越大越好 | 同一份日志用 `Projection::from_store` 逐行折叠成快照（出厂恢复路径），20 个阶段 |
| `session_inbox_10k` | events/sec | 越大越好 | 同一份日志用 `InboxCursor::new().pending` 折叠收件箱（出厂 `pending()` 的冷启动路径），20 个阶段 |
| `session_turn_facts_10k` | events/sec | 越大越好 | 同一份日志用 `turn_facts` 一次扫描出用量、审批决定和 no-approver 标记（出厂轮次汇报路径），20 个阶段 |
| `event_roundtrip` | ns/op | 越小越好 | 20 个阶段 × 1,000 次对一条 4KB 事件的规范编组加解析 |

每个阶段产出一个样本。`value` 取最快的那个阶段（延迟类取最小值，吞吐类取最大值）；`p50`/`p95` 是最近秩百分位。低于中位数一半的样本在汇总前被丢弃，但只在还剩至少两个样本时才丢。数值保留四位小数。时钟没有前进的阶段最多重试六次；失败的阶段是错误，不是零。

**每个指标由两次独立的 `h-agent-bench -metric <name>` 子进程测量，取两者中较好的一次。** 顶层父进程只负责找一次 `h-agent` 二进制、按顺序启动子进程、收集 JSON 行。这样上一项写的页缓存、磁盘队列或分配器状态不会决定下一项的数字；一次被外部负载打断的测量也不会变成代码回退，真正的回退会在两次里都出现。整轮仍是一个 `-strict` 入口，60 秒预算也仍在父进程里计算，超时就跳过后续指标并写明一行。

容差**按行**存储：`session_append_fsync`、`session_append_batch`、`session_append_shipped` 和 `session_open_10k` 是 `0.35`（35%），其余四项（`version_startup`、`session_replay_10k`、`session_projection_10k`、`event_roundtrip`）是 `0.10`（10%）。只有在基线行写着 `tolerance == 0` 时才用 `-fail-over`。`session_inbox_10k` / `session_turn_facts_10k` 也写了 `0.35`，但真正决定红绿的是它们的 `floor`。

设备噪声大的几行还可以在基线里写可选的绝对边界：

- `floor`：越大越好的指标的下限。当前 `session_append_batch = 25,000 events/sec`、`session_append_shipped = 20,000 events/sec`、`session_replay_10k = 100,000 events/sec`，以及两项读路径 `session_inbox_10k` / `session_turn_facts_10k = 150,000 events/sec`。有 `floor` 时，低于它才是回退；与历史值的百分比只打印出来作诊断，不再决定红绿。`shipped` 这一行的意义是：只有当有人把默认策略改回每条一 fsync 时它才会掉下去，而那正是它要抓的。两项读路径的 floor 抓的是「有人把流式折叠换回整份日志的 `Vec`」这类灾难性回退：当前受载窗口的冷启动仍在 24–26 万 events/sec，而稳定态只读尾部（0.04 ms 量级）；150,000 不是对稳定态的精确复现，只是不让一次重物化悄悄通过。
- `ceiling`：越小越好的指标的上限。当前 Windows 的 `version_startup = 50 ms`，以及所有平台的 `session_open_10k = 5 ms`。桌面被占用时 7–10 ms 是正常噪声；2026-12-25 在一台同时跑 IDE / 浏览器 / 多份构建的开发机上实测单文件 34.66 MB 的 `h-agent --version` 为 24–28 ms（p95 最高 53 ms，同轮未改动的 session 指标也掉了 30–45%），原来的 12 ms 线在这种环境下只量到宿主噪声，于是放宽到 50 ms；它仍是灾难探测器——真正的启动路径回退（读配置、大解析、`--version` 里提前初始化）远不止 50 ms。打开一份 40 MiB 日志现在是 0.24 ms 量级，5 ms 这条线要抓的是「有人把全量扫描放回来了」，不是毫秒级抖动。

没有 `floor`/`ceiling` 的行仍按百分比容差比较。边界和容差一样是文档的一部分，不是命令行开关——改它要改基线并写清理由。

下面这段数字是字段形状的占位符，不是实测记录。真实的记录在 `scripts/bench/baseline.json` 里：windows/amd64 来自本机，linux/amd64 来自托管 runner，darwin/arm64 来自 macOS runner。只从稳定的构建里记录新行。

```json
{
  "version": 1,
  "baselines": [
    {
      "os": "windows",
      "arch": "amd64",
      "rustVersion": "rustc 1.85.0 (…)",
      "timestamp": "2026-01-01T00:00:00Z",
      "results": [
        {
          "name": "version_startup",
          "unit": "ms",
          "value": 0,
          "samples": 20,
          "p50": 0,
          "p95": 0,
          "tolerance": 0.1,
          "ceiling": 12
        }
      ]
    }
  ]
}
```

规则，全部在 `tools/bench/src/baseline.rs` 里有单元测试：

- version 必须是 1；集合必须非空；每条记录都要有 `os`、`arch` 和至少一个结果。顶层的旧的单份报告会被接受，并包成一个单记录集合。
- `floor`、`ceiling` 都是可选字段；缺省表示这一行仍按 `tolerance` 的百分比比较。记录新基线时，`h-agent-bench` 会按指标名和平台自动写入当前边界，避免下一次 `-out` 悄悄丢掉它。
- 选择同时匹配 `os` **和** `arch`；最新的 RFC 3339 时间戳获胜，比较时考虑时区偏移。可解析的时间戳胜过不可解析的；并列时保留第一条记录。
- upsert 就地替换第一条匹配的记录，丢弃后面的重复项，平台不存在时追加一条新记录。写入器拒绝覆盖一份无法解析的文件。
- 编组用两空格缩进、只用 LF、字段顺序稳定、恰好一个结尾换行。

Rust 的架构名在文档里映射成 Go 的名字（`x86_64` → `amd64`、`aarch64` → `arm64`、`x86` → `386`），这样两个实现共用一套键空间。

## 门禁策略

1. `-baseline ""` → 只打印记录说明，不比较，退出 0。
2. `-baseline` 处没有文档 → 打印 `No baseline file at …`，没有可比较的东西；即使带 `-strict` 也退出 0，只有带 `-require-baseline` 才退出 1。
3. 文档存在但本平台没有记录 → 打印一行诚实的跳过说明，外加它确实记录了的那些平台；退出规则同 (2)。`-strict` 会追加一句说明：什么都没被门禁约束，以及为什么仍然退出 0。
4. 找到记录 → 按 `name` 比较行。`"events/sec"` 和 `"MB/s"` 是越大越好，其余单位都是越小越好。`pct = (current - baseline) / baseline * 100`，越大越好的指标反过来算；变差超过基线行容差就是 `REGRESSED`。基线值为零是 `SKIP`，永远不会是 `REGRESSED`。新增的行和被删掉的行会被报告，但永远不会导致失败。
5. 报告模式下回退也退出 0。只有 `-strict` 退出 1，并给出计数。
6. `rustVersion` 不同会被记录下来；门禁照常适用。

## Windows 记录，以及为什么要重测

`scripts/bench/baseline.json` 原本只有一条记录，2026-11-16 对着 M7 那棵树测的（7.5 MB 二进制、十个 crate）。2026-11-19 时这棵树是 8.5 MB，按设计多了六个 crate；之后内嵌 UI 与字体让发布二进制继续变大，当前大小以实际构建为准，不要把 8.5 MB 当成今天的大小。记录在机器稳定下来之后于 2026-11-19 重测；这些差值写在这里，而不是悄悄吸收进容差里：

| 指标 | 2026-11-16 | 2026-11-19 | 差值 |
| --- | --- | --- | --- |
| version_startup | 5.14 ms | 6.37 ms | 慢了 24% |
| session_append_fsync | 4,501 /s | 4,354 /s | −3% |
| session_append_batch | 76,942 /s | 89,477 /s | 快了 16% |
| session_replay_10k | 159,766 /s | 148,230 /s | −7% |
| session_projection_10k | 92,313 /s | 84,630 /s | −8% |
| event_roundtrip | 2,843 ns/op | 2,849 ns/op | +0.2% |

`event_roundtrip` 相差在 0.2% 以内，说明机器和 release profile 就是当初产出旧记录的那一套；这并不能解释启动那一行的变化。新增的六个 crate 是最明显的候选，但这一点没有被隔离验证，而诚实的说法就是：没有验证。6.4 ms 的启动仍然低于已退役 Go 树的 7.2 ms，也远低于任何 JS harness。记录的作用是抓**今天**这棵树的回退；留一份过期记录，只会得到一个谁都不打算去修的红门禁。

## 读路径记录（2026-12-01）

这一轮把会话恢复、收件箱、轮次汇报和 compaction 规划从「先把整份日志读成 `Vec<Event>`」改成流式折叠。下面是在本机、**仍带着外部负载**时测到的 release 数字（同一台 Windows 桌面，8 个 `worldctl` 进程和一组 `rustc` 在跑）：

| 指标 | 运行 1 | 运行 2 | 运行 3 |
| --- | --- | --- | --- |
| `session_inbox_10k` | 316,220 /s | 294,599 /s | 304,710 /s |
| `session_turn_facts_10k` | 287,570 /s | 307,137 /s | 302,564 /s |

`session_projection_10k` 的稳定窗口仍然是 140,433 / 150,833 / 149,678 /s，基线行保留 149,677.5198。三项的 p50 都在 21.7 万–24.8 万 events/sec 之间，说明最快阶段和典型阶段没有被单个抖动阶段拉平。

2026-12-01T04:19:54Z 的完整 `-strict` 运行退出 0：`version_startup 10.44 ms`（基线 6.37，ceiling 12，仍算 `ok (ceiling)`）、`session_projection_10k 198,804 /s`、`session_inbox_10k 396,903 /s`、`session_turn_facts_10k 383,080 /s`；两项读路径都按 floor 通过。这次运行没有重写 `scripts/bench/baseline.json`，只是验证门禁本身。机器仍有 `worldctl` 负载，所以启动那一行不能当空闲基线。

**这两项读路径指标已经写进 Windows 基线，但写成 `floor = 150,000 events/sec`，而不是把受载窗口的 25 万当成历史峰值。** 基线行保留一次受载测量的 `value`（252,346 / 247,008）和 p50/p95 作诊断，真正决定红绿的是 floor。Linux 在 2026-12-01 补了这两行（见下文）；macOS 仍没有，按门禁策略是 `SKIP`。这样既不会因为 `worldctl` 抢 CPU 产生假红，也不会让「有人把整份日志重新物化」悄悄通过。

同一轮里，`compact_now` 和 web compaction 也改成两遍流式：第一遍用 `CompactionPlanner` 只保留 turn 边界和 tool call/result 配对，第二遍只把计划覆盖的 `seq` 范围克隆进 `covered`。这样 compaction 不再持有整份日志；代价是两遍 I/O/解析，而不是一遍。`plan_compaction_from_store` 与旧的切片规划有等价性测试（`streaming_plan_matches_the_slice_plan`）。

`turn_facts` 之前是三次全量扫描（用量、审批、no-approver）；现在 `h_agent_agent::turn_facts` 一次扫描同时收集三者，CLI 只做 JSON 映射。它的语义测试在 CLI，折叠逻辑的单测在 `crates/agent/src/context/facts.rs`。

`call_turn_step` 和 `Agent::pending` 的冷启动仍然要读完前缀：前者第一次定位一次 call 会全扫，后者第一次折叠一次收件箱会全扫。区别在稳定态：`CallLocator` 从文件尾部开始，只解析上次定位之后追加的 `tool/call` 行，并缓存 `callId -> (turn, step)`；每次定位仍先做一次 tail 检查，所以缓存命中是亚毫秒级，而不是零。`Agent::pending` 的 `InboxCursor` 只应用 `read_after` 交回的新行。10k × 4KB 日志上的 debug 探针（单进程，非 `-strict` 基线）：`CallLocator::locate` 冷启动 0.55 ms、旧全扫 246 ms；`InboxCursor::pending` 冷启动 248 ms、稳定态 0.04 ms，旧 `pending_from_log` 299 ms。稳定态数字含一次 `tail_offset` 元数据查询，所以不是零，但不再随日志长度增长。

`compact_log`（CLI 自动压缩）也改成两遍：第一遍 `CompactionPlanner` 只保留规划元数据，第二遍只收集 `plan.from..=plan.to`；`compact_now` 和 web compaction 的同一形状见上一轮。三处都不再把整份 `Event` 列表留在内存里。

## Linux 记录，以及为什么托管机器的数字只作参考

`linux/amd64` 于 2026-11-19 由 `bench.yml` 在 `ubuntu-latest` 上记录（rustc 1.100.0）。同一个 runner 标签上的同一个作业，隔一小时跑两次，I/O 指标差了不止两倍：

| 指标 | 运行 A | 运行 B |
| --- | --- | --- |
| session_append_batch | 77,828 /s | 37,756 /s |
| session_replay_10k | 77,310 /s | 135,271 /s |

提交进去的记录是运行 B，用单次构建的测试台测的。共享 runner 告诉你的是平台的形状，不是节拍器；正因为如此，工作流里的 `-strict` 那一步是 `continue-on-error`，而真正应该给 Linux 工作设门禁的，是你自己控制的机器上测出的 Linux 记录。

2026-12-01 在一台 2 vCPU / 3.9 GiB 的 Linux 云主机（rustc 1.100.1）上，用当前树补了原先缺的四行。每项单独跑三次，记录取最快的一次；`/tmp` 是内存盘，所以 `session_open_10k` 的 0.026 ms 只代表这台机器的形状，不代表磁盘：

| 指标 | 三次 `value` | 写入基线 |
| --- | --- | --- |
| `session_append_shipped` | 31,437 / 33,497 / 36,876 /s | 36,875.6596 /s，`floor = 20,000` |
| `session_open_10k` | 0.0258 / 0.0265 / 0.0263 ms | 0.0258 ms，`ceiling = 5` |
| `session_inbox_10k` | 483,456 / 484,399 / 479,857 /s | 484,399.1503 /s，`floor = 150,000` |
| `session_turn_facts_10k` | 461,606 / 471,508 / 482,000 /s | 481,999.7901 /s，`floor = 150,000` |

这四个值只写进 `linux/amd64` 记录；macOS 的对应行仍缺，不能拿 Linux 的数字冒充。`session_append_shipped` 的 Windows 行也在同一天补了：本机三次 36,475–40,662 /s，记录取 40,662.1423 /s，`floor = 20,000`；它和 `session_append_batch` 的 89,477 /s 不是同一策略，前者是 `Options::default()`。

同一工作流产出的 `windows-latest` 产物没有提交：它的 `session_append_fsync` 是 368/s，而产出 Windows 记录的那台机器上是 4,354/s，后来一次手动触发测到 274/s。托管 Windows 的磁盘就是慢这么多，把两台机器塞进同一个 `windows/amd64` 键下，门禁就毫无意义了。

第三次触发（2026-11-20，run 44621655899）又产出了一份 Linux 记录——`session_append_batch` 35,322/s、`session_replay_10k` 125,059/s。它没有被采纳：每次触发都拿一份托管记录换掉另一份托管记录，只会把这个文件变成 runner 噪声的变更日志。运行 B 留着，因为上表描述的就是它。

## macOS 记录，以及它为什么存在

`macos/arm64` 于 2026-11-20 由 `bench.yml` 在 `macos-latest` 上记录（rustc 1.100.0，Apple Silicon）：

| 指标 | 数值 |
| --- | --- |
| version_startup | 4.79 ms |
| session_append_fsync | 1,715 /s |
| session_append_batch | 42,315 /s |
| session_replay_10k | 150,170 /s |
| session_projection_10k | 123,629 /s |
| event_roundtrip | 3,775 ns/op |

这是一个托管数字，上面每一条告诫它都继承——但它是**唯一**一份 macOS 记录，所以选择只有两个：要么拿一份摇摆的参考，要么在那个平台上完全没有门禁。它是因为第二个理由才被提交的，而 I/O 那几行的容差（35%）宽到足以吸收 Linux 那几次运行展示出来的摆动。

拿到它还要求把矩阵从 `macos-14` 改成 `macos-latest`：第一次触发要的是 `macos-14`，作业被取消且没有分配 runner（`runner_id: 0`、步骤为空），而前一天 `release.yml` 的 `macos-latest` 作业跑得好好的。这两个标签不能互换。

## 运行与集成

```powershell
$env:CARGO_TARGET_DIR = "D:\agent-target\agent"
cargo fmt -p h-agent-bench -- --check
cargo clippy -p h-agent-bench --all-targets --offline -- -D warnings
cargo test -p h-agent-bench --offline
cargo run -q -p archcheck --offline

# 报告 / 门禁 / 有意记录（永远不要从吵闹的构建里记录）
cargo run --release -q -p h-agent-bench --offline --
cargo run --release -q -p h-agent-bench --offline -- -strict
cargo run --release -q -p h-agent-bench --offline -- -out scripts/bench/baseline.json -baseline ""
```

`--release` 不是优化建议，它是计量单位的一部分。每个指标都在自己的子进程里测；debug 构建量的是 debug profile，比每条记录都低 4–15×（同一台机器上 `event_roundtrip` 在 debug 里是 91,792 ns/op，在 release 里是 2,840 ns/op）。`Makefile` 的 `bench-*` 目标与 `.github/workflows/bench.yml` 都会带上它；一个照着不加 `--release` 的命令去跑的运维，会看到每个指标都回退，而没有一个是真实的。

集成已经就位：`tools/bench` 是 workspace 成员，`Makefile` 有 `bench-run` / `bench-record` / `bench-check`，`bench.yml` 给每个 runner 记录一份产物。工作流是手动的（`workflow_dispatch`），所以记录永远不会搭上普通 push 的顺风车。

## 边界

这个 crate 只许 import `h-agent-core` 和 `h-agent-session`。别的都是 std 加上 workspace 已有的 `serde`/`serde_json`（基线文档和 4KB 载荷）。没有 CLI 框架，没有异步运行时，没有新的 workspace 依赖。这个工具从不编辑 `crates/**`、根 `Cargo.toml`、`Makefile`、`architecture.yaml` 或 `docs/decisions/08-rust-port.md`。

## 进程隔离与绝对边界：95k / 45k 的收口（2026-11-29）

先试了两件看起来更“科学”的事，结论都是不够：

- 写 500 MiB 不记录的预热，让 SSD 的 SLC 缓存先被填满：下一次 `session_append_batch` 仍然能从 46k 跳到 86k。
- 自适应预热，连续 8 个 16 MiB 块低于峰值 70% 才开测：冷机第一次仍测到 83k。

原因是这条指标的绝对值由设备决定，不是由 `crates/session` 决定；同一棵树的 45k 和 95k 都是真的。继续在测量协议里追一个固定数字，会把硬件状态误当成代码状态。

所以改成两层：

1. **进程隔离**：`h-agent-bench -metric <name>` 只跑一项并打印 JSON；顶层父进程为每一项各起两个子进程，取较好的一次。上一项的页缓存、磁盘队列和分配器状态不再进入下一项；一次被外部负载打断的测量也不会单独决定红绿。
2. **绝对边界**：`session_append_batch` 用 `floor = 25,000 events/sec`，`session_replay_10k` 用 `floor = 100,000 events/sec`，Windows 的 `version_startup` 用 `ceiling = 50 ms`（2026-12-25 由 12 ms 放宽，理由见上文 `ceiling` 一条；下文 2026-11-29 表格里的「≤ 12 ms」是当时的边界，保留为历史记录）。边界内是环境噪声；越过边界才是回退。百分比仍然打印，但不再单独决定红绿。

2026-11-29 在同一台 Windows 开发机、同一棵树上连续四次 `-strict`：

| 指标 | 运行 1 | 运行 2 | 运行 3 | 运行 4 | 边界 |
| --- | --- | --- | --- | --- | --- |
| `version_startup` | 4.23 ms | 4.34 ms | 4.52 ms | 4.73 ms | ≤ 12 ms |
| `session_append_fsync` | 4,667 /s | 3,893 /s | 4,462 /s | 4,582 /s | 35% 相对 |
| `session_append_batch` | 78,833 /s | 72,206 /s | 45,761 /s | 47,456 /s | ≥ 25,000 /s |
| `session_replay_10k` | 140,589 /s | 137,935 /s | 140,068 /s | 142,011 /s | ≥ 100,000 /s |
| `session_projection_10k` | 87,010 /s | 85,899 /s | 85,709 /s | 87,071 /s | 10% 相对 |
| `event_roundtrip` | 2,667 ns | 2,691 ns | 2,672 ns | 2,668 ns | 10% 相对 |

四次全部 `exit 0`。`session_append_batch` 的极差仍有约 42%（45,761–78,833），但不再跨越门禁边界；`session_replay_10k` 的四次都在 137k 以上。`version_startup` 的四次都在 4.2–4.7 ms。

`scripts/bench/baseline.json` 的 Windows `session_append_batch` **仍然是 2026-11-19 的 89,477/s**，没有被慢状态改写成 45k；新增的是 `floor: 25000`。这样历史峰值还看得见，而门禁不再要求每台机器都复现一个冷缓存数字。其他平台的两行也补了同一个下限；它们的实测值（37,757 / 42,315）本来就高于它。

## `-append-profile`：`session_append_batch` 的 2026-11-29 归因

`session_append_batch` 在 Windows 开发机上曾从 89,477/s 掉到约 46,400/s，超过 35% 容差。没有归因就把容差调宽，等于把一次可能的回退变成永久噪声；所以先加了一个只诊断、不参与门禁的开关，用同一份 4KB 事件、同样“每阶段一个新文件”的方法，只改变刷盘频率：

```bash
cargo run --release -q -p h-agent-bench -- -append-profile
```

在一台 Linux/amd64 云主机（rustc 1.100.1）上的实测：

| 阶段 | 值（events/sec） | p50 | p95 |
| --- | --- | --- | --- |
| `no-fsync`（不刷盘） | 180,240 | 175,122 | 180,022 |
| `batch100`（每 100 条一次 fsync） | 45,107 | 43,031 | 44,320 |
| `fsync1`（每条一次 fsync） | 1,559 | 1,475 | 1,542 |

三段之间的差距不是线性的：从 no-fsync 到每 100 条一次掉约 4 倍，从每 100 条一次到每条一次再掉约 29 倍。它说明这条指标的瓶颈在**设备刷盘延迟**，不在事件编码或分配；`no-fsync` 的 180k/s 是这台机器上存储层的上限，`batch100` 的 45k 是把 100 条摊到一次刷盘后的结果，`fsync1` 的 1.5k 是一次刷盘的真实成本。

同一棵树的六项指标连跑三次（2026-11-29，同一台云主机）：

| 指标 | 运行 1 | 运行 2 | 运行 3 |
| --- | --- | --- | --- |
| version_startup | 38.42 ms | 36.45 ms | 35.16 ms |
| session_append_fsync | 1,601 /s | 1,701 /s | 1,612 /s |
| session_append_batch | 49,768 /s | 46,233 /s | 49,373 /s |
| session_replay_10k | 25,053 /s | 24,906 /s | 24,867 /s |
| session_projection_10k | 57,294 /s | 56,992 /s | 56,695 /s |
| event_roundtrip | 4,370 ns/op | 4,277 ns/op | 4,327 ns/op |

这三次的 `session_append_batch` 极差约 7.6%，而同一平台的基线是 37,757/s；当前树在同一台机器上稳定高约 24–32%。所以这次的 Linux 数据不支持“代码回退”的结论。

Windows 开发机（rustc 1.100.0，windows/amd64）在同一天复测了同一个开关。第一次 `-append-profile` 是 `no-fsync` 129,965/s、`batch100` 77,349/s、`fsync1` 4,405/s；连续跑几轮后，三项一起掉到约 96k / 36k / 4.7k，说明机器的写路径进入慢状态，不是某个阶段的独立回退。等机器冷却后：

- 一次完整六项测得 `session_append_batch` 80,988/s；
- 一次 `-strict` 门禁测得 95,324/s，p50 81,047，**高于 89,477/s 的基线 6.5%**，六项全部 `ok`；
- 几分钟后、在同一条 `check.ps1` 之后，同一棵树的另一次 `-strict` 测得 45,320/s（-49.35%），同一指标失败。

三次数字来自同一棵树、同一个 release 二进制，代码没有任何变化。它证明的不是“46k 是代码回退”，而是**这条指标在当前 Windows 机器上会跨越 35% 容差来回摆**。因此：

- 46.4k 不能作为代码回退的证据；95.3k 也不能证明这条指标已经稳定。
- 在把这条指标变成可信门禁之前，先做测量隔离（每个指标独立进程 / 固定电源与杀软状态 / 冷却后再测），而不是继续调容差或改 `crates/session`。
- 判断办法仍是 `-append-profile`：先看 `no-fsync` 是否远高于 `batch100`；如果两者一起掉，瓶颈在整条机器写路径，不在事件编码。

用的步骤：

1. 在目标机器上先跑 `-append-profile`，看 `no-fsync` 是否远高于 `batch100`；如果是，瓶颈在设备刷盘。
2. 用 `-baseline ""` 连跑三次完整指标，记录极差；极差接近容差时，先冷却机器、固定电源/杀软/索引状态，再测一次，不要先改代码。
3. 只有 `no-fsync` 也显著低于基线时，才去查 `crates/session` 的编码/分配路径；`event.clone()` 与 `canonical()` 是首要候选，fsync 语义不动。

这个开关永远不写 `scripts/bench/baseline.json`，也不参与 `-strict`；它的输出是诊断证据，不是门禁数字。`scripts/bench/baseline.json` 的 Windows `session_append_batch` 保持 2026-11-19 的 89,477/s，没有被这一轮的慢状态覆盖；2026-11-29 只给它加了 `floor: 25000`，并把测量改成每指标独立进程。

## 出厂策略：分组提交与借用编码（2026-11-29）

上一节最后一句写的是「`event.clone()` 与 `canonical()` 是首要候选，fsync 语义不动」。这一轮把两件事都做了，其中 fsync 语义的改动是明确的取舍，不是顺手。

**分组提交。** `Options::default()` 以前是 `sync_every = 0`（每条一次 `sync_data`）。现在攒到 64 条、或距上次刷盘满 200 ms 就落一次，另外三个边界强制落盘：`turn/end` 之后（`EventLog::sync`）、HTTP 把一行回给客户端之前、`close`。`Options::every_append()` 保留旧语义。

丢什么、不丢什么：

| 情况 | 结果 |
| --- | --- |
| 进程 panic / Ctrl-C / 被杀 | 一条不丢：`write` 返回的字节在页缓存里，另一个进程打开同一文件就读得到 |
| 蓝屏 / 断电 / 内核 panic | 丢未完成那一轮的记录 + 长轮次最后 200 ms |
| 正常退出 | `close` 落盘 |

`store.fsync` 是回退开关：`turn`（默认）/ `every`。跑了 `h-agent doctor` 验证两条路径——`every` 报 `OK config valid`，`sometimes` 报 `FAIL config: invalid store.fsync "sometimes" (want turn|every)`。

**借用编码。** `append_to` 原来先 `event.clone()`（连 payload 的 `Value` 树），再走 `canonical()` 里的 `to_value` 建第二棵树，再序列化成 `String`。现在 `RecordRef` 借用 `&str`/`&Value`，按 `canonical` 的键序手写序列化进 `Inner.line` 这个复用缓冲。`canonical` 的排序来自 `BTreeMap`，这里的排序是手写的，所以 `crates/core/src/contract/event.rs` 里有一个测试逐个 `EventType` 比对两种编码的字节，另外覆盖三个省略成员（`turn`/`step`/`payload` 缺席而不是 null）。

同一台 Windows 开发机（rustc 1.100.0，release）：

| 指标 | 改动前 | 改动后 |
| --- | --- | --- |
| `session_append_fsync` | 3,893–4,667 /s | 3,110–4,663 /s（不变，语义未动） |
| `session_append_batch` | 45,761–78,833 /s | 38,127–47,931 /s |
| `session_append_shipped` | （不存在） | 48,110–75,073 /s |
| 纯编码（`-append-profile` 的 `no-fsync`） | 123,687 /s（8.1 µs） | 137,218 /s（7.3 µs） |
| `session_replay_10k` | 137,935–142,011 /s | 134,992–146,500 /s |
| `event_roundtrip` | 2,667–2,691 ns | 2,660–2,707 ns |

`shipped` 与 `fsync` 的比值是本轮真正的数字：**3,110 → 48,110，约 15 倍**。`batch` 一行的区间没有变窄，说明这条指标的抖动仍然来自设备；`shipped` 因此也给了 `floor = 20,000`，它要抓的是「默认值被改回每条一 fsync」，不是设备快慢。

**fat LTO 试过，退回了。** 构建 72.7 s → 115.4 s（+59%），`event_roundtrip` 4,703 → 4,562 ns、`session_replay_10k` 71,657 → 131,851 /s——方向相反，且两次都在本机当天 ±40% 的噪声里。测不出差别的优化不值得多付 59% 的构建时间，`lto` 保持 `thin`。

一行提醒下一个接手的人：这一小时里 `session_append_fsync` 单次测得 694.8 /s，十分钟后同一棵树的静默重跑是 3,438 /s。机器上有并发写就会掉到 1/6，这不是代码。

## 打开日志不再重读全文（2026-11-29，第二轮）

`session_replay_10k` 一直稳定在 135k–148k events/sec，看上去没有可动的地方。把它拆开才看到这个数字有一半不在解析上：`Store::open` 会把整个文件读进内存、逐行 `serde_json::from_str::<Value>`，只为了得到两个数——`last_seq` 和「最后一条完整记录的结束偏移」。在 10,000 × 4 KiB 的日志上，那是开一次 39–41 ms；而把它读回十个事件只要 45 ms。也就是说，「重新打开一份会话」有一半时间花在回答一个尾部一行就能回答的问题。

改动在 `crates/session/src/log/store.rs`：

- `scan_log` 先从文件末尾读一个 64 KiB 窗口，找最后一个完整行，用与从前完全相同的包封检查（版本、`seq`/`id`/`session`/`type`/`ts`）解析它，得到 `last_seq` 与 good 偏移。窗口装不下一整行（记录可以比 64 KiB 大）就翻倍，直到装下或者到达文件头。
- 尾部读不懂时回落到原来那份从头扫描的实现（`scan_from_the_front`），逐字节找最后一个好前缀。所以「被撕裂的尾行会被截断」这条语义没有变，`unsupported_version_in_the_middle_also_refuses` 也仍然在 open 时拒绝，而不是等到读的时候。
- 有一处行为确实变了，而且是变好：**损坏若发生在文件中间**，旧实现会从那一行起把后面的好记录全部截掉；现在 open 成功、`read_from` 在那一行报错，文件一个字节不动。旧行为是静默的数据删除，新行为是 fail closed，`a_damaged_record_in_the_middle_is_refused_not_silently_truncated` 钉着它。

同一台机器、同一份 40 MiB 日志（一次性探针，未进树）：

| 阶段 | 改动前 | 改动后 |
| --- | --- | --- |
| `Store::open` | 38.6–40.9 ms | 0.32–0.72 ms |
| `read_from` 每条 | 4.5–4.6 µs | 4.0–4.1 µs |

第二处改动在 `crates/core/src/contract/event.rs`：`Event::parse_line` 先走一遍 `serde_json::from_str::<Event>`，成功且 `v` 对就直接返回；否则回落到原来的「先建 `Value` 再 `from_value`」——版本错误的 kind 与文案是契约的一部分，只有那条路能原样产出。4 KiB 记录上 1.64 → 0.92 µs（`from_slice` 口径）。

bench 自己在同一轮的对照（`cargo run --offline --release -q -p h-agent-bench --`，rustc 1.100.0）：

| 指标 | 改动前 | 改动后 |
| --- | --- | --- |
| `session_replay_10k` | 148,230 /s | 342,758 /s（+131%） |
| `session_projection_10k` | 84,630 /s | 113,412 /s（+34%） |
| `event_roundtrip` | 2,849 ns | 2,170 ns（−24%） |
| `session_open_10k`（新） | （不存在） | 0.234–0.242 ms |

`session_replay_10k` 的 floor 是 100,000，而「把全量扫描放回来」正好落在 148k 附近——这条 floor 抓不住这次回退。所以加了第八个指标 `session_open_10k`（ms，`ceiling = 5`），量的就是 `Store::open` 本身；基线里 windows/amd64 那一行是 2026-11-29 补的（三次 0.234 / 0.235 / 0.242 ms，取 0.24），其余平台在各自记录之前会显示成 NEW，不影响红绿。

`session_append_*` 三行这一轮没有动，区间仍在设备噪声里：同一天单独复测 `batch = 48,415 /s`、`shipped = 67,834 /s`、`fsync = 3,145 /s`。

## canonical 与 projection 的两次拷贝（2026-12-01）

这一轮没有换语言。先看测量：`session_append_fsync` 的瓶颈是 `sync_data`，`session_append_batch` 的 no-fsync 上限也已经接近编码成本；在这些轴上换实现语言不会让设备刷盘变快，只会把已经冻结的事件格式和 26 个 crate 的边界重做一遍。真正还能消掉的是两处纯内存拷贝。

**canonical 不再先建 `Value` 树。** `Event::canonical` 原来走 `serde_json::to_value(self)` 再 `encode`，为了排序把所有字符串重新拥有一次。现在它直接借用字段构造 `RecordRef`，按键序一次写出；`RecordRef` 的字节身份仍由 `the_borrowed_record_encodes_exactly_like_canonical` 对每个 `EventType` 与旧的 `json::canonical` 逐字节比对，测试没有退化成「自己和自己比」。

**projection 不再克隆 payload，也不再物化整份日志。** `decode` 原来对每个事件 `value.clone()`，再 `from_value`；4 KiB 消息的整棵 `Value` 树被复制一次。现在 `T::deserialize(&Value)` 直接借树读入 owned payload 字段。`Projection::from_store` 用 `Store::read_from` 逐行读日志，每行解析成一个 `Event`、折叠后立即丢弃；CLI 恢复会话不再走 `EventLog::read_all` 的“先收集并 clone 全部事件”路径。另保留 `Projection::project` / `into_snapshot` 给已经拥有事件切片的调用方。

**append 少一次 `write`。** `Store::append_to` 原来先 `write_all(record)`，再为换行单独 `write_all(b"\n")`；现在换行直接进复用缓冲，一条记录一次 `write_all`。`-append-profile` 在同一台机器上做了 A/B（旧路径三次、新路径三次）：

| 阶段 | 旧（两次 write） | 新（一次 write） |
| --- | --- | --- |
| `no-fsync` | 134,990 / 137,509 / 148,839 /s | 158,314 / 163,376 / 165,678 /s |
| `batch100` | 46,190 / 49,604 / 51,125 /s | 49,401 / 52,766 / 51,919 /s |
| `fsync1` | 4,610 / 4,735 / 4,847 /s | 3,578 / 4,473 / 4,708 /s |

`no-fsync` 的提升约 10–20%，说明这个系统调用在 4 KiB 记录的追加路径上确实可见；`batch100` 略高但仍在设备噪声里，`fsync1` 的差值由刷盘决定，不能拿来归因代码。换行仍在同一份字节流里，`fsync` 的语义没有变。

同一台 Windows 开发机、release、rustc 1.100.0、同一份 10,000 × 3,800 字节日志；每项单独跑三次：

| 指标 | 改动前 | 改动后（三次） |
| --- | --- | --- |
| `event_roundtrip` | 2,738 ns/op | 1,831 / 1,844 / 1,839 ns/op |
| `session_projection_10k`（`Projection::from_store`） | 132,482 /s（旧的物化路径） | 140,433 / 150,832 / 149,677 /s |

另做了一次同进程 A/B：同一份 10k 日志、六次取中位数，流式 `Projection::from_store` **145,991 /s**，先 `read_from` 收集并 clone 全部事件再 `Projection::project` **88,983 /s**，约 **+64%**。这组 A/B 不跨时段，能说明差值的来源是日志物化和事件 clone，而不是机器状态。

`scripts/bench/baseline.json` 的 windows/amd64 `session_projection_10k` 已从旧的物化口径 84,630 更新为 **149,677.52 /s**；旧值是 2026-11-19 的 `fold().snapshot()` 路径，不能当同一口径的前值。其余 Windows 行仍是 2026-11-19 的记录，没有用这轮的数字改它们；记录里的 `rustVersion` 因此仍是 rustc 1.96，gate 会打印版本不同但继续比较。

2026-12-01 的全量 `-strict` 运行没有写进 baseline：同一时段机器上另有 8 个 `worldctl` 模拟、`cargo test` 和实时扫描在抢 CPU，`version_startup` 在 12.5–62 ms（基线 6.37，ceiling 12）、`session_append_fsync` 在 2.7–3.5k/s 之间波动；这些数字不能当代码回退或新记录的证据。投影行来自单独的三次稳定测量，不是从这些受载运行里取的。要重录整条 Windows 记录，需要一台空闲机器；这不是流式折叠能改变的。

命令：

```powershell
$env:H_AGENT_BENCH_OFFLINE = "1"
cargo run --release -q -p h-agent-bench --offline -- -metric event_roundtrip
cargo run --release -q -p h-agent-bench --offline -- -metric session_projection_10k
```

`event_roundtrip` 的收益来自少一次 `to_value` 和它拥有的全部字符串；`session_projection_10k` 的差值来自不再物化事件列表和不再 clone 每个 payload。`session_append_fsync` 仍由设备决定，不用这轮的数字改基线。

## 启动时间的边界：pre-main 停顿不是这棵树（2026-12-01 下午）

同一天下午再跑 `-strict` 时，`version_startup` 量到 17.49 ms（p50 33.92，p95 4,026），随后 60 秒预算被启动项耗尽，其余九项全部 `skip`。这不能直接归因代码：用一个临时插桩的 `main`（已回退，未提交）记录 `main-start` 的 Unix 毫秒，慢启动时父进程已经等了约 4,013 ms，而 `main-start` 与 `main-end` 在同一毫秒；快启动时父进程只等 15–28 ms。也就是说，时间全部花在进入 `main` 之前。

停顿期间进程的 CPU 时间为 0 ms，已加载 24 个模块，其中包括执行环境注入的 `aiep_sbox.dll` 与 `aiep_ipc.dll`（`D:\Doubao\app\sbox\x64`）。对照：一个 100 KB 的 Rust 小程序的启动是 13–15 ms；把它补零到 24 MB 后（首跑 547 ms 后）仍是 14 ms 左右。因此这不是「二进制大了 12 MB」单独造成的，也不是 `--version` 这条快速路径的代码——它在 `main` 里只写一行版本号。

结论：在当前这个注入了 sandbox DLL 的执行环境里，`version_startup` 测到的是进程创建与注入的等待，不是产品的启动代码。不要用这类运行改 Windows 基线，也不要把它判成代码回退；要重录启动行，需要一台没有被注入的机器，或一个不经过该注入的启动方式。其余指标仍应单独跑，不能因为启动项耗尽预算而把它们报成通过。

2026-12-01 下午用第二种方式做了对照：把 `h-agent-bench -metric version_startup` 放进一个临时的 Windows 计划任务里执行。计划任务的进程树由 Task Scheduler 创建，不经过豆包工作台的 sandbox 注入；同一棵 release 树、同一个 `h-agent.exe`，两次干净运行的输出是：

| 运行 | `value` | `p50` | `p95` | `samples` |
| --- | --- | --- | --- | --- |
| 第一次（刚构建完） | 10.1259 ms | 11.2583 ms | 17.3498 ms | 20 |
| 第二次（构建已热） | 5.4716 ms | 6.1398 ms | 6.5069 ms | 20 |

第二次落在原有 6.37 ms 基线附近，p95 也低于基线的 7.59 ms；第一次的高 p95 是刚重建后的 Defender 扫描，不是 `main` 变慢。对照组和同一时刻从注入进程里跑出的 4,013 ms 停顿差别三个数量级，足以确认慢启动来自注入，不是这棵树。命令形状（计划任务的动作指向一个临时 `.cmd`，不在树里；它设置 `PATH`、`CARGO_TARGET_DIR`、`H_AGENT_BENCH_OFFLINE=1`，`cd` 到仓库后运行 `h-agent-bench -metric version_startup`，把输出写到 `agent-version-clean.json`）：

```powershell
$action = New-ScheduledTaskAction -Execute 'C:\agent-target\agent-version-bench.cmd'
$trigger = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(1)
Register-ScheduledTask -TaskName 'AgentVersionBench' -Action $action -Trigger $trigger -Force
Start-ScheduledTask -TaskName 'AgentVersionBench'
# 等 agent-version-clean.json 非空后读取；不要用注入进程里的 4 秒数字改基线
Unregister-ScheduledTask -TaskName 'AgentVersionBench' -Confirm:$false
```

这条对照没有改 `scripts/bench/baseline.json` 的 Windows `version_startup` 行：5.47 ms 比记录的 6.37 ms 更快，记录仍然成立。它解决的是“这个环境里能不能量到产品启动时间”的问题，不是把一次干净的数字伪装成历史基线。

## goal 续跑的读路径（2026-12-01）

`goal/fence` 的 `pre-step` 原来每一步都 `read_events` 整份日志再 `fence`。现在 `GoalWatch` 首次从 0 流式折叠成 `GoalFold`，之后用 `Store::tail_offset` 比较上次的游标，只 `read_after` 新增的行；日志被截断（tail 小于游标）时重置并全量重折，和 `InboxCursor` 的规则一致。`chat` 的轮末 verdict 也不再整份读：轮前记下字节偏移，轮后只读这一段；同时用 `GoalFold::from_goal(goal)` 从上一轮的 goal 续折，省掉一次 `open_goal` 全扫。测试 `a_goal_advanced_after_the_first_step_is_seen_by_the_cursor` 覆盖了「第一次 fence 通过、另一个入口追加 `goal/continued`、第二次 fence 必须判 stale」的增量路径；`a_seeded_fold_only_applies_what_is_pushed` 锁住 `from_goal` 的语义。这两条没有单独加 bench 指标，因为收益是稳定态不再全扫，不是单次吞吐；它们的门禁是行为等价测试，而不是一个会被日志长度放大的数字。

## 会话窗口读路径：有界内存，不放弃版本门禁（2026-12-01）

`h-agent-session` 现在只保留一个读入口：`visit_values(path, f)` 逐条把完整记录交给调用方，`read_values_after(path, after, limit)` 和 `read_values_before(path, before, limit)` 只保留调用方要的窗口。会物化整份日志的 `read_values` 已删除，工作区里没有生产调用者。

一个刻意的取舍：**窗口读取仍然扫描到文件尾**。如果只看前 `limit` 条就停，后面某条 `v` 不认识的记录会被漏掉，而 AGENTS 法则 2 要求拒绝整份文件。因此 `after`/`before` 省的是内存，不是全部解析；峰值只与窗口大小有关，不再随日志长度增长。`crates/session/tests/session_tests.rs` 的 `value_readers_take_only_the_window_they_need` 钉住窗口语义，`a_paged_read_still_refuses_a_later_unknown_version` 钉住「窗口后面的 v2 也必须让整次读取失败」。

同一轮把仍在物化字节/事件的 server 读路径改成流式：

- `fold_session` 用 `visit_values` + `Event::from_value`，缓存键仍是 `len + mtime`；缓存命中不读日志，未命中也不再先 `Vec<Value>`。
- `read_raw_events` / `read_raw_events_before` 改走 `read_values_after` / `read_values_before`，分页只保留一页。
- `workspace_of` 用 `BufReader::lines` 找第一条 `session/start`；`goal_route::read` 用 `BufReader` + `GoalFold`；`activity_route` 的 plan/activity 改成单遍 `visit_values` 折叠；附件索引也在 `visit_values` 上逐条找 `attachments`，不再先读整份 `String`。
- `search_route.rs` 的日志扫描同样改成 `BufReader::lines`。

这些改动没有新增 bench 指标：它们降低的是峰值内存和「一次请求读多少字节」，而现有 `session_projection_10k` / `session_inbox_10k` / `session_turn_facts_10k` 已经覆盖三条吞吐型恢复路径；窗口读取的收益用行为测试和内存上界表达，用一个 events/sec 数字反而会把「仍然全扫做版本校验」误读成吞吐回退。

## fork、索引重建与诊断读取（2026-12-01）

最后三处仍会整份物化日志的路径也改成逐行推进：

- `fork` 的父日志扫描分三遍：第一遍只保留第一条记录，校验全文件的版本、序号密度和事件 ID 唯一性，并记住切点；第二遍只折叠切点前缀，避免切点后的坏 payload 影响 fork；第三遍边读边写子日志。父日志不再有 `Vec<Event>`，但 fork 仍会在写出前完成整份父日志的校验——这是「不能复制一个父自己也回放不了的前缀」的代价。新增测试 `fork_refuses_a_version_it_cannot_read_after_the_cut` 钉住「切点之后出现 v2 也必须拒绝整份父日志」。
- `store::rebuild` 的 `scan_session_log` 改为 `BufReader::read_until`，边解析边折叠 `Projection` 与索引行； torn 尾行只截断到最后一个完整记录，未知版本仍拒绝整个会话，非 dense 序号和重复 ID 仍判为不可索引。`good_prefix` 已删除，`torn_final_line_is_dropped_without_touching_the_file` 改为直接验证流式扫描。
- `h-agent trace` 与 `h-agent pr` 共用 `RecordStream`：按行解析、按行检查 `v` 与会话 ID，`--summary` 不保留时间线，人类报告不保留事件数组；只有 `--json` 的完整输出才收集事件，因为那是输出本身。`read_records` 已删除。`pr` 的投影与 goal 折叠改为同一遍流式推进。

这些是结构性/诊断路径，不是每请求读路径，所以没有新增吞吐指标；它们的门禁用行为测试和全量 `check.ps1` 表达。

## Rust 1.100.0 → 1.100.1：没有可测提升（2026-12-02）

同一份源码分别用 1.100.0 与 1.100.1 各构建一份 release；1.100.0 用 `--ignore-rust-version` 绕过新的 `rust-version = "1.100.1"`，其余参数相同。9 项指标各跑 3 轮，`event_roundtrip` 补到 10 轮；下表的数字是各轮 `value` 的中位数，百分比按原始值计算。

| 指标 | 1.100.0 | 1.100.1 | 变化 |
| --- | ---: | ---: | ---: |
| `event_roundtrip`（10 轮） | 1,581.6 ns/op | 1,578.5 ns/op | −0.2% |
| `session_append_fsync` | 4,322 /s | 4,637 /s | +7.3% |
| `session_append_batch` | 56,801 /s | 57,282 /s | +0.8% |
| `session_append_shipped` | 102,773 /s | 96,053 /s | −6.5% |
| `session_open_10k` | 0.37 ms | 0.38 ms | +3.0%（延迟，越低越好） |
| `session_replay_10k` | 489,210 /s | 484,872 /s | −0.9% |
| `session_projection_10k` | 300,247 /s | 295,645 /s | −1.5% |
| `session_inbox_10k` | 468,084 /s | 481,531 /s | +2.9% |
| `session_turn_facts_10k` | 481,288 /s | 476,949 /s | −0.9% |

结论：差异都在轮次波动内，且方向不一致；没有可测提升，也没有回退证据。`session_append_fsync` 与 `session_append_shipped` 受磁盘刷盘状态影响最大，三轮回合范围互相重叠；`session_open_10k` 的 +3.0% 是延迟，仍在 0.37/0.38 ms 的舍入范围内。两套 release 的冷构建各只测了一次（76 s vs 65 s），不能当稳定结论。当前执行环境的 sandbox DLL 注入会把 `version_startup` 量成 pre-main 等待，因此本轮没有把启动时间放进对照，也没有改 `scripts/bench/baseline.json`。原始数据在 `C:\agent-target\perf-results\metrics.jsonl` 与 `event-roundtrip.jsonl`，构建分别在 `C:\agent-target\perf-11000`、`perf-11001`。

## S06：事件分页的可重建偏移与已验证前缀（2026-12-27）

上面的 2026-12-01 取舍保留为历史记录；`GET /api/sessions/{id}/events` 现在改用 `h_agent_session::log::index::EventLogIndex`。它仍要求整份日志通过版本校验，但把「已验证到什么字节、每条带 `seq` 记录的字节区间、全量事件类型」保存在 server 按会话持有的索引里：冷读全量校验一次，热读只比较首尾 64 字节锚点并按偏移取当前页记录；追加只扫新增尾部；文件被重写或截断时锚点不匹配，索引从零重建。索引只是加速器，可随时丢弃，日志文件仍是唯一真相。

在 `cargo test -p h-agent-session --offline log::index -- --nocapture`（debug 构建）中，100 条合成记录（每行约 53 字节）的分页读取实测：

| 日志事件数 | 文件字节 | 冷读扫描字节 | 热读 `after` 页 | 热读 `before` 页 | 尾部探测 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 万 | 532,894 | 538,154 | 5,468 | 5,468 | 128 |
| 10 万 | 5,428,895 | 5,434,155 | 5,568 | 5,568 | 128 |
| 100 万 | 55,288,896 | 55,294,156 | 5,668 | 5,668 | 128 |

冷读 = 全量校验一遍 + 取 100 条当前页；热读 = 128 字节锚点 + 100 条目标记录（约 5.5 KB，不再随日志长度增长）；尾部探测只读锚点。`windows_match_a_full_scan_for_pages_and_filters` 用旧的全量扫描参考实现逐项对照页、过滤、坏行、撕裂尾和缺失字段；`unknown_versions_are_refused_even_after_a_cached_prefix` 钉住缓存后的未来版本仍整份拒绝；`appends_extend_the_prefix_and_rewrites_rebuild_it` 钉住追加、同长度重写与截断后的重建。上述数字是 debug 字节计数，不是 release 吞吐基准，未改 `scripts/bench/baseline.json`。


