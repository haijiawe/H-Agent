# ADR-0004 —— agent 钩子缝：一个刻意保留、有边界的重写点

- **状态：** 2026-11-20 由用户接受（"w5可以搞"）。这是一次**立场改变**，不是补缺口：它引入了这棵树原本刻意不拥有的那个重写点。实现在 W5 交付（`69aa3c9`），并在 `01fd95b` 里扩展出第三个只做决策的 `request-error` 阶段；2026-11-28 再扩展出工具生命周期的 `pre-tool` / `post-tool` 两个阶段，见 §2.1。见 [10-agent-parity.md](../records/10-agent-parity.md) §W5。
- **决策人：** 用户。
- **部分取代** [AGENTS.md](../../AGENTS.md)、[08-rust-port.md](08-rust-port.md) 与 [agent-gaps.md](../planning/agent-gaps.md) §C 里"没有隐藏的重写器"这一声明——**范围很窄**，见 §2。

## 1. 本 ADR 改变了哪条承诺，哪条仍然成立

到目前为止，这棵树对循环只做过一个承诺：*同一条日志永远产出同一个请求，因为没有任何一层能重写它。* 正是这个承诺让 `waterfall` 在 `crates/agent` 里的命中数为 0，也正是它让 [agent-gaps.md](../planning/agent-gaps.md) 把它列为**刻意不造**。

用户已决定把这个能力买回来，因为一个循环无法被插件扩展的 harness，是插件伸不进去的 harness。本 ADR 记录这次改变，以及围在它外面的那道栅栏。

**改变的部分：** 循环多出*五个*具名钩子点，只有这五个，而且只有装了钩子时才生效。其中两个（`pre-tool` / `post-tool`）是工具生命周期的，见 §2.1。

**仍然成立的部分：** 没装钩子时，循环逐字节还是原来那个循环——同样的事件、同样的请求、同样的顺序。确定性作为*默认*被保留；重写是 opt-in 且永远记日志。"没有隐藏的重写器"变成"没有*不记日志的*重写器"。

## 2. 五个缝（三个改写、一个决策、两个工具生命周期）

| 缝 | 时机 | 钩子可以改什么 | 不许改什么 |
|---|---|---|---|
| `pre-step` | 每次调用 provider 之前，在 inbox/steering 已折进历史之后 | 交给 provider 的消息列表 | 模型 id、会话、工具规格，或任何已经写出的事件 |
| `request` | `Request` 构建完成之后、发出之前 | 请求里的消息与工具描述 | 模型 id（选模型是独立操作，不是重写），以及任何会让 `llm/call` 计数失真的东西 |
| `request-error` | 一次请求尝试失败、且传输策略本要放弃之后 | 没有持久化的东西——它只回答"要不要重试"（`HookOutcome::Retry`） | 日志上的任何东西；它不写 `hook/rewrite` 行，因为它什么都没重写 |
| `pre-tool` | `tool/call` 已落日志、runner 启动之前 | 只能否决一次调用（`HookOutcome::DenyTool`） | 参数（日志里已经是模型给的那份）、策略与审批的结论；插件只能收窄，不能放行 |
| `post-tool` | 工具真的跑完、`tool/result` 落日志之前 | 模型将读到的结果：`output`、`is_error`、`code`、`truncated`、`meta` | 图片 `parts`（不在 payload 里，宿主保留）、控制面 `meta`（`conclude`/`contextBlock`/`subagentCatalog` 与 `code: cancelled` 由宿主还原）、策略、日志；钩子不能追加事件 |

`pre-step`、`request` 与 `post-tool` 是三个改写缝；`request-error` 是那种"传输策略不可能比调用者更清楚"的情况——钩子可能知道某个错误是暂时的，而错误码本身没这么说。这是决策、不是重写，所以刻意不按重写记日志；它促成的重试会以"下一次请求"的形式出现在日志里。

`pre-tool` / `post-tool` 补的是工具生命周期，而不是又开一个通用 waterfall。它们的存在理由是同一把栅栏：编码 agent 需要在工具前后脱敏、否决、加提示，而把这些塞进工具实现里就不可组合了。`pre-tool` 只看得到调用，看不到结果；`post-tool` 只看得到真的跑过的调用。被策略拒绝、被 `pre-tool` 否决、被跳过或取消的调用没有 `post-tool`——那会让装饰器把"从没发生"当成一个结果。

### 2.1 工具阶段的失败与审计

工具钩子的失败**不**让整步中止。`run_tools` 还欠每个 `tool/call` 一条 `tool/result`，提前返回会留下孤儿。所以：

