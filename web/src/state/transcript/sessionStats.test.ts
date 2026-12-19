// 统计条的折算：只用日志真记下来的时间戳，没记的字段不许补零。
import { describe, expect, it } from 'vitest';
import { cacheFactsOf, contextFactsOf, latestTokenUsageOf, statsNodesOf, tokenUsageOf } from './sessionStats';
import type { Row } from './rows';

function turn(turnNumber: number, phase: 'start' | 'end', ts: number): Row {
  return { kind: 'turn', key: `turn:${String(turnNumber)}:${phase}`, seq: ts, ts, turn: turnNumber, phase };
}

function assistant(seq: number, ts: number, extra: Partial<Row> = {}): Row {
  return {
    kind: 'assistant', key: `assistant:${String(seq)}`, seq, ts, text: 'ok', streaming: false, ...extra,
  } as Row;
}

function tool(seq: number, ts: number, meta: unknown, done = true): Row {
  return {
    kind: 'tool', key: `tool:c${String(seq)}`, seq, ts, callId: `c${String(seq)}`,
    tool: 'shell', args: undefined, output: done ? '' : undefined, ok: true, truncated: false, done, meta,
  } as Row;
}

function context(seq: number, extra: Record<string, unknown> = {}): Row {
  return { kind: 'context', key: `context:${String(seq)}`, seq, ts: seq, ...extra } as Row;
}

function stats(rows: Row[]) {
  const nodes = statsNodesOf(rows);
  let turns = new Set<number>();
  let steps = 0;
  let llmMs = 0;
  let toolMs = 0;
  for (const node of nodes) {
    if (node.kind === 'tool-result') {
      if (node.callTime !== null) toolMs += Math.max(0, node.time - node.callTime);
      continue;
    }
    if (node.kind !== 'assistant') continue;
    turns.add(node.turn);
    steps += 1;
    if (node.timing !== undefined && node.timing.stepStartTime !== null) {
      llmMs += Math.max(0, node.timing.completedTime - node.timing.stepStartTime);
    }
  }
  return { turns: turns.size, steps, llmMs, toolMs };
}

describe('statsNodesOf', () => {
  it('回合号跟着 turn 行走，步骤数等于已落定的助手消息数', () => {
    const rows: Row[] = [
      turn(1, 'start', 100),
      assistant(2, 200, { durationMs: 60 }),
      assistant(3, 300, { durationMs: 40 }),
      turn(1, 'end', 400),
      turn(2, 'start', 500),
      assistant(6, 600, { durationMs: 20 }),
    ];
    expect(stats(rows)).toEqual({ turns: 2, steps: 3, llmMs: 120, toolMs: 0 });
  });

  it('一步的耗时就是日志里记下的 durationMs，不去猜首 token', () => {
    const rows: Row[] = [turn(1, 'start', 0), assistant(2, 1_000, { durationMs: 250 })];
    const nodes = statsNodesOf(rows);
    const node = nodes[0];
    expect(node).toMatchObject({
      kind: 'assistant',
      timing: { firstTokenTime: null, completedTime: 1_000, stepStartTime: 750 },
    });
  });

  it('没有 durationMs 的助手消息不算模型用时（留 null，不按 0 计）', () => {
    const rows: Row[] = [turn(1, 'start', 0), assistant(2, 1_000)];
    const nodes = statsNodesOf(rows);
    expect(nodes[0]?.kind).toBe('assistant');
    expect(nodes[0]).not.toHaveProperty('timing');
    expect(stats(rows).llmMs).toBe(0);
  });

  it('流式中的助手消息不参与统计', () => {
    const rows: Row[] = [turn(1, 'start', 0), assistant(2, 500, { streaming: true, durationMs: 100 })];
    expect(statsNodesOf(rows)).toEqual([]);
  });

  it('工具耗时只认 tool/result 的 meta.durationMs，没记就不算', () => {
    const rows: Row[] = [
      tool(1, 1_000, { durationMs: 120 }),
      tool(2, 2_000, undefined),
      tool(3, 3_000, { bytes: 4 }),
      tool(4, 4_000, { durationMs: 30 }, false),
    ];
    const nodes = statsNodesOf(rows);
    expect(nodes).toHaveLength(1);
    expect(nodes[0]).toEqual({ kind: 'tool-result', time: 1_120, callTime: 1_000 });
    expect(stats(rows).toolMs).toBe(120);
  });

  it('结果传进来的坏时长（负数、NaN、字符串）当作没记', () => {
    const rows: Row[] = [
      tool(1, 0, { durationMs: -5 }),
      tool(2, 0, { durationMs: Number.NaN }),
      tool(3, 0, { durationMs: '120' }),
      tool(4, 0, 'oops'),
    ];
    expect(statsNodesOf(rows)).toEqual([]);
  });
});

