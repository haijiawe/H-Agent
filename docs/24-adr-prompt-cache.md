# ADR-0009 —— 前缀缓存是「不变量」，不是开关

- **状态：** 2026-12-03 **W1–W9 已实现**（W1/W2/W3/W4/W5/W6 接线到 `[cache]` 配置段与 `chat`/`web` 两个入口；W7 把解析后的策略写进 `request/context`，`trace` 读日志而不是自己重算；W8 的界面徽标已验收；W9 的并发冷启动闸门只对声明了 `staticPrefix` 的线路启用），各有回归测试，并有两条进程内的端到端用例（假 provider）；`agent-evolution cache probe` 已在一条真实线路上跑出结果（`ttl >= 35m`，见 §5.1 实测记录）；显式 `cache_control` 已接到 Messages wire（2026-11-30，§5.1）；续热的调度仍未做。
- **决策人：** 用户：2026-11-29 读完一份第三方 DSH 插件的缓存实现后，要求把其中可迁移的部分落成本树的判断，而不是照抄那套机器。
- **关联：** [ADR-0002](08-rust-port.md) 的 crate 边界；[22 PTY](22-adr-agent-pty.md) 的「没有就说不支持」；[21 其他 agent](21-other-agents.md) 的「每种只借一件事」。

## 1. 决定

前缀缓存不是「开一个配置项」，而是一条要一直守住的不变量：**在同一个会话里，相邻两次请求的字节前缀必须尽量不变；任何一次改变都要被记账，而不是悄悄发生。** 四句话：

1. **能力先声明。** 每条 provider 线路声明它有没有缓存、是自动还是显式、寿命多长、作用域是全局还是按账号。没有声明 = 不支持，不猜。
2. **漂移要可读。** 决定前缀的那几个量（系统提示指纹、工具表）已经在 `request/context` 事件里，但没有任何东西比较相邻两步。加一个读者，不要加一个新概念。
3. **改历史需要许可。** 「重写历史里的工具结果」在自动前缀缓存线路上是负收益：它省下的是本来按缓存读价（约 0.1 倍）计费的旧前缀，作废的却是要按全价（写入 1.25–2 倍）重建的那一段。这类操作必须先问线路策略。
4. **命中率是一等指标，缺了就写 unknown。** 绝对 token 已经记了，但没有人看比率；比率缺失时显示 `unknown`，不要用 0 冒充。

## 2. 本树现在有什么

这一节全部按源码核对过，不是印象：

| 已经有的 | 在哪 |
| --- | --- |
| `Usage` 已带 `cache_read_tokens`、`cache_write_tokens`、`uncached_input_tokens`，且注释写清了「OpenAI 的 input 含命中、Messages API 不含」这个分歧 | `crates/llm/src/contract/contract.rs` |
| 三种上游字段都解析：`prompt_cache_hit_tokens`、`cache_read_input_tokens`、`prompt_tokens_details.cached_tokens` | `crates/llm/src/providers/sse.rs` |
| 历史 = system 在前 + 按 seq 顺序投影；计划模式的 brief 追加在**尾部**，不插进前缀 | `crates/agent/src/context/history.rs`、`crates/agent/src/loop/agent.rs` |
| `request/context` 每步记录 `systemFingerprint`、`systemBytes`、`messages`、`tools`、`temperature`、`maxTokens`、`stop`；2026-11-29 起另加 `toolsFingerprint`（整张工具表的摘要，见 W5） | `crates/agent/src/context/payload.rs` |
| `agent-evolution trace` 汇总 `cacheRead` / `cacheWrite` / `uncachedInput` | `crates/cli/src/chat/tracecmd.rs` |
| Web 的回合尾巴显示 `cacheReadTokens` | `web/src/components/transcript/ChatTurnTail.tsx` |
| 有一个**未接线**的纯计划 `prune_tool_outputs`，只在测试里被调用 | `crates/context/src/prune/mod.rs` |

缺的四样，正好对应第 3 节的工作项：没有能力声明、没有漂移判据、没有命中率、没有「改历史」的许可闸门。

## 3. 三个真实存在的漂移源

不是假想。这三个都在当前代码里：

1. **计划模式收窄工具表。** `crates/agent/src/loop/agent.rs` 在 plan 时执行 `specs.retain(|spec| plan_allows(&spec.name))`。工具表变一次，`request/context` 的 `tools` 数就变一次——这是一次真实的、必然发生的前缀断裂，而现在没有任何地方记这笔账。它是产品行为，不是 bug；但它有价格。
2. **hook 改写。** `pre-step` 与 `request` 两个缝可以改消息列表与工具描述。改写是瞬时的（不进历史），但发出去的字节变了，前缀就断了。这是设计意图，同样需要可见。**2026-11-29 起可见**：`request/context` 的两个摘要都在两个缝之后计算，所以改写系统块或工具描述会记成一次 break（W6/W5）。
3. **压缩把 summary 作为 system 消息插进历史中间。** `crates/agent/src/context/history.rs` 的 `MESSAGE_SUMMARY => out.push(Message::system(...))`。压缩本身是一次性重建（不可避免），但它在日志里现在没有「我刚刚让后面每一步多付了一次全价」的痕迹。

## 4. 工作项

### W1 —— 缓存能力表（先声明，再启用）