- `pre-tool` 失败 → 一条 `tool/result`，`code: hook_failed`，输出说明工具没有跑。
- `post-tool` 失败 → 一条 `tool/result`，`code: hook_failed`，结果被扣下不发。工具确实跑了，副作用不撤销；但一个可能正要脱敏的装饰器没有完成，把原文漏给模型更糟。
- `pre-step` / `request` 失败仍按旧规则让这一步以 `hook_failed` 中止，因为那里没有已经发生的工具副作用要收尾。

`post-tool` 成功改写时写一条 `hook/rewrite`，`phase: post-tool`，并带 `callId` 指向被改写的那次调用；`tool/result.meta.hookRewrites` 同时列出钩子名，让只读 `tool/result` 的读者也能看到这份输出被装饰过。和另外两个改写缝一样，事件不记录改写前后的文本——那会把钩子刚脱敏的字节写回日志。

只要装了至少一个钩子（`Hooks` 目前不区分相位，因此对 `before_turn`-only 的插件也保守适用），`batch` 不再出现在请求的工具表里，`run_tools` 也会把一条迟到的 `batch` 调用写成 `hook_batch_unavailable` 的结果。原因不是保守，而是结构性的：`batch` 由执行器在内部展开，子调用不经过 agent 层的 `pre-tool` / `post-tool`；允许它等于给插件留了一条绕过否决和脱敏的路。要批量执行的模型必须逐个调用工具，这样每一个调用都有一条可审计的 `tool/call` 与钩子机会。

这个封闭集合只住在一个地方（`crates/agent` 的 hook 模块，六个名字：`pre-step`/`request`/`request-error`/`pre-tool`/`post-tool`/`turn-stopping`），集合之外的阶段会按名字被拒，就像 `crates/plugin/src/protocol/mod.rs` 已经在拒绝 `"during_breakfast"` 那样。插件协议只承认其中三个（`before_turn`、`before_tool`、`after_tool`），因为 `request` 与 `request-error` 是宿主传输策略的缝，不是插件要表达的东西；`turn-stopping` 的 `Steer` 目前只供进程内钩子使用。

## 3. 为什么用 Rust 写、放在 `h-agent-agent` 里而不是新开 crate

这个缝大约是几个 `Arc<dyn Fn>` 加相应调用点。为它开一个 crate，会得到一个只有一条内部边、没有第二个实现者的边界。它住在 `h-agent-agent`——拥有循环的那个 crate 里。*填充*这个缝的插件桥住在 `crates/cli`（它需要 `h-agent-plugin`），跟 MCP 桥完全一样——`h-agent-agent` 不该知道插件或 Cordis 的存在。

## 4. 为什么这东西发得出去

- **opt-in，默认惰性。** 除非调用方设置，`Options.hooks` 是 `None`。现有调用点在没配置声明钩子的插件时什么都不设，所以行为完全一致；有一个 golden 测试钉住这一点。
- **记日志，不静默。** 每一次改变了消息列表、请求或工具结果的重写都写一条 `hook/rewrite` 事件，写明阶段、钩子、改了几项；`post-tool` 的那条还带 `callId`。一条没有这种事件的日志就证明循环没有重写任何东西——这就是"没有重写器"的可审计替代品。工具结果的 `meta.hookRewrites` 是同一事实的第二个读法，不是第二份真相。
- **有边界。** 钩子看得到消息、工具调用与结果，永远看不到日志、看不到模型 id、也不能追加事件。它无法伪造一条 `llm/call`，无法选择模型，无法写。工具钩子只能否决或装饰，不能改写已经落盘的 `tool/call` 参数，也不能越过策略与审批。
- **失败很响。** `pre-step` / `request` 钩子报错、或返回的不是对象，这一步会以 `hook_failed` 中止，而不是静默地把未重写的请求发出去。工具阶段的钩子报错仍然留下一条 `tool/result: hook_failed`：工具没跑，或输出被扣下；它不退化成一条干净的 `tool/result`，也不会让调用失去配对。

## 5. 这个不买到什么

- **不是完整的 Cordis 对齐。** DSH 的 `agent/turn-stopping` 串行派发已由 `turn-stopping` 阶段覆盖核心语义：自然结束前每个钩子可按序返回 `Steer` 把文本写进本轮并继续跑下一批步骤；但通用的 `emit`/`serial`/`waterfall` 派发没有造（封闭集合之外的阶段按名字拒绝），插件协议也还没有 `turn-stopping` 桥。更多的东西可以另行论证，每条作为自己的一行 ADR。
- **不是默认失去确定性。** 默认循环没变。代价只由那些操作者启用了声明钩子的插件的会话支付。
- **不是安全边界。** 钩子带着操作者的信任在进程内运行，和审批者一样。它不被沙箱住；插件的*进程*被沙箱住，但它返回的决策是被信任的，跟 MCP 工具的输出完全一样。