describe('tokenUsageOf', () => {
  it('三个桶相加等于计费输入：命中、写入、未命中各按各的', () => {
    const rows: Row[] = [
      turn(1, 'start', 0),
      assistant(2, 200, { usage: { uncachedInputTokens: 60, cacheReadTokens: 40, outputTokens: 20 } }),
      assistant(3, 300, { usage: { uncachedInputTokens: 10, cacheWriteTokens: 5, outputTokens: 7 } }),
    ];
    expect(tokenUsageOf(rows)).toEqual({
      uncachedInputTokens: 70,
      outputTokens: 27,
      cacheReadTokens: 40,
      cacheWriteTokens: 5,
    });
  });

  it('只有 inputTokens 且没有缓存桶时，整份输入就是未命中', () => {
    const rows: Row[] = [assistant(1, 100, { usage: { inputTokens: 100, outputTokens: 20 } })];
    expect(tokenUsageOf(rows)).toEqual({
      uncachedInputTokens: 100,
      outputTokens: 20,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
    });
  });

  it('只有 inputTokens 却带着缓存桶时整份不画：拆不开就不猜', () => {
    // 老日志（§4.0.15 之前）里 inputTokens 可能含命中也可能不含，同一棵树里两种都有。
    const rows: Row[] = [assistant(1, 100, { usage: { inputTokens: 100, cacheReadTokens: 40, outputTokens: 20 } })];
    expect(tokenUsageOf(rows)).toBeUndefined();
  });

  it('一条用量都没有时返回 undefined，用量条不占位', () => {
    expect(tokenUsageOf([assistant(1, 100)])).toBeUndefined();
    expect(tokenUsageOf([])).toBeUndefined();
  });

  it('全部命中缓存时未命中桶是 0，而不是缺失', () => {
    const rows: Row[] = [assistant(1, 100, { usage: { uncachedInputTokens: 0, cacheReadTokens: 90, outputTokens: 5 } })];
    expect(tokenUsageOf(rows)?.uncachedInputTokens).toBe(0);
  });
});

describe('latestTokenUsageOf', () => {
  it('returns only the newest settled row, so a cold start cannot hide a warm latest call', () => {
    const rows: Row[] = [
      assistant(1, 100, { usage: { uncachedInputTokens: 100, outputTokens: 5 } }),
      assistant(2, 200, { usage: { uncachedInputTokens: 1, cacheReadTokens: 99, outputTokens: 5 } }),
    ];
    expect(latestTokenUsageOf(rows)).toEqual({
      uncachedInputTokens: 1,
      outputTokens: 5,
      cacheReadTokens: 99,
      cacheWriteTokens: 0,
    });
  });

  it('skips streaming rows and rows without usage', () => {
    const rows: Row[] = [
      assistant(1, 100, { usage: { uncachedInputTokens: 40, cacheReadTokens: 10, outputTokens: 2 } }),
      assistant(2, 200, { streaming: true, usage: { uncachedInputTokens: 0, cacheReadTokens: 100, outputTokens: 3 } }),
      assistant(3, 300),
    ];
    expect(latestTokenUsageOf(rows)?.cacheReadTokens).toBe(10);
  });

  it('skips a failed output-only step instead of blanking the latest cache reading', () => {
    const rows: Row[] = [
      assistant(1, 100, { usage: { uncachedInputTokens: 40, cacheReadTokens: 10, outputTokens: 2 } }),
      assistant(2, 200, { usage: { outputTokens: 104 } }),
    ];
    expect(latestTokenUsageOf(rows)?.cacheReadTokens).toBe(10);
  });

  it('does not fall back to an older row when the newest billed row is ambiguous', () => {
    const rows: Row[] = [
      assistant(1, 100, { usage: { uncachedInputTokens: 40, cacheReadTokens: 10, outputTokens: 2 } }),
      assistant(2, 200, { usage: { inputTokens: 100, cacheReadTokens: 40, outputTokens: 5 } }),
    ];
    expect(latestTokenUsageOf(rows)).toBeUndefined();
  });
});