- **改动面：** `agent-evolution-llm` 新增 `crates/llm/src/contract/cache.rs`，导出 `CachePolicy { mode, scope, ttl_ms, static_prefix, allows_history_rewrite }`；`mode ∈ {Automatic, Explicit, Unknown}`，`scope ∈ {Shared, Account, Unknown}`。键是**操作者配置的那个 authority**（`api.openai.com`、`api.openai.com:443`、`https://api.deepseek.com/v1` 都归一到主机名），因为 harness 对一个 provider 真正知道的只有它连的那个地址。未知一律 `Unknown` + `allows_history_rewrite = false`。
- **判据：** 「有 cache read 计数」不构成「支持缓存」的证据——第三方那份实现的原话是「一个 cache read 计数器并不证明这条线路支持 cache key、账号亲和或续热流量」。本树同样只认显式声明。
- **验收：** `cargo test -p agent-evolution-llm --offline` 新增四例（未登记主机 → `Unknown` 且不许改历史；同名主机的大小写/端口/URL 拼法归一到同一行；所有声明了 `static_prefix` 的线路一律 `allows_history_rewrite = false`；空串与垃圾输入 → `Unknown`）。`cargo run -q -p archcheck --offline` 仍绿（不新增依赖）。
- **成本：** 小。一张二十行的表加三个枚举。
- **已交付（2026-11-29）。** 表里只有两行，都是厂商文档明确写了「自动前缀缓存」的线路：`api.openai.com`（自动、共享、无公开 TTL）与 `api.deepseek.com`（自动、作用域未声明、无公开 TTL）。`ttl_ms` 留 `None` 是刻意的——厂商只说「通常 5–10 分钟，最长一小时」，把区间中点写成数字就是把猜测伪装成事实。消费者是 `agent-evolution trace`：它从 `request/context` 的 `provider` 取 authority，打印 `cache policy <mode>/<scope> (<host>); history rewrite <allowed|not allowed>`。

### W2 —— 漂移检测（先做这个，它不需要任何新概念）

- **改动面：** 一个只读读者，消费已有的 `request/context` 与 `llm/call` 事件；输出进 `agent-evolution trace`：
  `prefix: 3 breaks (first at turn 2 step 7: tools +present)`
- **判据表：**

  | 观察 | 判定 |
  | --- | --- |
  | `systemFingerprint` 与上一步不同 | break |
  | `tools` 的**名字列表**与上一步不同（增、删、换位） | break，原因写明 `+x -y` |
  | 名字全同但 `toolsFingerprint` 不同 | break，原因 `tools edited`（W5；任一侧缺该成员则不判定） |
  | `messages` 数增加 | 正常（尾部追加） |
  | `messages` 数减少 | compaction，单列，不算 break |

- **已知盲区（必须写进输出文档，不许含糊）：** 原先是两条。工具描述那条由 W5 关掉；系统块那条由 W6 关掉。**仍然剩下一条**：hook 改写的是历史中段某条消息的正文（不是 system 块、不是工具表）时，`messages` 数量不变、两个摘要也不变，本读者看不见——要看见它需要按步对消息列表做一份前缀摘要，代价是每步 O(上下文)，不在本轮范围内。
- **验收：** `crates/cli/tests` 一个 fixture 会话，断言三件事：两次同指纹 + 同工具表 → 不计数；一次工具增删 → 1 break 且原因带名字；`messages` 变少 → 记 compaction 而非 break。
- **成本：** 小到中。这是四件里唯一「只读既有数据」的一件，建议先做。
- **已交付（2026-11-29）。** 比较发生在 `llm/call`：`request/context` 只把 `systemFingerprint` 与 `provider` 暂存，等同一请求的 `llm/call` 到达后合成一条记录，**一个请求只比较一次**。结果进 `Summary.prefix`；人类输出多一行 `prefix N breaks (first turn T step S: 原因)  compaction M  requests K`，JSON 是 `summary.prefix`。没有 `llm/call` 时打印 `prefix unknown (no llm/call records; drift not measured)`，不打印三个像「没有漂移」的 0。测试：`crates/cli/tests/cli.rs` 的 `trace_counts_prefix_breaks_and_the_cache_hit_ratio` 与 `trace_says_unknown_instead_of_zero_when_nothing_was_measured`。

### W3 —— 「改历史」的许可闸门

- **改动面：** `agent-evolution-context` 的 `prune_tool_outputs` 保持纯函数不变；在它的**调用点**加一道判断：线路 `allows_history_rewrite == false` 时不许调用。压缩（`agent-evolution-session`）不拦，但要在 trace 里单列一行「compaction 让后续 N 步按全价重建」。
- **为什么必须现在写：** `prune_tool_outputs` 目前**没有调用方**，只在测试里出现。这是最好的时机——闸门先于接线，比接线之后再补便宜一个数量级。第三方实现的实测数字：838k token 的会话，一次修剪省下约 418k token 上下文，却要按全价重建约 414k token 的前缀（该数字来自那份实现的注释，不是本树实测，引用时注明）。
- **验收：** `cargo test -p agent-evolution-context --offline` 新增一例「策略不允许时不产出 trim」；agent 级一例证明压缩后 trace 多一行。
- **成本：** 小。
- **已交付（2026-11-29，循环层；2026-12-13 修订为持久表面替换）。** 调用点选在 `Agent::run_adopted` 在写 `turn/start`/`user/message` 之后、任何 history builder 之前，而不是 `agent-evolution-context` 里：`prune_snapshot` 在**快照**上就地缩短旧的工具结果，然后才交给 history builder。这样五个包装函数（`to_llm_messages*`）的签名一个都不用动，hook、压缩、trace 看到的是同一份历史。原始 `tool/result` 的字节不改；替换另写一条 `compaction/prune`（指名 seq、callId、替换文本与前后字节数），所以重放与那次请求看到的历史一致。它不写 `context/compressed`（那是持久压缩，语义不同），既有 `request/context` 的三个成员（`pruned`/`prunedBytes`/`pruneBlocked`），也有新的 `compaction/prune` 行。
- **闸门的两面都在测试里：** `a_line_that_forbids_rewrites_reports_the_prune_as_blocked`（策略不允许 → 每行 `pruneBlocked: true`、`pruned` 缺席、历史原样发出、没有 `compaction/prune`）与 `a_trimmed_result_reaches_the_wire_and_its_prune_is_on_the_log`（允许 → 第二回合的线路上是缩短的结果、日志里仍是 400 字节原文、`compaction/prune` 指名同一条结果与替换文本、行报告 1 条与 >300 字节）。另有一条实现细节：**不省字节的修剪不施加**（标记本身有开销，短结果会越修越长），所以 `prunedBytes` 至少为 1。
- **接线（同一轮补上）：** `Config` 新增 `cache` 段（`CacheConfig` / `CacheProviderConfig` / `PruneConfig`，JSON 是 camelCase，默认 `enabled:false`），校验在 `validate()` 里：host 不许空、`mode`/`scope` 只接受文档里的拼写、同一 host 不许声明两次、`maxOutputBytes` 为 0 且启用时报错——**拼错要在这里失败，不能悄悄退回 `unknown` 把闸门关掉**。`crates/cli/src/eval/cachewire.rs` 把段落解析成 `CachePolicy` 与 `PruneOptions`：一条声明**替换**该 host 的内置行（不是合并，合并会让操作者没写过的字段悄悄继承一个他没看见的值），未声明的 host 继续走内置表。`chat.rs` 与 `web.rs` 两个生产入口在设好 `provider_name` 之后各调一次 `cachewire::apply`——两个面必须给同一个答案，否则配置在其中一个面上就是谎话。`evalcmd.rs` 是脚本化评测台，不读配置，未接。

