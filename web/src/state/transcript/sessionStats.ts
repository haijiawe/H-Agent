// 会话统计条要的那几个事实，从行投影里如实折出来。
//
// 统计条的算法在 vendor/chat/chat/StatsPills.tsx 的 deriveStats 里（逐字搬来的
// 原件），它只认两种节点：已落定的助手消息与已结束的工具调用。这里负责把我们
// 的行翻译成那两种节点，并且**只翻译日志真记下来的东西**：
//
// - 回合号来自 turn/start 与 turn/end 行（行投影保留它们，哪怕显示时被折起）。
// - 一步的耗时来自 assistant/message 的 durationMs（契约 §4.0 里写明）。
// - 一次工具调用的耗时来自 tool/result 的 meta.durationMs；那个字段是可选的，
//   没记就整条不算，绝不用「结果到达时刻减现在」之类的猜测补上。
// - 首 token 时刻来自 `assistant/message.firstTokenMs`（契约 §4.0.20），
//   是写者从请求开始量到第一个输出增量的毫秒数。旧日志没有这个成员：
//   那一步的 TTFT 与解码速度留空，绝不拿整次调用的时长冒充解码时长。
//
// 已知边界：工具行的 ts 是**调用**那一刻（合并结果行时保留调用行的时间戳），
// 所以结束时刻按 ts + meta.durationMs 算。若某个窗口是从半途开始的、只有结果行，
// 该工具会多算一个自己的时长——它仍然是日志里的事实，只是起点选了保守的一侧。
import type { Row, ToolRow } from './rows';
import type { LegacyConversationNode } from '../../vendor/chat/contract/snapshot';
import type { TokenUsageBucket, TokenUsageProjection } from '../../vendor/chat/contract/token-meter';

/** meta.durationMs，只认有限非负数；别的形状当作没记。 */
function metaDuration(meta: unknown): number | undefined {
  if (typeof meta !== 'object' || meta === null) return undefined;
  const value = (meta as { durationMs?: unknown }).durationMs;
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : undefined;
}

/**
 * 把行投影折成统计条认的节点序列。
 * @param rows 行投影（顺序即事件顺序）。
 * @returns 助手消息与已结束的工具调用，别的行不产生节点。
 */
export function statsNodesOf(rows: readonly Row[]): LegacyConversationNode[] {
  const nodes: LegacyConversationNode[] = [];
  let turn = 0;
  for (const row of rows) {
    if (row.kind === 'turn') {
      turn = row.turn;
      continue;
    }
    if (row.kind === 'assistant') {
      // 流式中的行还没有最终文本，算进计时会把一段进行中的时间当成已完成。
      if (row.streaming) continue;
      const timing = row.durationMs === undefined
        ? undefined
        : (() => {
            // 结束时刻减去作者记下的时长，就是这一步开始等模型的那一刻。
            const stepStartTime = Math.max(0, row.ts - row.durationMs);
            // 首 token 只可能落在这次调用之内；越界的记录按结束时刻夹住，
            // 不产生一个负的解码窗口。
            const firstTokenTime = row.firstTokenMs === undefined
              ? null
              : stepStartTime + Math.min(row.firstTokenMs, row.durationMs);
            return { stepStartTime, firstTokenTime, completedTime: row.ts };
          })();
      nodes.push({
        kind: 'assistant',
        turn,
        time: row.ts,
        ...(timing === undefined ? {} : { timing }),
        ...(row.usage === undefined ? {} : { usage: row.usage }),
      });
      continue;
    }
    if (row.kind !== 'tool') continue;
    const tool = row as ToolRow;
    const duration = metaDuration(tool.meta);
    // 没结束、或结果里没记时长：这条不参与统计，而不是按 0 计。
    if (!tool.done || duration === undefined) continue;
    nodes.push({ kind: 'tool-result', time: tool.ts + duration, callTime: tool.ts });
  }
  return nodes;
}