describe('cacheFactsOf', () => {
  it('没有任何 request/context 行时返回 undefined，徽标不占位', () => {
    expect(cacheFactsOf([turn(1, 'start', 0), assistant(2, 100)])).toBeUndefined();
  });

  it('策略取最后一次声明，裁剪与拒绝按请求累加', () => {
    const rows: Row[] = [
      context(1, { provider: 'api.deepseek.com', cacheMode: 'unknown', cacheScope: 'unknown', cacheRewrite: false }),
      context(2, {
        provider: '127.0.0.1:3425', cacheMode: 'automatic', cacheScope: 'shared', cacheRewrite: true,
        pruned: 2, prunedBytes: 300,
      }),
      context(3, { provider: '127.0.0.1:3425', cacheMode: 'automatic', cacheScope: 'shared', cacheRewrite: false, pruneBlocked: true }),
      context(4, { provider: '127.0.0.1:3425', cacheMode: 'automatic', cacheScope: 'shared' }),
    ];
    expect(cacheFactsOf(rows)).toEqual({
      provider: '127.0.0.1:3425',
      mode: 'automatic', scope: 'shared', rewrite: false,
      requests: 4, undeclared: 0,
      pruned: 2, prunedBytes: 300, blocked: 1,
    });
  });

  it('旧日志（没有 cacheMode）只计入 undeclared，不替它编一个策略', () => {
    const rows: Row[] = [
      context(1, { provider: 'api.openai.com' }),
      context(2, { provider: 'api.openai.com', cacheMode: 'automatic', cacheScope: 'shared', cacheRewrite: false }),
    ];
    const facts = cacheFactsOf(rows);
    expect(facts?.mode).toBe('automatic');
    expect(facts?.undeclared).toBe(1);
    expect(facts?.requests).toBe(1);
  });

  it('整份都是旧日志时 mode 缺失，但请求数与裁剪账仍然如实', () => {
    const facts = cacheFactsOf([context(1, { provider: 'api.openai.com', pruned: 1, prunedBytes: 12 })]);
    expect(facts).toEqual({
      provider: 'api.openai.com', requests: 0, undeclared: 1, pruned: 1, prunedBytes: 12, blocked: 0,
    });
    expect(facts?.mode).toBeUndefined();
  });
});

describe('contextFactsOf', () => {
  it('只读最后一次 request/context，并把它后面第一条已落定的回答算成这次请求的用量', () => {
    const rows: Row[] = [
      context(1, { model: 'old-model', messages: 2, contextWindow: 32_000 }),
      assistant(2, 10, { usage: { inputTokens: 90, outputTokens: 10 } }),
      context(3, {
        provider: 'api.example.test', model: 'new-model', messages: 5, tools: 3,
        toolsBytes: 2048, systemBytes: 400, maxTokens: 8_000, contextWindow: 128_000,
        pruned: 2, prunedBytes: 300,
      }),
      assistant(5, 20, { streaming: true, usage: { uncachedInputTokens: 1_000 } }),
      assistant(4, 20, {
        usage: { uncachedInputTokens: 1_000, cacheReadTokens: 200, cacheWriteTokens: 50, outputTokens: 77 },
      }),
    ];
    expect(contextFactsOf(rows)).toEqual({
      provider: 'api.example.test',
      model: 'new-model',
      messages: 5,
      tools: 3,
      toolsBytes: 2048,
      systemBytes: 400,
      maxTokens: 8_000,
      contextWindow: 128_000,
      pruned: 2,
      prunedBytes: 300,
      uncachedInputTokens: 1_000,
      promptTokens: 1_250,
      cacheReadTokens: 200,
      cacheWriteTokens: 50,
      outputTokens: 77,
    });
  });

  it('inputTokens 与缓存桶同时出现时不猜：保留原值，但不造 promptTokens', () => {
    const rows: Row[] = [
      context(1),
      assistant(2, 10, { usage: { inputTokens: 1_000, cacheReadTokens: 400, cacheWriteTokens: 100, outputTokens: 5 } }),
    ];
    const facts = contextFactsOf(rows);
    expect(facts?.uncachedInputTokens).toBeUndefined();
    expect(facts?.promptTokens).toBeUndefined();
    expect(facts?.cacheReadTokens).toBe(400);
    expect(facts?.cacheWriteTokens).toBe(100);
    expect(facts?.outputTokens).toBe(5);
  });

  it('没有回答时只报请求事实，不把 0 当作已用量', () => {
    const facts = contextFactsOf([context(1, { model: 'm', contextWindow: 64_000 })]);
    expect(facts).toMatchObject({ model: 'm', contextWindow: 64_000, pruned: 0, prunedBytes: 0 });
    expect(facts?.promptTokens).toBeUndefined();
    expect(facts?.outputTokens).toBeUndefined();
  });

  it('没有 request/context 时返回 undefined，界面据此不画上下文账', () => {
    expect(contextFactsOf([assistant(1, 10, { usage: { inputTokens: 3 } })])).toBeUndefined();
  });
});