### W4 —— 命中率（与 W2 同批）

- **改动面：** `agent-evolution trace` 的 tokens 行尾追加 `hit=`，不另起一行重复 read/write：
  `tokens input=... output=... cacheRead=20480 cacheWrite=1024 uncachedInput=3072 hit=0.87`
- **公式：** `read / (read + uncached)`；`uncachedInputTokens` 缺失时输出 `hit=unknown`。不许用 `input_tokens` 当分母——两家 API 对它的定义不同，`Usage` 的注释已经写清了这一点。
- **验收：** 一个 fixture 日志，两种输入（有 `uncachedInputTokens` / 没有），断言两行输出。
- **成本：** 小。
- **已交付（2026-11-29）。** `Tokens` 加了 `uncached_seen`（`#[serde(skip)]`，只用来区分「上报了 0」和「没上报」）与 `hit: Option<f64>`（`skip_serializing_if = "Option::is_none"`）。比率在求和之后算一次，不对每份报告求平均——后者会让一行的小报告和 20 万 token 的报告等权。JSON 落在 `summary.tokens.hit`。

### W5 —— 工具表指纹（补 W2 的第二个盲区）

- **为什么要有：** W2 原来只比工具**名字**。于是最便宜的一种漂移完全看不见：有人改了某个工具的描述（技能包从磁盘加载描述，改一行字就够了），名字一个没变，缓存前缀却整段作废。名字列表证明不了「表没变」，它只证明「表的成员没变」。
- **改动面：** `agent-evolution-llm` 的 `cache.rs` 加 `tools_fingerprint(&[ToolSpec]) -> String`：按请求顺序把每个规格的 `name`、`description`、规范序列化后的 `schema` 串起来，最后走 `agent_evolution_core::fingerprint`（与系统提示同一族摘要）。schema 走 `agent_evolution_core::canonical`，所以只是键序不同的同一份 schema 不会假报变更。
- **落点：** `request/context` 新增可选成员 `toolsFingerprint`（无工具时缺席，旧日志里也缺席）；`agent-evolution trace` 在「名字相同」时比较两份摘要，不同则记一次 break，原因写 `tools edited`，**任一侧缺摘要就不判定**——缺席是「没记录」，不是「没变」。
- **契约：** `docs/contracts/events-v1.md` §4.0.9 与目录表同步加了这个成员（`zh` 译文同改）。这是**可加的**成员：法则 2 允许新成员，读者不得强制，旧日志照旧可读。
- **验收：** `agent-evolution-llm` 四例（改描述 → 指纹变而名字不变；schema 键序不同 → 指纹相同；换序 → 指纹不同；空表 → 仍然是 16 位摘要）；`agent-evolution-cli` 一例（名字相同、摘要从 `t1` 变 `t2` → 1 次 break 且原因为 `tools edited`，随后一行缺摘要 → 不新增 break）。
- **成本：** 小。一次每步几十 KB 的哈希，量级是微秒。
- **已交付（2026-11-29）。** 同时更新了 `crates/agent/tests/golden/two_step_turn.json`——这份 golden 是逐字节比对，`request/context` 多一个成员就必须显式改它；这是契约变更的可见成本，不是为了让测试变绿而改。测试：`crates/llm/src/contract/cache.rs` 的四个新例、`crates/cli/tests/cli.rs` 的 `trace_sees_an_edited_tool_description_and_stays_silent_when_it_cannot`。

### W6 —— 发送前的系统指纹

- **为什么：** `systemFingerprint` 原来在 `Agent::new` 里按 `opt.system` 算一次，而两个 hook 缝（`pre-step`、`request`）是在历史建好之后才改消息的。于是 hook 换掉系统块时，`request/context` 仍报旧摘要，漂移计数看不见——就是 W2 自己写下的「hook 层盲区」。
- **改动面：** `request/context` 的 `systemBytes` / `systemFingerprint` 改为读 `req.messages.first()`（`Role::System`）的实际内容；请求没有前导 system 块时报 `0` 与空输入的摘要。`session/start` 与 `session/system` 继续用配置时的指纹。
- **语义收紧（要写进契约）：** 这两个成员描述的是**发出去的字节**，不是配置的提示词。两行不一致时，读者应当先看 `session/system`（配置），再看 `request/context`（实发）。
- **验收：** `crates/agent/tests/agent.rs` 的 `a_hook_rewritten_system_moves_the_context_digest_but_not_the_session_one`：一个 `pre-step` hook 把系统块换成 `you are a redacted assistant`，断言 `request/context` 的字节数与摘要都对应新块，且不等于按 `SYSTEM` 算出的摘要。
- **成本：** 每步一次系统块哈希（几 KB），微秒级。
- **已交付（2026-11-29）。** `toolsFingerprint` 在同一位置计算，所以两个缝对工具描述的改写也在覆盖范围内。

## 5. 非目标

- **不做账号池与缓存亲和。** 那是「同一线路多个账号各有一份缓存」的问题；本树是一个 provider 一个凭据，没有可亲和的池。
- **不做续热 / keepalive。** 它需要一条实测出来的 TTL（第三方那份是 25 分钟：25 分钟 3/3 全热、30 分钟 1/3、35 分钟 0/3），而本树没有任何真实线路的 TTL 测量。没有测量就做续热，等于按猜出来的寿命花钱。
- **原不做、现已做：显式 `cache_control` 断点。** 当时的理由是 provider 只有 OpenAI Chat Completions 一条 wire（`crates/llm/src/providers/openai.rs`），显式断点是 Messages 语义；2026-11-30 Messages wire 进来后，这条按 §5.1 交付，见那一行。
- **不做工具结果的「预览 + 引用」预算。** 那是产品层的上下文治理，属于另一个决定；本文只关心「前缀别断」。
- **不照抄那份实现的 27 条线路、688 KB changelog、duck typing 的跨代兼容。** 那些是为「一个插件要同时活在四个 harness 代际上」付的代价；本树是 harness 本身，不需要。