/**
 * 整份日志的 token 用量，折成 StatsPills 的 UsagePill 认的三个互斥桶。
 *
 * 三个桶必须相加等于「计费输入」：未命中 + 命中读取 + 缓存写入。所以这里只
 * 统计**能拆开**的行：
 *
 * - 行里有 `uncachedInputTokens` → 直接用（本版起每条 assistant/message 都有）。
 * - 行里只有 `inputTokens`、且没有任何缓存桶 → 整个输入就是未命中，直接用
 *   （没有缓存可命中的时候，两种方言说的是同一件事）。
 * - 行里只有 `inputTokens`、却带着缓存桶 → 拆不开。有的方言的 inputTokens
 *   含命中（OpenAI 的 prompt_tokens），有的不含（Messages 的 input_tokens）；
 *   同一棵树里两种日志都存在。此时**不猜**：整份会话退回 undefined，用量条不画。
 *   少一个数字，胜过一个看起来精确的错数字。
 *
 * @param rows 行投影（顺序即事件顺序）。
 * @returns 三个桶与输出；拆不开或全无记载时 undefined。
 */
export function tokenUsageOf(rows: readonly Row[]): TokenUsageProjection | undefined {
  let uncached = 0;
  let cacheRead = 0;
  let cacheWrite = 0;
  let output = 0;
  let sawAny = false;
  for (const row of rows) {
    if (row.kind !== 'assistant' || row.usage === undefined) continue;
    const usage = row.usage;
    sawAny = true;
    const read = usage.cacheReadTokens ?? 0;
    const write = usage.cacheWriteTokens ?? 0;
    if (usage.uncachedInputTokens !== undefined) {
      uncached += usage.uncachedInputTokens;
    } else if (usage.inputTokens !== undefined) {
      if (read + write > 0) return undefined;
      uncached += usage.inputTokens;
    }
    cacheRead += read;
    cacheWrite += write;
    output += usage.outputTokens ?? 0;
  }
  if (!sawAny) return undefined;
  return {
    uncachedInputTokens: uncached,
    outputTokens: output,
    cacheReadTokens: cacheRead,
    cacheWriteTokens: cacheWrite,
  };
}

/**
 * The newest settled assistant row whose usage can be split into the same
 * three disjoint prompt-side buckets as [`tokenUsageOf`].
 *
 * This exists because the whole-session average is dominated by cold starts:
 * a three-request session with two misses and one 99% hit reads as 33%. The
 * latest value answers "is the cache working now?" without changing the
 * durable total. Rows that cannot be split are skipped rather than guessed;
 * if the newest billed row is ambiguous, no latest value is returned.
 *
 * @param rows 行投影（顺序即事件顺序）。
 * @returns 最近一次可拆开的 prompt 桶；没有可拆开的记录时 undefined。
 */
export function latestTokenUsageOf(rows: readonly Row[]): TokenUsageBucket | undefined {
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (row === undefined || row.kind !== 'assistant' || row.streaming || row.usage === undefined) {
      continue;
    }
    const usage = row.usage;
    const read = usage.cacheReadTokens ?? 0;
    const write = usage.cacheWriteTokens ?? 0;
    // A failed step can settle with output tokens only: no prompt was billed,
    // so it says nothing about the cache. Keep walking back to the last real
    // request instead of blanking the latest reading.
    if (usage.uncachedInputTokens === undefined && usage.inputTokens === undefined) continue;
    let uncached: number;
    if (usage.uncachedInputTokens !== undefined) {
      uncached = usage.uncachedInputTokens;
    } else if (usage.inputTokens !== undefined && read + write === 0) {
      uncached = usage.inputTokens;
    } else {
      // The newest billed row cannot be split (input may or may not include
      // the cached part). Returning an earlier row would present a stale rate
      // as the current one, so the latest value is unknown.
      return undefined;
    }
    return {
      uncachedInputTokens: uncached,
      outputTokens: usage.outputTokens ?? 0,
      cacheReadTokens: read,
      cacheWriteTokens: write,
    };
  }
  return undefined;
}

/**
 * 本次会话对缓存的「经营事实」，全部照抄 `request/context` 行，不重算：
 *
 * - 策略取**最后一次**声明过策略的请求（中途换线路或改配置时，界面跟最新的走）。
 * - 早于 `cacheMode` 字段的旧日志只计入 `undeclared`；不拿内置表替它编一个策略
 *   ——那张表在 CLI 的 `trace` 里，前端没有第二份。
 * - 裁剪与拒绝都是请求的属性：次数与字节直接相加，没记就是 0（这里的 0 是真的
 *   0 次请求裁过，不是「不知道」——因为 `pruned` 只在裁了才写）。
 * - 断裂次数**不在这里算**。前缀是否漂移要看相邻请求的指纹与历史构造，那是
 *   `h-agent trace` 的判断；前端另写一份只会得到第二个答案。
 *
 * @param rows 行投影（顺序即事件顺序）。
 * @returns 没有任何 `request/context` 行时 undefined，界面据此不画。
 */
