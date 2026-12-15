import { describe, expect, it, vi } from 'vitest';
import type { HaijiaweApi } from '../../api/core/client';
import type { SubagentRow } from '../../api/collaboration/subagents';
import { interact, mount, waitFor } from '../../test/render';
import { SubagentWindow } from './SubagentWindow';

function child(overrides: Partial<SubagentRow> = {}): SubagentRow {
  return {
    sessionId: 'child-a',
    name: 'agent-1',
    mode: 'one-shot',
    path: 'lead/agent-1',
    depth: 1,
    children: [],
    ...overrides,
  };
}

function event(seq: number, type: string, payload: unknown): Record<string, unknown> {
  return {
    v: 1,
    seq,
    id: `e${String(seq)}`,
    ts: 1_000 + seq,
    session: 'child-a',
    type,
    payload,
  };
}

function fakeApi(
  batches: readonly unknown[][],
): { api: HaijiaweApi; calls: Array<[string, number, number]> } {
  const calls: Array<[string, number, number]> = [];
  const events = vi.fn(async (id: string, after: number, limit: number) => {
    calls.push([id, after, limit]);
    const batch = batches[Math.min(calls.length - 1, batches.length - 1)] ?? [];
    const rows = batch.filter(
      (row) => typeof row === 'object' && row !== null && Number((row as { seq?: unknown }).seq) > after,
    );
    const last = rows.reduce<number>(
      (highest, row) => Math.max(highest, Number((row as { seq?: unknown }).seq) || 0),
      after,
    );
    return {
      sessionId: id,
      from: rows.length === 0 ? 0 : after + 1,
      to: last,
      lastSeq: Math.max(after, last),
      events: rows,
      nextAfter: last,
    };
  });
  return { api: { events } as unknown as HaijiaweApi, calls };
}

describe('SubagentWindow', () => {
  it('reads the child log and shows its conversation beside the parent', async () => {
    const { api, calls } = fakeApi([
      [
        event(1, 'user/message', { text: 'child question' }),
        event(2, 'assistant/message', { text: 'child answer' }),
      ],
    ]);
    const view = mount(
      <SubagentWindow api={api} child={child()} live={false} onClose={() => undefined} />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('child question'));
    expect(view.container.textContent).toContain('child answer');
    expect(view.container.querySelector('.subagent-window-title')?.textContent).toBe('agent-1');
    expect(calls[0]).toEqual(['child-a', 0, 1000]);
    expect(view.container.querySelector('.subagent-window')?.getAttribute('role')).toBe('dialog');
    view.unmount();
  });

  it('does not repeat a catalog diagnostic once the child log is readable', async () => {
    const { api } = fakeApi([[event(1, 'user/message', { text: 'readable answer' })]]);
    const view = mount(
      <SubagentWindow
        api={api}
        child={child({
          diagnostic: {
            kind: 'unavailable',
            detail: 'C:\\temp\\sessions\\child-a.jsonl: no session log for this child',
          },
        })}
        live={false}
        onClose={() => undefined}
      />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('readable answer'));
    const meta = view.container.querySelector('.subagent-window-meta')?.textContent ?? '';
    expect(meta).toContain('lead/agent-1');
    expect(meta).toContain('已结束');
    expect(meta).not.toContain('no session log');
    expect(meta).not.toContain('C:\\temp');
    view.unmount();
  });

  it('stops calling a child live when its own log says it ended', async () => {
    const { api } = fakeApi([
      [
        event(1, 'user/message', { text: 'done question' }),
        event(2, 'assistant/message', { text: 'done answer' }),
        event(3, 'session/end', {}),
      ],
    ]);
    const view = mount(
      <SubagentWindow api={api} child={child()} live onClose={() => undefined} />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('done answer'));
    const meta = view.container.querySelector('.subagent-window-meta')?.textContent ?? '';
    expect(meta).toContain('已结束');
    expect(meta).not.toContain('运行中');
    expect(view.container.textContent).not.toContain('自动刷新');
    view.unmount();
  });

  it('refreshes from the last seq instead of rereading the whole log', async () => {
    const { api, calls } = fakeApi([
      [event(1, 'user/message', { text: 'first' })],
      [event(2, 'assistant/message', { text: 'second' })],
    ]);
    const view = mount(
      <SubagentWindow api={api} child={child()} live={false} onClose={() => undefined} />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('first'));
    const refresh = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="subagent-window-refresh"]',
    );
    expect(refresh?.textContent).toBe('刷新');
    interact(() => refresh?.click());
    await waitFor(() => (view.container.textContent ?? '').includes('second'));
    expect(calls[1]?.[1]).toBe(1);
    view.unmount();
  });

  it('closes on Escape without touching anything behind it', async () => {
    const { api } = fakeApi([[event(1, 'user/message', { text: 'hi' })]]);
    const onClose = vi.fn();
    const view = mount(
      <SubagentWindow api={api} child={child()} live={false} onClose={onClose} />,
    );
    await waitFor(() => onClose.mock.calls.length === 0);
    interact(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    });
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('fails closed on a log version this reader cannot understand', async () => {
    const { api } = fakeApi([[{ ...event(1, 'user/message', { text: 'hidden' }), v: 2 }]]);
    const view = mount(
      <SubagentWindow api={api} child={child()} live={false} onClose={() => undefined} />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('子代理日志读取失败'));
    expect(view.container.textContent).not.toContain('hidden');
    view.unmount();
  });

  it('reports an unreadable child and offers a retry', async () => {
    const { api } = fakeApi([[]]);
    const events = vi.fn(async () => {
      throw new Error('no such session log');
    });
    const broken = { ...api, events } as unknown as HaijiaweApi;
    const view = mount(
      <SubagentWindow api={broken} child={child()} live={false} onClose={() => undefined} />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('no such session log'));
    expect(view.container.textContent).toContain('日志不可读');
    const refresh = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="subagent-window-refresh"]',
    );
    expect(refresh?.disabled).toBe(false);
    view.unmount();
  });
});