### 5.1 已从本清单取出、按顺序推进（2026-11-29 用户指示）

这三条原先是「不做」，用户要求「把他们做了」。它们的规模差一个数量级，所以分开交付，不捆成一批：

| 项 | 真实前置条件 | 规模 | 状态 |
| --- | --- | --- | --- |
| W3 的接线 | `[cache]` 配置段（每 host 覆盖 + `prune` 参数）+ `chat.rs`、`web.rs` 两个入口（`evalcmd.rs` 是评测台，不读配置，不接） | 小到中 | 已交付 |
| 续热 keepalive | 每条线路一条**实测** TTL + 常驻宿主的空闲计时器 + 一次真实的续热请求 | 中 | **TTL 已量出下界**：`agent-evolution cache probe` 在 deepseek-v4.1-flash 上 25/30/35m 全热（`ttl >= 35m`，上界未测）；空闲计时器与续热请求未做 |
| 显式 `cache_control` | 一条新的 provider wire（Messages API 语义），`crates/llm` 新增客户端与 SSE 事件映射，`Client::Options` 携带策略 | 大（跨 crate） | **已交付（2026-11-30）**：Messages wire 已在 `crates/llm/src/providers/anthropic.rs`；`CachePolicy.mode = explicit` 时在 system、最后一个工具、最后一条消息的最后一个内容块各打一个 `ephemeral` 断点，最多三个。Anthropic 的 `api.anthropic.com` 有内置显式声明；MiniMax 等尚未实测的 Messages 线路保持 `unknown`，不发断点 |

顺序的理由：接线让已经写好的闸门可用；续热要先把 TTL 量出来（它还会真实花 token）；显式断点必须等 wire 存在，否则抽象的是空气。

**关于 `agent-evolution cache probe`（2026-11-29 交付）。** 它是续热的**前置**，不是一个附赠的好用命令：没有实测寿命就做续热，等于按猜出来的数字花钱。做法是把「量」这件事本身做成可复现的一步——同一个固定前缀（`run <id>` 打头，保证本轮基线一定写入而不是撞上别的运行）、按 `--wait` 的绝对偏移重发、用 `cacheReadTokens > 0` 判暖，最后只输出一个**括号**（`ttl between 25m and 35m`）而不是一个中点：括号是测量，中点是穿了衣服的猜测。核心是纯函数（`parse_marks`/`bracket`/`render_verdict`），七条单测覆盖「基线不算暖」「一直暖只给下界」「第一次复查就冷说明窗口太宽」「标记必须递增」；`--yes` 之前它只打印计划并退出 2，避免误花。

**实测记录（2026-11-29，本机）。** 线路：本机 `magpie` 网关（`http://127.0.0.1:3425/v1`）转 `auto/deepseek-v4.1-flash`。

```powershell
$env:AGENT_EVOLUTION_BASE_URL='http://127.0.0.1:3425/v1'; $env:AGENT_EVOLUTION_API_KEY='magpie'
agent-evolution cache probe --model auto/deepseek-v4.1-flash --yes
```

```
probe 0m    input=2623 cacheRead=0    cacheWrite=0 uncached=2623  cold (write)
probe 25m   input=2623 cacheRead=2432 cacheWrite=0 uncached=191   hot (0.93)
probe 30m   input=2623 cacheRead=2432 cacheWrite=0 uncached=191   hot (0.93)
probe 35m   input=2623 cacheRead=2432 cacheWrite=0 uncached=191   hot (0.93)
still warm at the last mark: ttl >= 35m (the marks stop before the entry did)
```

- **它证明了什么：** `send_once` 的真实往返可用；`sse.rs` 把 `prompt_cache_hit_tokens` 正确映射成 `cacheReadTokens`（2432/2623）；基线确实是写入、后续确实是命中；命中在 35 分钟尺度上没有衰减。
- **它没证明什么：** 上界。35 分钟是窗口的最后一个标记，不是这条线路的寿命。这份证据**不支持**把续热周期定成 25–35 分钟——按它设，只是每半小时买一次可能本来就不需要的热度。要封顶得用 `--wait 2h,6h,24h` 再量一次，代价是每次都要重发整个前缀。
- **它测的不是 Kimi。** 那组 25/30/35 的数字来自第三方对 Kimi coding 线路的观察；本机能连通的只有这一条。**TTL 是线路属性，不是缓存的属性**，两家的数字不能互借。
- **`cacheWrite=0` 是这条线路的报账方式，不是丢了数据。** DeepSeek 用 `prompt_cache_hit_tokens`/`prompt_cache_miss_tokens`，OpenAI 用 `cached_tokens`，都没有「写入 token」这一项；`cacheWriteTokens` 只在 Messages API 的显式断点下才有意义；那条 wire 已在 2026-11-30 接上（§5.1），但本机的 probe 仍只跑过 DeepSeek。
- **一个接线层面的坑：** 走网关时 `host_key()` 看到的是 `127.0.0.1`，不在内置能力表里，按 `policy_for` 的规则会落到 `unknown/unknown`。要让它显示 automatic/shared，得在 `[cache] providers` 里显式声明这个 host——这正是配置段存在的理由，不是 bug。

### 5.2 W7 与端到端测试台