export interface CacheFacts {
  mode?: string;
  scope?: string;
  rewrite?: boolean;
  provider?: string;
  /** Requests that recorded a policy. */
  requests: number;
  /** Requests written before the policy members existed. */
  undeclared: number;
  pruned: number;
  prunedBytes: number;
  blocked: number;
}

export function cacheFactsOf(rows: readonly Row[]): CacheFacts | undefined {
  let seen = false;
  const facts: CacheFacts = { requests: 0, undeclared: 0, pruned: 0, prunedBytes: 0, blocked: 0 };
  for (const row of rows) {
    if (row.kind !== 'context') continue;
    seen = true;
    if (row.provider !== undefined) facts.provider = row.provider;
    if (row.cacheMode === undefined) {
      facts.undeclared += 1;
    } else {
      facts.requests += 1;
      // Later requests win: the badge describes the line as it is now.
      facts.mode = row.cacheMode;
      if (row.cacheScope !== undefined) facts.scope = row.cacheScope;
      if (row.cacheRewrite !== undefined) facts.rewrite = row.cacheRewrite;
    }
    facts.pruned += row.pruned ?? 0;
    facts.prunedBytes += row.prunedBytes ?? 0;
    if (row.pruneBlocked === true) facts.blocked += 1;
  }
  return seen ? facts : undefined;
}

/**
 * The latest request's context account, copied from `request/context` and the
 * first assistant answer after it.
 *
 * Occupancy is **prompt input**, not prompt plus completion: a model's window
 * holds what was sent to it, and the reply has its own output cap. The bucket
 * arithmetic is deliberately conservative — when `inputTokens` coexists with a
 * cache bucket, the two dialects disagree about whether the cached part is
 * included, so `promptTokens` stays undefined rather than becoming a number
 * that is right on one provider and double-counted on another.
 *
 * `contextWindow` is the operator's declaration. Absence means nobody stated
 * one; it is never inferred from the model id.
 */
export interface ContextFacts {
  provider?: string;
  model?: string;
  messages?: number;
  tools?: number;
  toolsBytes?: number;
  systemBytes?: number;
  maxTokens?: number;
  contextWindow?: number;
  promptTokens?: number;
  outputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  uncachedInputTokens?: number;
  pruned: number;
  prunedBytes: number;
}

export function contextFactsOf(rows: readonly Row[]): ContextFacts | undefined {
  let at = -1;
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    if (rows[index]?.kind === 'context') {
      at = index;
      break;
    }
  }
  if (at < 0) return undefined;
  const row = rows[at];
  if (row === undefined || row.kind !== 'context') return undefined;
  const facts: ContextFacts = {
    ...(row.provider === undefined ? {} : { provider: row.provider }),
    ...(row.model === undefined ? {} : { model: row.model }),
    ...(row.messages === undefined ? {} : { messages: row.messages }),
    ...(row.tools === undefined ? {} : { tools: row.tools }),
    ...(row.toolsBytes === undefined ? {} : { toolsBytes: row.toolsBytes }),
    ...(row.systemBytes === undefined ? {} : { systemBytes: row.systemBytes }),
    ...(row.maxTokens === undefined ? {} : { maxTokens: row.maxTokens }),
    ...(row.contextWindow === undefined ? {} : { contextWindow: row.contextWindow }),
    pruned: row.pruned ?? 0,
    prunedBytes: row.prunedBytes ?? 0,
  };
  // The answer to this request is the first settled assistant row after it.
  for (let index = at + 1; index < rows.length; index += 1) {
    const answer = rows[index];
    if (answer === undefined || answer.kind !== 'assistant' || answer.streaming) continue;
    const usage = answer.usage;
    if (usage === undefined) return facts;
    const read = usage.cacheReadTokens ?? 0;
    const write = usage.cacheWriteTokens ?? 0;
    const output = usage.outputTokens ?? 0;
    if (usage.uncachedInputTokens !== undefined) {
      facts.uncachedInputTokens = usage.uncachedInputTokens;
      facts.promptTokens = usage.uncachedInputTokens + read + write;
    } else if (usage.inputTokens !== undefined && read + write === 0) {
      facts.uncachedInputTokens = usage.inputTokens;
      facts.promptTokens = usage.inputTokens;
    }
    facts.cacheReadTokens = read;
    facts.cacheWriteTokens = write;
    facts.outputTokens = output;
    return facts;
  }
  return facts;
}
