import { describe, expect, it } from 'vitest';
import { parseUsage, parseUsageOverview } from './usage';

function reply(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    sessions: 1,
    unreadable: ['future'],
    truncated: true,
    omitted: 2,
    limit: 20,
    totals: {
      turns: 4,
      reportedMessages: 3,
      inputTokens: 1200,
      outputTokens: 300,
      cacheReadTokens: 40,
      cacheWriteTokens: 10,
      compactions: 1,
    },
    models: [
      {
        model: 'claude-sonnet-4',
        sessions: 1,
        turns: 4,
        reportedMessages: 3,
        inputTokens: 1200,
        outputTokens: 300,
        cacheReadTokens: 40,
        cacheWriteTokens: 10,
      },
    ],
    providers: [
      {
        provider: 'line-a',
        sessions: 1,
        turns: 4,
        reportedMessages: 3,
        inputTokens: 1200,
        outputTokens: 300,
        cacheReadTokens: 40,
        cacheWriteTokens: 10,
      },
    ],
    tools: [{ tool: 'fs_read', sessions: 1, calls: 4, failed: 1 }],
    rows: [
      {
        session: 's_usage',
        model: 'claude-sonnet-4',
        turns: 4,
        reportedMessages: 3,
        inputTokens: 1200,
        outputTokens: 300,
        cacheReadTokens: 40,
        cacheWriteTokens: 10,
        contextTokens: 1500,
        compactions: 1,
      },
    ],
    ...overrides,
  };
}

describe('parseUsageOverview', () => {
  it('keeps the totals, model groups and rows the server sent', () => {
    const parsed = parseUsageOverview(reply());
    expect(parsed).not.toBeNull();
    expect(parsed?.sessions).toBe(1);
    expect(parsed?.unreadable).toEqual(['future']);
    expect(parsed?.truncated).toBe(true);
    expect(parsed?.omitted).toBe(2);
    expect(parsed?.limit).toBe(20);
    expect(parsed?.totals.inputTokens).toBe(1200);
    expect(parsed?.totals.reportedMessages).toBe(3);
    expect(parsed?.models[0]?.model).toBe('claude-sonnet-4');
    expect(parsed?.providers[0]?.provider).toBe('line-a');
    expect(parsed?.providers[0]?.inputTokens).toBe(1200);
    expect(parsed?.tools[0]?.tool).toBe('fs_read');
    expect(parsed?.tools[0]?.calls).toBe(4);
    expect(parsed?.tools[0]?.failed).toBe(1);
    expect(parsed?.rows[0]?.session).toBe('s_usage');
    expect(parsed?.rows[0]?.contextTokens).toBe(1500);
    expect('cost' in (parsed ?? {})).toBe(false);
  });

  it('returns null when the reply has no totals object', () => {
    expect(parseUsageOverview(reply({ totals: null }))).toBeNull();
    expect(parseUsageOverview({})).toBeNull();
    expect(parseUsageOverview(null)).toBeNull();
  });

  it('drops malformed rows instead of inventing sessions', () => {
    const parsed = parseUsageOverview(
      reply({
        rows: [{ session: '' }, { session: 's_ok', inputTokens: 5 }],
        models: ['bad', { model: 'm', sessions: 1 }],
        providers: [null, { provider: 'line-a', inputTokens: 9 }],
        tools: ['bad', { tool: 'shell', calls: 2, failed: 1 }],
        unreadable: ['a', 3],
      }),
    );
    expect(parsed?.rows.map((row) => row.session)).toEqual(['s_ok']);
    expect(parsed?.models.map((model) => model.model)).toEqual(['m']);
    expect(parsed?.providers.map((provider) => provider.provider)).toEqual(['line-a']);
    expect(parsed?.providers[0]?.inputTokens).toBe(9);
    expect(parsed?.tools.map((tool) => tool.tool)).toEqual(['shell']);
    expect(parsed?.unreadable).toEqual(['a']);
    expect(parsed?.rows[0]?.inputTokens).toBe(5);
  });

  it('parses a single-session usage row without inventing money', () => {
    const usage = parseUsage({
      session: 's1',
      model: 'm',
      turns: 2,
      reportedMessages: 1,
      inputTokens: 10,
      outputTokens: 4,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      contextTokens: 14,
      compactions: 0,
    });
    expect(usage).toEqual({
      session: 's1',
      model: 'm',
      turns: 2,
      reportedMessages: 1,
      inputTokens: 10,
      outputTokens: 4,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      contextTokens: 14,
      compactions: 0,
    });
    expect(parseUsage({ session: '' })).toBeNull();
  });
});