**W7：策略必须随请求入日志（2026-11-29，被一条端到端用例逼出来的）。** 写第一条端到端用例时发现，`trace` 的 `cache policy` 行是**自己按 `policy_for(provider)` 重算**的，根本没读 `[cache]` 声明——所以一个操作者声明了 `automatic/shared` 的网关，在 `chat` 里确实按声明的策略跑了，`trace` 却仍打印 `unknown/unknown`。这不是显示瑕疵，是两条法则的冲突：日志里的字节，在一台没装那份 `config.json` 的机器上会改变含义。修法是让写入方负责——`request/context` 多三个成员 `cacheMode`/`cacheScope`/`cacheRewrite`（值就是循环真正用的那份 `CachePolicy`），`trace` 优先读它们，只有在读一份本成员出现之前写下的旧日志时才回落到自己的表。`CacheMode`/`CacheScope` 各加一个 `label()`，让配置、日志与输出共用同一套拼写。

**端到端测试台：一个假 provider，不碰网络。** 在 `crates/cli/tests/cli.rs` 里加了一个进程内的 `FakeLlm`：`TcpListener` 绑定 `127.0.0.1:0`，解析 `POST /v1/chat/completions` 的请求体，回一条文本 delta、一个 `finish_reason: stop`、一个 `usage` 块（第一次 `prompt_cache_hit_tokens: 0`，之后 `90`），再 `[DONE]`。它让三条用例第一次真正走完「请求字节 → usage → `llm/call` → `agent-evolution trace`」：

- 两轮 `agent-evolution chat --resume`：`trace` 必须报 `cacheRead=90`、`uncachedInput=110`、`hit=0.45`、`prefix 0 breaks`，且未声明时策略是 `unknown/unknown`。
- 一份声明了 `automatic`/`shared` 的 `config.json`：`trace` 必须报 `automatic/shared`——这条用例在修 W7 之前是红的，它就是那个发现的证据。
- 一份声明了「允许改历史」并打开 `prune`（`keepRecent=0`、`maxOutputBytes=128`）的 `config.json`：假 provider 先回一个 `fs_read` 工具调用，`fs_read` 真读 `crates/cli/tests/cli.rs`（几十 KB），第二轮请求时 `trace` 必须报 `prune 1 requests trimmed 1 results`，策略行必须写 `history rewrite allowed`，且不得出现 `prune blocked`。这是 W3「允许裁剪」分支第一次被端到端触发——在此之前它只在 `agent-evolution-agent` 的单元里被构造过。
- 第四条把 `agent-evolution web` 真的起起来：`Command` 起 `agent-evolution web --addr 127.0.0.1:<port> --no-browser`，从数据目录读 `token`，`POST /api/sessions` 建会话、`POST /api/sessions/{id}/messages` 排一条消息（带 `Idempotency-Key` 与 `Origin`），等日志里出现 `assistant/message`，然后断言那一行 `request/context` 写的是声明过的 `"cacheMode":"automatic"`/`"cacheScope":"shared"`。子进程由 `WebChild` 的 `Drop` 杀掉，断言失败也不会留一个服务在跑。它覆盖的是 HTTP 写路径，不是 WebSocket 流；浏览器界面由 §5.3 的截图验收，不在这条自动化用例里。

代价要说清：这是假 provider，它证明的是**我们的路径**，不是某家供应商的真实行为；真实行为只有 §5.1 那次 35 分钟实测。

### 5.3 W8：界面这一层（2026-11-29）

W1–W7 只让 `agent-evolution trace` 看得见策略、断裂与裁剪，界面一个字都没有。补的时候守两条：**类型镜像契约**、**前端不重算判断**。

- `web/src/api/core/events.ts` 的 `RequestContextPayload` 补齐七个可选成员（`toolsFingerprint`、`pruned`、`prunedBytes`、`pruneBlocked`、`cacheMode`、`cacheScope`、`cacheRewrite`）。这是纯类型镜像，不动协议、不动 server。
- `web/src/state/transcript/rows.ts` 把七个成员带进 `context` 行，缺席就不写进对象——`false` 与「没写」是两件事，和日志里的纪律一致。
- `web/src/state/transcript/sessionStats.ts` 新增 `cacheFactsOf`：策略取最后一次声明过策略的请求；旧日志只计 `undeclared`，**不替它按内置表编一个策略**（那张表在 CLI，前端没有第二份）；裁剪与拒绝按请求累加。**前缀断裂不在这里算**——那是 `agent-evolution trace` 的判断，前端另写一份只会得到第二个答案。
- `web/src/components/transcript/ChatStatsBar.tsx` 在统计条右侧挂一枚只读徽标：`缓存 自动/未知`、`· 裁剪 N 条`、`· 裁剪被拒`；`title` 里给线路、改历史许可、字节、被拒次数、旧日志次数。i18n 中英各 16 条；`styles/chat/chat.css` 一处样式。
- 测试七条：`sessionStats.test.ts` 四条（无请求、最后一次胜出与累加、旧日志计 undeclared、整份旧日志 mode 缺失）、`ChatStatsBar.test.tsx` 两条（有声明画徽标且悬停有全量、旧日志不画）、`rows.test.tsx` 一条（成员透传、缺省不补）。

**一处真实的坑，记下来：** `crates/server` 在 build.rs 时把 `web/dist` **编进二进制**（`crates/server/src/http/server.rs:42`）。所以改完前端只跑 `npm run build`，用旧 `agent-evolution.exe` 起服务，看到的仍是旧界面——第一次截图就没有徽标，重编 `cargo build -p agent-evolution-cli` 之后才出现。`npm test` 抓不到这件事，因为它测的是源码不是二进制。

### 5.4 缓存卫生旗标与显式断点（2026-11-30）

用户问「缓存还能提升吗」之后，把六条建议里能变成代码的部分落成了旗标；它们不改变缓存协议，只减少本树自己制造的前缀断裂。

- `--continue`：从每个 `sessions/*.jsonl` 的第一行 `session/start` 读 `workspace`（旧日志回落到 `cwd`），归一后取 mtime 最新的合法会话；找不到就退出 1，不猜。
- `--cache-friendly`：**只做缓存卫生，不选会话**。它跳过压缩（与 `--no-compact` 同一条判断），并在请求发出前把当前 `systemFingerprint` / `toolsFingerprint` 与上一条 `request/context` 比较；变了就打印 `prefix drift` 和第一处动过的指纹，没变就打印 `prefix unchanged`。要复用会话就和 `--continue` 或 `--resume` 连用，避免一个缓存旗标把新问题悄悄追加进旧会话。
- `--no-compact` 仍是独立旗标；`--cache-friendly` 只是把「跳过压缩 + 前缀报告」绑在一起。
- 显式 `cache_control`：`agent-evolution-llm` 的 `CachePolicy.mode = explicit` 时，`anthropic.rs` 在 system、最后一个工具、最后一条消息的最后一个内容块各打一个 `{"type":"ephemeral"}` 断点，最多三个；`api.anthropic.com` 有内置显式声明，`automatic`/`unknown` 的请求字节保持原样。MiniMax 等未实测的 Messages 线路仍是 `unknown`，不发断点。

