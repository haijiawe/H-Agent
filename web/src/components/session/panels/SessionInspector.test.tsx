import { describe, expect, it, vi } from 'vitest';
import type { AgentApi, EventsFilter } from '../../../api/core/client';
import type { EventsPage } from '../../../api/core/protocol';
import type { EventStreamState, SubscribeSessionEvents } from '../../../api/core/eventStream';
import { interact, mount, waitFor } from '../../../test/render';
import { SessionInspector } from './SessionInspector';

const events = [
  { v: 1, seq: 1, id: 'a1', ts: 1730000000000, session: 's-1', type: 'session/start', payload: { title: 'Start' } },
  { v: 1, seq: 2, id: 'a2', ts: 1730000001000, session: 's-1', type: 'tool/call', payload: { tool: 'fs_read', note: 'needle in payload' } },
  { v: 1, seq: 3, id: 'a3', ts: 1730000002000, session: 's-1', turn: 1, type: 'assistant/delta', payload: { text: 'hi' } },
  { v: 1, seq: 4, id: 'a4', ts: 1730000003000, session: 's-1', turn: 1, type: 'turn/end', payload: { reason: 'complete' } },
];
const newest = { v: 1, seq: 5, id: 'a5', ts: 1730000004000, session: 's-1', turn: 2, type: 'turn/start', payload: { text: 'next' } };
const allTypes = ['assistant/delta', 'session/start', 'tool/call', 'turn/end'];

function page(
  from: number,
  to: number,
  list: unknown[],
  lastSeq = 4,
  nextAfter = to,
  types = allTypes,
): EventsPage {
  return { sessionId: 's-1', from, to, lastSeq, events: list, nextAfter, types };
}

function matches(raw: unknown, filter?: EventsFilter): boolean {
  if (filter === undefined) return true;
  const record = raw as Record<string, unknown>;
  if (filter.type !== undefined && record.type !== filter.type) return false;
  if (filter.q !== undefined && !JSON.stringify(raw).toLowerCase().includes(filter.q.toLowerCase())) {
    return false;
  }
  return true;
}

function filteredPage(
  all: readonly unknown[],
  lastSeq: number,
  after: number,
  before: number | undefined,
  limit: number,
  filter?: EventsFilter,
): EventsPage {
  const sorted = all
    .map((raw) => raw as { seq: number })
    .slice()
    .sort((left, right) => left.seq - right.seq);
  let rows = sorted.filter((row) => matches(row, filter));
  if (before !== undefined) {
    if (before >= Number.MAX_SAFE_INTEGER) {
      rows = rows.slice(-limit);
    } else {
      rows = rows.filter((row) => row.seq < before).slice(-limit);
    }
    const nextAfter = rows.length > 0 ? rows[rows.length - 1]!.seq : lastSeq;
    return page(
      rows.length > 0 ? rows[0]!.seq : 0,
      rows.length > 0 ? rows[rows.length - 1]!.seq : 0,
      rows,
      lastSeq,
      nextAfter,
      allTypes,
    );
  }
  rows = rows.filter((row) => row.seq > after).slice(0, limit);
  const from = rows.length > 0 ? rows[0]!.seq : 0;
  const to = rows.length > 0 ? rows[rows.length - 1]!.seq : 0;
  const nextAfter = rows.length === 0
    ? lastSeq
    : rows.length < limit
      ? lastSeq
      : to;
  return page(from, to, rows, lastSeq, nextAfter, allTypes);
}

function fakeApi(): { api: AgentApi; eventsMock: ReturnType<typeof vi.fn> } {
  const eventsMock = vi.fn(
    async (
      _id: string,
      after: number,
      limit = 200,
      before?: number,
      filter?: EventsFilter,
    ) => {
      // Simulate a truncated initial window (newest two) so older paging is
      // exercised even though the fixture log is short.
      if (before !== undefined && before >= Number.MAX_SAFE_INTEGER && filter === undefined) {
        return page(3, 4, [events[2], events[3]], 4, 4, allTypes);
      }
      return filteredPage(events, 4, after, before, limit, filter);
    },
  );
  return { api: { events: eventsMock } as unknown as AgentApi, eventsMock };
}

interface FakePush {
  subscribe: SubscribeSessionEvents;
  emit: (raw: unknown) => void;
  setState: (state: EventStreamState) => void;
  after: () => number | null;
  closed: () => boolean;
}

