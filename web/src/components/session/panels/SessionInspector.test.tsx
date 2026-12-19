import { describe, expect, it, vi } from 'vitest';
import type { AgentApi } from '../../../api/core/client';
import type { EventsPage } from '../../../api/core/protocol';
import { interact, mount, waitFor } from '../../../test/render';
import { SessionInspector } from './SessionInspector';

const events = [
  { v: 1, seq: 1, id: 'a1', ts: 1730000000000, session: 's-1', type: 'session/start', payload: { title: 'Start' } },
  { v: 1, seq: 2, id: 'a2', ts: 1730000001000, session: 's-1', type: 'tool/call', payload: { tool: 'fs_read', note: 'needle in payload' } },
  { v: 1, seq: 3, id: 'a3', ts: 1730000002000, session: 's-1', turn: 1, type: 'assistant/delta', payload: { text: 'hi' } },
  { v: 1, seq: 4, id: 'a4', ts: 1730000003000, session: 's-1', turn: 1, type: 'turn/end', payload: { reason: 'complete' } },
];
const newest = { v: 1, seq: 5, id: 'a5', ts: 1730000004000, session: 's-1', turn: 2, type: 'turn/start', payload: { text: 'next' } };

function page(from: number, to: number, list: unknown[], lastSeq = 4, nextAfter = to): EventsPage {
  return { sessionId: 's-1', from, to, lastSeq, events: list, nextAfter };
}

function fakeApi(overrides: Partial<AgentApi> = {}): AgentApi {
  return {
    events: vi.fn(async (_id: string, after: number, _limit?: number, before?: number) => {
      if (before !== undefined) {
        if (before >= Number.MAX_SAFE_INTEGER) return page(3, 4, [events[2], events[3]], 4, 4);
        if (before === 3) return page(1, 2, [events[0], events[1]], 4, 2);
        return page(0, 0, [], 4, 4);
      }
      if (after === 4) return page(5, 5, [newest], 5, 5);
      return page(0, 0, [], 5, after);
    }),
    ...overrides,
  } as unknown as AgentApi;
}