**真实回归（WorkBuddy CN，`deepseek-v4.1-flash`，本机）。** 同一会话、工具表固定：

```text
--continue --cache-friendly  turn 4  in=7277  cacheRead=7040  uncached=237  (96.7%)
--continue --cache-friendly  turn 5  in=7290  cacheRead=7040  uncached=250  (96.6%)
```

第二轮打印 `cache: prefix unchanged (system eb0fa38e5bc848a0, tools 742e607f24dccd5b)`；第一轮从旧日志的 `tools (none)` 恢复到 25 个工具，因此先报了一次预期内的 `prefix drift`。这组数字证明旗标和前缀报告在真实线路上可用，不证明 Anthropic 断点在真实账号上可用——本机没有可用的 Anthropic 凭据，断点只由 wire 字节测试和脚本 HTTP server 覆盖。

### 5.5 W9：并发冷启动闸门（2026-12-03）

§5.4 的 `--cache-friendly` 守住的是**顺序**会话：同一会话第 2、3 轮复用第 1 轮写下的前缀。它守不住**并发**：当前 team worker 的 system 与工具表都是空的，团队的四名 worker 在同一进程里同时起步时，四个请求都在第一个请求完成 prefill 之前发出，于是四条账单都按全价算；等第一个请求把前缀写进缓存，已经没有请求可救了。

**做法。** `GatedProvider` 包在每条 provider 线路外面，按 `provider + model + system 指纹 + tools 指纹` 分组；组内第一个请求是 leader，后来者最多等 `GATE_WAIT = 2.5s`，leader 的首个流事件到达、报错或关闭时唤醒。leader 完成后只在自己声明了 `ttl_ms` 时才把组记为 warm；没有 TTL 就只协调这一波，不猜下一波。**key 不含 user message**：两个 worker 的任务不同，但开头字节相同，仍应共用一次 preheat。

**只在声明过的线路上启用。** `build_provider` 用 `cachewire::policy` 给每条线路做判断；`staticPrefix=false` 或 `mode=unknown` 的线路原样透传，不增加延迟。`ttl_ms` 来自 `[cache]` 声明；`127.0.0.1:3425` 需要操作者显式写 `staticPrefix:true` 才会启用。

**边界。** 它不把 history 计入缓存，也不改 provider 的 wire 字节；如果 leader 2.5s 内没有首事件，后来者照常出发，可能仍然冷——这是有界等待的代价。它也不能替代账号亲和：Agent Evolution 仍是一个 provider 一个凭据，没有可亲和的池。**续热仍不做**，理由见 §5 非目标。

**真实对照（magpie，`auto/deepseek-v4.1-flash`）。** 同一个 6218 token 的前缀，直接 `/v1/chat/completions`：

```text
4 个并发冷请求：cached = 0, 0, 0, 0
先 1 个，再并发 3 个：first 0；next 5888, 5888, 5888  (94.7%)
```

这组数字证明网关确实存在“并发全冷、串行后热”的窗口；`GatedProvider` 的单测用假 provider 证明同一窗口在代码路径上被关掉。2026-12-03 另外用真实 `GatedProvider` 对同一网关发了 4 个并发请求（同一个 6k 级 system 前缀，无工具），`cacheRead` 依次为 `6016, 0, 6016, 6016`：1 个 leader 冷启动，3 个 follower 命中。

**真实 Agent Evolution 团队对照（2026-12-03）。** 用临时 `AGENT_EVOLUTION_HOME` 和四份正文逐字节相同的专家简报（slug 不同，正文相同；无工具），`agent-evolution team ... --max-parallel 4` 同时起四个 worker，线路声明 `staticPrefix:true`、`ttlMs=600000`。四个 worker 都是 `1 turn`、答案 `ok`，用量为：

```text
gate on    6113 input, 5888 cacheRead  (worker 1)
           6113 input, 5888 cacheRead  (worker 2)
           6113 input, 5888 cacheRead  (worker 3)
           6113 input,    0 cacheRead  (worker 4, leader)
gate off   7915 input,    0 cacheRead  (four workers, four cold starts)
```

闸门组里 3/4 命中；用同样的四 worker 结构、另起一段唯一的同正文提示（避免上一轮已经写热），把 `staticPrefix` 改成 `false` 后，四个 worker 全部冷启动。两段正文不同，长度因此不同（6113 对 7915）；比较的是同前缀组内 0/4 与 3/4 的命中，不是同一串字节的严格 A/B。这是 W9 在真实团队路径上的对照。

**但这组对照只覆盖“同正文”的 worker。** 当前 `agent-evolution team` 起 worker 时没有设置共享 system，专家简报是首条 user message；四个 worker 的 `system` 与 `tools` 都为空，所以闸门键相同，**异构专家也会进同一组**。leader 之后能否命中，取决于四份简报从第一个字节起共享多少前缀；本次四份正文逐字节相同，才有 3/4。异构专家没有跑，不能把 3/4 外推到异构团队。若要让“不同简报但共享长公共前缀”的团队也稳定受益，需要给 team worker 一个共享 system，或把键改成真正的公共前缀；当前没有做，也不在这条 ADR 的承诺里。

真实 Agent Evolution 团队 4 worker 的异构（不同专家简报）对照仍未跑；这组 A/B 是“同前缀 fan-out”的验收，不是对所有团队拓扑的缓存提升承诺。

## 6. 风险与未验证