function fakePush(): FakePush {
  let listener: ((raw: unknown) => void) | null = null;
  let stateListener: ((state: EventStreamState) => void) | null = null;
  let afterFn: (() => number) | null = null;
  let closed = false;
  const subscribe: SubscribeSessionEvents = (_sessionId, after, onEvent, onState) => {
    afterFn = after;
    listener = onEvent;
    stateListener = onState ?? null;
    onState?.('live');
    return () => {
      closed = true;
    };
  };
  return {
    subscribe,
    emit: (raw) => {
      interact(() => listener?.(raw));
    },
    setState: (state) => {
      interact(() => stateListener?.(state));
    },
    after: () => (afterFn === null ? null : afterFn()),
    closed: () => closed,
  };
}

describe('SessionInspector', () => {
  it('opens on the newest page, shows raw JSON and filters on the server by type and text', async () => {
    const { api, eventsMock } = fakeApi();
    const push = fakePush();
    const onClose = vi.fn();
    const view = mount(
      <SessionInspector
        api={api}
        sessionId="s-1"
        onClose={onClose}
        subscribeEvents={push.subscribe}
      />,
    );

    await waitFor(() => view.container.querySelector('[data-testid="inspector-list"]') !== null);
    expect(view.container.querySelector('[data-testid="inspector-count"]')?.textContent).toBe(
      '显示 2 条 · 最新 seq 4',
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
      '显示 4 条 · 最新 seq 4',
    );

    // Type filter goes to the server; the picker still lists every type from `types`.
    const select = view.container.querySelector<HTMLSelectElement>('.hs-insp-type')!;
    interact(() => {
      select.value = 'tool/call';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await waitFor(() => view.container.querySelectorAll('.hs-insp-row').length === 1);
    expect(view.container.querySelector('[data-testid="inspector-event-2"]')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="inspector-older"]')).toBeNull();
    expect(view.container.querySelector('[data-testid="inspector-count"]')?.textContent).toBe(
      '显示 1 条 · 最新 seq 4',
    );
    expect(eventsMock).toHaveBeenLastCalledWith('s-1', 0, 200, Number.MAX_SAFE_INTEGER, {
      type: 'tool/call',
    });
    const options = Array.from(select.querySelectorAll('option')).map((o) => o.value);
    expect(options).toEqual(['all', ...allTypes]);

    // Text search is debounced and sent as `q`; it looks inside the raw JSON.
    interact(() => {
      select.value = 'all';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await waitFor(() => view.container.querySelectorAll('.hs-insp-row').length === 2);
    const search = view.container.querySelector<HTMLInputElement>('.hs-insp-search')!;
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      setter?.call(search, 'needle in payload');
      search.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await waitFor(
      () => view.container.querySelector('[data-testid="inspector-event-2"]') !== null
        && view.container.querySelectorAll('.hs-insp-row').length === 1,
    );
    expect(view.container.querySelector('[data-testid="inspector-event-2"]')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="inspector-older"]')).toBeNull();
    expect(eventsMock).toHaveBeenLastCalledWith('s-1', 0, 200, Number.MAX_SAFE_INTEGER, {
      q: 'needle in payload',
    });

    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      setter?.call(search, 'no-such-thing');
      search.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await waitFor(() => view.container.querySelector('[data-testid="inspector-no-match"]') !== null);
    expect(view.container.textContent).toContain('最新 seq 4');

    const close = view.container.querySelector<HTMLButtonElement>('.hs-insp-close');
    interact(() => close?.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('opens focused on a requested event and can load newer events afterwards', async () => {
    const { api, eventsMock } = fakeApi();
    const push = fakePush();
    const view = mount(
      <SessionInspector
        api={api}
        sessionId="s-1"
        focusSeq={2}
        onClose={() => {}}
        subscribeEvents={push.subscribe}
      />,
    );

    await waitFor(() => view.container.querySelector('[data-testid="inspector-event-2"]') !== null);
    expect(eventsMock).toHaveBeenCalledWith('s-1', 0, 200, 3, undefined);
    expect(view.container.querySelector('[data-testid="inspector-event-2"]')?.getAttribute('aria-selected')).toBe('true');
    expect(view.container.querySelector('[data-testid="inspector-json"]')?.textContent).toContain('needle in payload');
    expect(view.container.querySelector('[data-testid="inspector-focus-missing"]')).toBeNull();
    expect(view.container.querySelector('[data-testid="inspector-newer"]')).not.toBeNull();

    interact(() => {
      view.container.querySelector<HTMLButtonElement>('[data-testid="inspector-newer"]')?.click();
    });
    await waitFor(() => view.container.querySelector('[data-testid="inspector-event-4"]') !== null);
    expect(eventsMock).toHaveBeenLastCalledWith('s-1', 2, 200, undefined, undefined);
    expect(view.container.querySelector('[data-testid="inspector-newer"]')).toBeNull();
    view.unmount();
  });

  it('says when the requested event is not in the log', async () => {
    const { api } = fakeApi();
    const push = fakePush();
    const view = mount(
      <SessionInspector
        api={api}
        sessionId="s-1"
        focusSeq={99}
        onClose={() => {}}
        subscribeEvents={push.subscribe}
      />,
    );

    await waitFor(() => view.container.querySelector('[data-testid="inspector-list"]') !== null);
    const missing = view.container.querySelector('[data-testid="inspector-focus-missing"]');
    expect(missing?.textContent).toContain('#99');
    expect(view.container.querySelector('[data-testid="inspector-event-4"]')?.getAttribute('aria-selected')).toBe('true');
    view.unmount();
  });

  it('follows live over the pushed event stream without polling', async () => {
    const { api, eventsMock } = fakeApi();
    const push = fakePush();
    const view = mount(
      <SessionInspector api={api} sessionId="s-1" onClose={() => {}} subscribeEvents={push.subscribe} />,
    );
    await waitFor(() => view.container.querySelector('[data-testid="inspector-list"]') !== null);
    const callsAfterLoad = eventsMock.mock.calls.length;

    const follow = view.container.querySelector<HTMLButtonElement>('[data-testid="inspector-follow"]')!;
    interact(() => follow.click());
    expect(view.container.textContent).toContain('实时推送中：新事件到达时自动追加。');
    expect(eventsMock.mock.calls.length).toBe(callsAfterLoad);

    // A pushed event appends immediately; no fetch is issued.
    push.emit(newest);
    await waitFor(() => view.container.querySelector('[data-testid="inspector-event-5"]') !== null);
    expect(eventsMock.mock.calls.length).toBe(callsAfterLoad);
    expect(view.container.querySelector('[data-testid="inspector-count"]')?.textContent).toBe(
      '显示 3 条 · 最新 seq 5',
    );

    // A dropped socket is surfaced; reconnect state recovers.
    push.setState('offline');
    expect(view.container.textContent).toContain('实时连接已断开，正在重连…');
    push.setState('live');
    expect(view.container.textContent).toContain('实时推送中');

    // Turning follow off keeps the socket open but stops auto-appending.
    interact(() => follow.click());
    push.emit({ ...newest, seq: 6, id: 'a6', type: 'tool/call' });
    await waitFor(() => view.container.querySelector('[data-testid="inspector-newer"]') !== null);
    expect(view.container.querySelector('[data-testid="inspector-event-6"]')).toBeNull();
    view.unmount();
    expect(push.closed()).toBe(true);
  });

  it('keeps paused pushes as a badge and loads them on demand from the server', async () => {
    const eventsMock = vi.fn(async (_id: string, after: number, _limit?: number, before?: number) => {
      if (before !== undefined) return page(3, 4, [events[2], events[3]], 4, 4);
      if (after === 4) return page(5, 5, [newest], 5, 5);
      return page(0, 0, [], 4, after);
    });
    const api = { events: eventsMock } as unknown as AgentApi;
    const push = fakePush();
    const view = mount(
      <SessionInspector api={api} sessionId="s-1" onClose={() => {}} subscribeEvents={push.subscribe} />,
    );
    await waitFor(() => view.container.querySelector('[data-testid="inspector-list"]') !== null);
    push.emit(newest);
    await waitFor(() => view.container.querySelector('[data-testid="inspector-newer"]') !== null);
    expect(view.container.querySelector('[data-testid="inspector-event-5"]')).toBeNull();

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="inspector-newer"]')?.click());
    await waitFor(() => view.container.querySelector('[data-testid="inspector-event-5"]') !== null);
    expect(eventsMock).toHaveBeenLastCalledWith('s-1', 4, 200, undefined, undefined);
    expect(view.container.querySelector('[data-testid="inspector-newer"]')).toBeNull();
    view.unmount();
  });

  it('shows an empty-log state, a load failure and a retry that recovers', async () => {
    const empty = {
      events: vi.fn(async () => page(0, 0, [], 0, 0, [])),
    } as unknown as AgentApi;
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