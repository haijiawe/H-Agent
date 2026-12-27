import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AgentClient } from '../../api/core/client';
import type { UsageOverview } from '../../api/control/usage';
import { interact, mount, waitFor, type Mounted } from '../../test/render';
import { UsageOverviewSection } from './UsageOverviewSection';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

function overview(overrides: Partial<UsageOverview> = {}): UsageOverview {
  return {
    sessions: 2,
    unreadable: ['future'],
    truncated: false,
    omitted: 1,
    limit: 1,
    totals: {
      turns: 4,
      reportedMessages: 3,
      inputTokens: 1200,
      outputTokens: 300,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      compactions: 0,
    },
    models: [
      {
        model: '',
        sessions: 1,
        turns: 1,
        reportedMessages: 1,
        inputTokens: 200,
        outputTokens: 100,
        cacheReadTokens: 0,
        cacheWriteTokens: 0,
      },
      {
        model: 'claude-sonnet-4',
        sessions: 1,
        turns: 3,
        reportedMessages: 2,
        inputTokens: 1000,
        outputTokens: 200,
        cacheReadTokens: 0,
        cacheWriteTokens: 0,
      },
    ],
    providers: [
      {
        provider: '',
        sessions: 1,
        turns: 1,
        reportedMessages: 1,
        inputTokens: 200,
        outputTokens: 100,
        cacheReadTokens: 0,
        cacheWriteTokens: 0,
      },
      {
        provider: 'line-a',
        sessions: 1,
        turns: 3,
        reportedMessages: 2,
        inputTokens: 1000,
        outputTokens: 200,
        cacheReadTokens: 0,
        cacheWriteTokens: 0,
      },
    ],
    tools: [
      { tool: 'fs_read', sessions: 2, calls: 3, failed: 0 },
      { tool: 'shell', sessions: 1, calls: 1, failed: 1 },
    ],
    rows: [
      {
        session: 's_usage',
        model: 'claude-sonnet-4',
        turns: 3,
        reportedMessages: 2,
        inputTokens: 1000,
        outputTokens: 200,
        cacheReadTokens: 0,
        cacheWriteTokens: 0,
        contextTokens: 1300,
        compactions: 0,
      },
    ],
    ...overrides,
  };
}

describe('UsageOverviewSection', () => {
  it('renders totals, model groups, session rows and what was left out', async () => {
    const client = {
      usageOverview: vi.fn(() => Promise.resolve(overview())),
    } as unknown as AgentClient;
    live = mount(<UsageOverviewSection client={client} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-usage-summary"]') !== null);

    const container = live.container;
    expect(container.querySelector('[data-testid="settings-usage-summary"]')?.textContent).toContain('2');
    expect(container.querySelector('[data-testid="settings-usage-totals"]')?.textContent).toContain('1,200');
    expect(container.querySelector('[data-testid="settings-usage-models"]')?.textContent).toContain('未标注');
    expect(container.querySelector('[data-testid="settings-usage-models"]')?.textContent).toContain(
      'claude-sonnet-4',
    );
    expect(container.querySelector('[data-testid="settings-usage-providers"]')?.textContent).toContain(
      'line-a',
    );
    expect(container.querySelector('[data-testid="settings-usage-providers"]')?.textContent).toContain('1,000');
    expect(container.querySelector('[data-testid="settings-usage-tools"]')?.textContent).toContain('fs_read');
    expect(container.querySelector('[data-testid="settings-usage-tools"]')?.textContent).toContain('shell');
    expect(container.querySelector('[data-testid="settings-usage-rows"]')?.textContent).toContain('s_usage');
    expect(container.querySelector('[data-testid="settings-usage-rows"]')?.textContent).toContain('1,300');
    expect(container.querySelector('[data-testid="settings-usage-unreadable"]')?.textContent).toContain('future');
    expect(container.querySelector('[data-testid="settings-usage-omitted"]')?.textContent).toContain('1');
  });

  it('keeps the last totals visible when a re-read fails', async () => {
    const usageOverview = vi
      .fn<NonNullable<AgentClient['usageOverview']>>()
      .mockResolvedValueOnce(overview())
      .mockRejectedValueOnce(new Error('connection reset'));
    const client = { usageOverview } as unknown as AgentClient;
    live = mount(<UsageOverviewSection client={client} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-usage-summary"]') !== null);

    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('[data-testid="settings-usage-refresh"]')?.click();
    });
    await waitFor(() => live!.container.querySelector('[data-testid="settings-usage-error"]') !== null);

    expect(usageOverview).toHaveBeenCalledTimes(2);
    expect(live.container.querySelector('[data-testid="settings-usage-error"]')?.textContent).toContain(
      'connection reset',
    );
    expect(live.container.querySelector('[data-testid="settings-usage-summary"]')).not.toBeNull();
  });

  it('says the reply is unusable instead of painting zeroes', async () => {
    const client = {
      usageOverview: vi.fn(() => Promise.resolve(null)),
    } as unknown as AgentClient;
    live = mount(<UsageOverviewSection client={client} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-usage-unusable"]') !== null);
    expect(live.container.querySelector('[data-testid="settings-usage-summary"]')).toBeNull();
  });

  it('says the reply is unusable when the client has no overview method', async () => {
    const client = {} as unknown as AgentClient;
    live = mount(<UsageOverviewSection client={client} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-usage-unusable"]') !== null);
  });
});