- **W9 的等待是有界的，不是保证。** leader 2.5s 内没有首个流事件，后来者照常出发，仍可能冷；一个慢 leader 最坏让同组请求多等 2.5s。闸门只在 `staticPrefix=true` 且 `mode!=unknown` 的线路上运行；`ttl_ms` 缺失时只协调当前一波，不把“热”记到下一波。
- **W9 的分组键是完整 `system + tools` 指纹，不是公共前缀。** 当前 team worker 的 `system` 与 `tools` 都为空，所以不同正文的专家也会落入同一组：闸门会串行化它们，但能否命中取决于首条 user message 从第一个字节起共享多少前缀；异构专家没有实测，可能只拿到很少命中却多等一会儿。同正文四 worker 已跑出 3/4 命中对 0/4 冷启动。要保证异构团队收益，需要给 worker 共享 system，或另设计“公共前缀”键并验证，当前不做。
- **W9 的门禁（2026-12-03）：** `cargo test --offline` 全仓通过（`agent-evolution-llm` 33 条库测试 + 71 条 openai 集成测试；`agent-evolution-cli` 411 条库测试）；`pwsh -File check.ps1` 的 fmt、lint、links、doc-counts、protocol、translations、arch、test、eval、web-typecheck、web-test、web-build、web-budget 全部绿，退出码 0；真实 Agent Evolution 团队同正文四 worker A/B 为 `3/4` 命中对 `0/4` 命中。**本轮没有跑 `-Browser`。** `agent-evolution.exe` 已用当前代码重编，真实团队对照用的就是这份二进制。
- **验证到什么程度：** `cargo test --offline` 全仓（退出码 0，无失败）；`cargo test -p agent-evolution-agent --offline --test agent`（33 passed，含修剪两条与 golden 字节）；`cargo test -p agent-evolution-cli --offline --test cli`（44 passed，含四条新的端到端用例与 `trace_reports_the_request_trim_and_the_refused_one`）；`cargo test -p agent-evolution-config --offline`（34 passed，含三条 cache 段）；`cargo test -p agent-evolution-cli --offline --lib cachewire`（3 passed）；`cargo test -p agent-evolution-cli --offline --lib cacheprobe`（7 passed）；`cargo clippy -p agent-evolution-llm -p agent-evolution-config -p agent-evolution-agent -p agent-evolution-cli --offline --all-targets -- -D warnings`（干净）；`cargo run -q -p archcheck --offline`（`ok`）。构建与测试用 `CARGO_TARGET_DIR=C:\agent-evolution-target` 绕开本检出的非 ASCII 路径，见 `.cargo/config.toml`；CLI 集成用例里有 11 条 `pr_*` 会 spawn `git`，所以 PATH 必须包含 `D:\Dev\Git\cmd`，否则它们会以「spawn git」失败而不是以产品缺陷失败。**`make check` 里的 web 构建与真实浏览器验收这一轮补跑了**：`npm run typecheck`（0）、`npm test`（112 files / 1080 tests）、`npm run audit:i18n`（0）、`npm run audit:light`（0）、`npm run build`（0）、`npm run budget`（eager 202,862 gzip / 上限 614,400）；真实界面用无头 Chrome 对 `agent-evolution web` 截了一张会话页，徽标在统计条里正常显示（`3 轮 · 3 步 | 21.5K tokens · 缓存命中 64% | 缓存 自动/未知`）。**注意：前端改动必须重编 `agent-evolution-cli` 才能在界面上生效**，原因见 §5.3。
- **文档门禁：** `node scripts/check-links.cjs` → 426 条相对链接、1165 条反引号路径、139 个文件，全部解析；`node scripts/check-doc-counts.cjs` → 26 个 crate、32 份文档、40 个事件类型、39/57/8 个一致性文件；`node scripts/check-translations.cjs` → 3 对译文结构一致（W5 改了 `events-v1` 两份，必须同时绿）。见 §7。
- **W2 的盲区**（hook 层漂移）已在上面写明；不要把它当成「全覆盖的漂移检测」。
- **W3 的收益依赖真实缓存行为。** 如果某条线路其实是「按内容哈希、跨账号共享」，那么「改历史 = 全价重建」这个判断对它不成立；`scope` 字段就是为这件事留的，别把它当成装饰。
- **探针只在一条线路上跑过一次。** 已覆盖：真实往返、`prompt_cache_hit_tokens` 映射、基线写入、25/30/35m 命中、`ttl >= 35m` 这一个分支。未覆盖：`ttl between` 与 `ttl < 25m` 两个分支的真实触发、`cacheWriteTokens` 非零的线路（要先有显式断点 wire）、以及网关改写 `usage` 的情形。如果某条线路只报总数不报命中，括号会失真——那时改判定，不改数字。
- **接线的测试覆盖到哪：** `cachewire` 的三条单测证明「声明替换内置行」「未声明落到内置表」「修剪默认关」；`chat.rs` 里那行调用**已有自动化端到端用例**（`FakeLlm` + 两轮 `chat --resume` + `trace`，见 §5.2），声明与未声明两条分支都覆盖；另有 2026-11-29 一份手工真实线路记录（magpie 网关，`hit=0.49`，第二轮 6912/7056 命中）作为它不只对假 provider 成立的旁证。**`web.rs` 那一行现在有一条起真服务的用例**（见 §5.2 第四条）：临时 `AGENT_EVOLUTION_HOME`、随机回环端口、`token` 文件、`POST /api/sessions` + `/messages`，然后读日志断言策略。**没覆盖的是 WebSocket 流**——那属于另一层，和 `[cache]` 无关；界面本身有七条前端单测与 §5.3 的一张真实截图，但没有自动化浏览器门禁。另外 `cachewire::apply` 改成接收 provider 标签并自己写 `opts.provider_name`：标签与策略由同一次调用产生，先设哪一个的顺序问题不再存在。W3 修剪的「允许裁剪」分支也由 §5.2 的第三条用例端到端触发（声明允许 + `prune` 打开 + 一次真实的 `fs_read`）。

## 7. 这次改动本身

