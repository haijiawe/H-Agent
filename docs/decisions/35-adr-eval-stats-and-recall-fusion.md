# 35 eval 统计口径与记忆召回融合：Wilson 区间、抖动单列、RRF（ADR）

**状态：已接受（2026-12-20）。**

《H-Agent算法适用性研究》把“算法对项目有没有帮助”分成了两路：一路是推理时不需要
大模型的确定性小算法，一路是产品管理的量化公式。结论是只做前一类里能被复算、能被
测试、没有新依赖的三件事，其中两件落在内核里（第三件 RICE 排序是一次性桌面工作，
不进代码）：

- eval 报告只写 `23/24`，`9/9` 和 `8/9` 看起来差很多，但在 9 张卡的样本上不是
  证据；`--gate` 又把 `--repeat` 的任意一次失败当成回归，路线图里 G6 的 `2/3`
  正是这样被误判的。
- 记忆 `recall` 配了 `memory.embedding` 后用纯余弦排序，语义近但关键词精确的条目
  会被挤下去；没配时只有词法。两路的分数（余弦相似度、词法打分）不可比，直接相加
  是拍脑袋。

## 1. 决定

- **Wilson 95% 区间进报告。** `crates/cli/src/eval/generaleval/stats.rs` 用
  `z = 1.96` 的 Wilson 得分区间，`passed = 0` 或 `total = 0` 时夹到 `[0, 1]`；
  `--general --live` / `--kernel --live` 的报告 JSON 新增 `stats` 对象：
  `passed`、`total`、`rate`、`wilson95Low`、`wilson95High`、`stableCards`、
  `flakyCards`（`{id, passed, total}`）。人读输出在汇总后固定多一行
  `pass rate: 23/24 (95.8%), Wilson 95% CI [79.8%, 99.3%]`；`--brief` 的
  `index.md` 同步记 `Pass rate` 行与 `Flaky cards` 行。区间只描述这一次运行，
  不是跨运行的置信承诺（同一模型同一套卡的重复运行仍有相关性）。
- **抖动卡单列，不混进失败。** 一张卡在 `--repeat` 下通过了一部分尝试但不是全部，
  `0 < passed < total`，记入 `stats.flakyCards` 并在人读输出打印
  `flaky cards: G6 2/3`。它仍是一个 `FAIL` 尝试行（该次尝试确实失败），但不再被
  `--gate` 当成回归。
- **门禁按稳定程度判回归。** `CardStability`：`passed == total` 为稳定，
  `passed * 2 >= total` 且未全过为抖动，其余（含 0 次通过）为失败。只有“通过率低于
  baseline **且** 当前是失败状态”才算回归，`failed = true`、退出码 `1`；低
  baseline 但仍通过了一半及以上尝试的卡进 `gate.jitter`，人读输出打印
  `  - jitter (not gated): G6 2/3 vs baseline 1/1`，不影响退出码。`--repeat 1` 时
  每张卡只有一次尝试，通过翻成失败仍是硬回归，语义不变。`gate` 对象的字段变为
  `failed`、`regressions`、`jitter`（后两者同形）。
- **记忆召回用 RRF 融合。** 配了 `memory.embedding` 时 `from_config` 返回
  `HybridRetriever`（`label` 为 `hybrid-rrf`）：先取 embedding 余弦排序，再取本地
  词法排序，每路按名次给 `1 / (60 + rank)` 分，两路求和后乘 `1 + 0.05 × 归一化 seq`
  （新条目最多 +5%）。`k = 60`、`0.05` 是命名常量 `RRF_K`、`RECENCY_BOOST`，都是
  可调产品参数而非真理；两路都靠前的事实胜过只在一路排第一的事实。embedding 请求
  失败仍是 `Err`，由 `memory` 工具回退纯词法并写 `lexical-fallback` 与原因；系统
  提示的自动记忆注入仍只走词法。未配 `memory.embedding` 时行为不变（`lexical`）。
- **不做的事。** 不加统计或线性代数依赖（Wilson 与 RRF 都是十几行纯算术）；不做
  RL 微调、遗传式 prompt 演化、ToT/MCTS、向量库、学习式上下文压缩；不改词法打分
  公式与 `memory.embedding` 的配置形状；不改 baseline 文件格式（`baseline` 对象
  形状不变）。

## 2. 影响面与兼容性

- 代码：`crates/cli/src/eval/generaleval/{stats.rs,types.rs,report.rs,live.rs,mod.rs}`
  （新增 `stats.rs`）、`crates/cli/src/memory/memory_retriever.rs`。
- 契约与文档：`docs/contracts/cli.md` 与 `cli.zh.md` 的 eval 段（人读样例、
  `stats`/`gate.jitter`、brief 索引、`--gate` 规则）、`docs/manual/overview.md`
  的 `memory.embedding` 条、`docs/planning/agent-gaps.md` 的记忆召回行。
- 测试：`stats.rs` 的 Wilson 已知值与边界、`CardStability` 分档、`pass_stats`
  抖动列表；`generaleval/tests.rs` 的单次翻转仍失败、`2/3` 对 `1/1` 进 jitter 不
  失败、`1/3` 失败、`3/3 → 1/3` 失败、持平或更好无报告；`memory_retriever.rs`
  的 RRF 共识优先、新近加权换序、本地 mock embedding 的 `hybrid-rrf` 端到端与
  断连回退。
- 行为变化：live 报告 JSON 多 `stats` 键、`gate` 多 `jitter` 键，旧报告仍可读；
  人读输出多 `pass rate:`（以及有抖动时的 `flaky cards:`）行；`gate` 对“多数尝试
  通过”的卡不再判失败而改为 jitter 提示。回滚点是提交本身，没有数据迁移。