describe('SessionInspector', () => {
  it('opens on the newest page, shows raw JSON and filters by type and text', async () => {
    const api = fakeApi();
    const onClose = vi.fn();
    const view = mount(<SessionInspector api={api} sessionId="s-1" onClose={onClose} />);

    await waitFor(() => view.container.querySelector('[data-testid="inspector-list"]') !== null);
    expect(view.container.querySelector('[data-testid="inspector-count"]')?.textContent).toBe(
      '显示 2 / 2 条 · 最新 seq 4',
    );
    // The newest event is selected by default, with its verbatim JSON on disk.
    const json = view.container.querySelector('[data-testid="inspector-json"]')?.textContent ?? '';
    expect(json).toContain('"type": "turn/end"');
    expect(json).toContain('"reason": "complete"');
    expect(view.container.querySelector('[data-testid="inspector-event-4"]')?.getAttribute('aria-selected')).toBe('true');

    // Selecting an older loaded row swaps the detail pane.
    interact(() => {
      view.container.querySelector<HTMLButtonElement>('[data-testid="inspector-event-3"]')?.click();
    });
    expect(view.container.querySelector('[data-testid="inspector-json"]')?.textContent).toContain('assistant/delta');

    // Load the earlier page and prepend it in order.
    interact(() => {
      view.container.querySelector<HTMLButtonElement>('[data-testid="inspector-older"]')?.click();
    });
    await waitFor(() => view.container.querySelector('[data-testid="inspector-event-1"]') !== null);
    expect(view.container.querySelector('[data-testid="inspector-older"]')).toBeNull();
    expect(view.container.querySelector('[data-testid="inspector-count"]')?.textContent).toBe(
      '显示 4 / 4 条 · 最新 seq 4',
    );

    // Type filter narrows the list without losing the log.
    const select = view.container.querySelector<HTMLSelectElement>('.hs-insp-type')!;
    interact(() => {
      select.value = 'tool/call';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(view.container.querySelectorAll('.hs-insp-row')).toHaveLength(1);
    expect(view.container.querySelector('[data-testid="inspector-count"]')?.textContent).toBe(
      '显示 1 / 4 条 · 最新 seq 4',
    );
    expect(view.container.textContent).toContain('显示 1 / 4 条');

    // Text search looks inside the raw event JSON, not just the row label.
    interact(() => {
      select.value = 'all';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    const search = view.container.querySelector<HTMLInputElement>('.hs-insp-search')!;
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      setter?.call(search, 'needle in payload');
      search.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(view.container.querySelectorAll('.hs-insp-row')).toHaveLength(1);
    expect(view.container.querySelector('[data-testid="inspector-event-2"]')).not.toBeNull();

    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      setter?.call(search, 'no-such-thing');
      search.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(view.container.querySelector('[data-testid="inspector-no-match"]')).not.toBeNull();

    const close = view.container.querySelector<HTMLButtonElement>('.hs-insp-close');
    interact(() => close?.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('follows live and appends events that arrive after the loaded tail', async () => {
    const api = fakeApi();
    const view = mount(<SessionInspector api={api} sessionId="s-1" onClose={() => {}} />);
    await waitFor(() => view.container.querySelector('[data-testid="inspector-list"]') !== null);

    const follow = view.container.querySelector<HTMLButtonElement>('[data-testid="inspector-follow"]')!;
    interact(() => follow.click());
    await waitFor(() => view.container.querySelector('[data-testid="inspector-event-5"]') !== null);
    expect(view.container.querySelector('[data-testid="inspector-count"]')?.textContent).toBe(
      '显示 3 / 3 条 · 最新 seq 5',
    );
    expect(view.container.textContent).toContain('每 2 秒自动拉取新事件。');
    expect(api.events).toHaveBeenCalledWith('s-1', 4, 200);

    // Turning follow off stops the polling loop.
    interact(() => follow.click());
    expect(follow.getAttribute('aria-pressed')).toBe('false');
    view.unmount();
  });

  it('shows an empty-log state, a load failure and a retry that recovers', async () => {
    const empty = { events: vi.fn(async () => page(0, 0, [], 0, 0)) } as unknown as AgentApi;
    const view = mount(<SessionInspector api={empty} sessionId="s-1" onClose={() => {}} />);
    await waitFor(() => view.container.querySelector('[data-testid="inspector-empty"]') !== null);
    expect(view.container.textContent).toContain('这个会话还没有事件。');
    view.unmount();

    const calls: number[] = [];
    const flaky = {
      events: vi.fn(async () => {
        calls.push(1);
        if (calls.length === 1) throw new Error('log unreadable');
        return page(3, 4, [events[2], events[3]], 4, 4);
      }),
    } as unknown as AgentApi;
    const failing = mount(<SessionInspector api={flaky} sessionId="s-1" onClose={() => {}} />);
    await waitFor(() => failing.container.querySelector('[role="alert"]') !== null);
    expect(failing.container.textContent).toContain('log unreadable');
    interact(() => {
      failing.container.querySelector<HTMLButtonElement>('.hs-insp-retry')?.click();
    });
    await waitFor(() => failing.container.querySelector('[data-testid="inspector-list"]') !== null);
    expect(failing.container.querySelector('[role="alert"]')).toBeNull();
    failing.unmount();
  });

  it('reports an error when loading older events fails without dropping the loaded list', async () => {
    const eventsMock = vi.fn(async (_id: string, _after: number, _limit?: number, before?: number) => {
      if (before !== undefined) {
        if (before >= Number.MAX_SAFE_INTEGER) return page(3, 4, [events[2], events[3]], 4, 4);
        throw new Error('older page failed');
      }
      return page(0, 0, [], 4, _after);
    });
    const api = { events: eventsMock } as unknown as AgentApi;
    const view = mount(<SessionInspector api={api} sessionId="s-1" onClose={() => {}} />);
    await waitFor(() => view.container.querySelector('[data-testid="inspector-list"]') !== null);
    interact(() => {
      view.container.querySelector<HTMLButtonElement>('[data-testid="inspector-older"]')?.click();
    });
    await waitFor(() => view.container.querySelector('.hs-insp-warning') !== null);
    expect(view.container.textContent).toContain('older page failed');
    expect(view.container.querySelectorAll('.hs-insp-row')).toHaveLength(2);
    view.unmount();
  });
});