- 新增本文件；[docs/README.md](README.md) 的决策表加一行，目录计数从 28 改成 29。
- W1：新增 `crates/llm/src/contract/cache.rs`（能力表与 `policy_for`，四个单测）；`crates/llm/src/lib.rs` 导出。
- W2/W4：`crates/cli/src/chat/tracecmd.rs` 加 `Prefix`/`Break`/`LastRequest`/`tools_change` 与 `Tokens::hit`；`crates/cli/tests/cli.rs` 加两个用例。
- W5：`cache.rs` 加 `tools_fingerprint` 与四个单测；`crates/agent/src/context/payload.rs` 的 `request_context` 多一个参数与可选成员；`crates/agent/src/loop/agent.rs` 在发出前算一次；`crates/cli/src/chat/tracecmd.rs` 比较两份摘要；契约两份同步；`crates/agent/tests/golden/two_step_turn.json` 显式更新。
- W6：`crates/agent/src/loop/agent.rs` 的两个 `systemBytes`/`systemFingerprint` 参数改从请求本身取；`crates/agent/tests/agent.rs` 加一例改写用例；`crates/agent/src/context/payload.rs` 的文档注释与契约两份说明「摘要描述实发」。golden 不变（无 hook 时两个值本来就相等）。
- W3：`crates/agent/src/loop/agent.rs` 加 `PruneOptions`/`Pruned`、`Options.cache`、`Options.prune` 与 `prune_snapshot`（修剪在快照上、闸门在调用点、不省字节的修剪不施加）；`Options::steps`/`step` 多带一个 `Pruned`；`crates/agent/Cargo.toml` 加 `agent-evolution-context` 依赖；`crates/agent/src/context/payload.rs` 的 `request_context` 多三个可选成员；`crates/cli/src/chat/tracecmd.rs` 加 `summary.prune` 与两行人话。
- W3 接线：`crates/config/src/lib.rs` 加 `CacheConfig`/`CacheProviderConfig`/`PruneConfig`、六个常量、`RawConfig.cache` 与 `validate()` 四处校验；`crates/llm/src/contract/cache.rs` 把 host 归一化提为 `pub fn host_key`；新增 `crates/cli/src/eval/cachewire.rs`（`policy`/`prune`/`apply` 与三条单测）；`chat.rs`、`web.rs` 各调一次（`apply` 收 provider 标签并自己写 `provider_name`，顺序问题被结构消掉）；`docs/manual/overview.md` 的配置段说明同步。
- 续热前置：新增 `crates/cli/src/eval/cacheprobe.rs`（`agent-evolution cache probe`，含 `parse_duration`/`parse_marks`/`bracket`/`render_table`/`render_verdict`/`prefix_text` 与七条单测）；`lib.rs` 注册 `cache` 子命令与帮助行；`docs/manual/reference.md` 命令表加一行；两条 CLI 用例（不带 `--yes` 拒绝、窗口必须递增）。
- W7：`crates/agent/src/context/payload.rs` 的 `request_context` 多一个 `&agent_evolution_llm::CachePolicy` 参数与 `cacheMode`/`cacheScope`/`cacheRewrite` 三个成员；`crates/agent/src/loop/agent.rs` 传入 `self.opt.cache`；`crates/llm/src/contract/cache.rs` 给两个枚举加 `label()`；`crates/cli/src/chat/tracecmd.rs` 的 `Summary` 加三个可选字段，渲染优先读日志、只有旧日志才回落到 `policy_for`；契约两份同步（目录表行、语法行、成员表行）。`crates/agent/tests/golden/two_step_turn.json` 因此显式更新——这是写入方的契约变更，不是为让测试变绿。
- 端到端测试台：`crates/cli/tests/cli.rs` 加进程内 `FakeLlm`（SSE + 可预测的 `usage`，可脚本化一次工具调用）与四个用例：`a_second_chat_turn_reports_its_provider_cache_hits_in_the_trace`、`a_declared_cache_policy_reaches_the_trace`、`a_trim_on_a_line_that_allows_it_reaches_the_wire_and_the_trace`、`web_turns_apply_the_declared_cache_policy`（后者的工具函数是 `web_request`/`free_loopback_port`/`WebChild`：一个最小 HTTP 客户端、一个随机回环端口、一个负责杀子进程的 `Drop`）。第二条在 W7 之前是红的；第三条是 W3 允许分支第一次端到端跑通；第四条是 `web` 唯一一次被真起起来。
- 测试：agent 两条（修好/被拒）、CLI 一条 trace 用例 + 两条探针用例、config 三条（读取与默认、拼写拒绝、重复 host 与零字节上限）、cachewire 三条、cacheprobe 七条。未新增事件类型（只加可选成员），`crates/context` 未改。
- W8（界面）：`web/src/api/core/events.ts` 镜像七个成员；`web/src/state/transcript/rows.ts` 透传并保持缺席；`web/src/state/transcript/sessionStats.ts` 加 `cacheFactsOf`；`web/src/components/transcript/ChatStatsBar.tsx` 加只读徽标；`web/src/i18n.ts` 与 `web/src/i18n.en.ts` 各 16 条；`web/src/styles/chat/chat.css` 一处；测试 `web/src/state/transcript/sessionStats.test.ts`、`web/src/components/transcript/ChatStatsBar.test.tsx`、`web/src/state/transcript/rows.test.tsx`。
- W9（并发冷启动）：新增 `crates/llm/src/routing/gate.rs`（`GatedProvider`/`PrefixGate`/`Lease`/`prefix_group_key` 与 9 条单测）；`crates/llm/src/lib.rs` 导出；`crates/cli/src/lib.rs` 的 `gated_route` 按 `cachewire::policy` 包装 primary 与每条 fallback，`staticPrefix=false` 或 `mode=unknown` 不包，并加一条 `only_a_declared_static_prefix_is_gated` 接线单测。没有新增依赖、没有改 wire 字节、没有新增事件类型。
- 没有改 `crates/context`、没有新增依赖、没有改事件类型（`agent-evolution trace` 的 JSON 只增了 `summary.prefix`、`summary.provider`、`summary.tokens.hit`、`summary.prune` 与三个 `summary.cache*`；日志只增了七个可选成员：`toolsFingerprint`、`pruned`、`prunedBytes`、`pruneBlocked`、`cacheMode`、`cacheScope`、`cacheRewrite`）。
