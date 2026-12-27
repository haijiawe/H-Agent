import { describe, expect, it, vi } from 'vitest';
import type { AgentApi } from '../../api/core/client';
import type { Event } from '../../api/core/events';
import type { EventsPage } from '../../api/core/protocol';
import type { SubscribeSessionEvents } from '../../api/core/eventStream';
import { interact, mount, waitFor } from '../../test/render';
import { HostTrajectoryPanel } from './HostWorkPanels';

function ev(seq: number, type: string, payload: unknown, turn = 1, step = 0): Event {
  return {
    v: 1,
    seq,
    id: `e${String(seq)}`,
    ts: 1_700_000_000_000 + seq,
    session: 's-1',
    turn,
    step,
    type,
    payload,
  } as Event;
}

function traceEvents(): Event[] {
  return [
    ev(1, 'turn/start', { number: 1 }, 1),
    ev(2, 'step/start', { index: 0 }, 1, 0),
    ev(3, 'tool/call', { callId: 'c1', tool: 'fs.read', args: { path: 'a.txt' } }, 1, 0),
    ev(4, 'tool/result', { callId: 'c1', ok: true, output: 'ok' }, 1, 0),
    ev(5, 'step/end', { index: 0, reason: 'tool_use' }, 1, 0),
    ev(6, 'turn/end', { reason: 'completed' }, 1),
  ];
}

const subscribe: SubscribeSessionEvents = (_sessionId, _after, _onEvent, onState) => {
  onState?.('live');
  return () => {};
};

function fakeEventsApi(rows: readonly Event[]): {
  api: AgentApi;
  eventsMock: ReturnType<typeof vi.fn>;
} {
  const lastSeq = rows.length > 0 ? rows[rows.length - 1]!.seq : 0;
  const eventsMock = vi.fn(
    async (
      _id: string,
      after: number,
      _limit?: number,
      before?: number,
    ): Promise<EventsPage> => {
      const matching = rows.filter(
        (row) => row.seq > after && (before === undefined || row.seq < before),
      );
      const last = matching[matching.length - 1];
      return {
        sessionId: 's-1',
        from: matching[0]?.seq ?? 0,
        to: last?.seq ?? 0,
        lastSeq,
        nextAfter: last?.seq ?? lastSeq,
        events: matching,
        types: [...new Set(rows.map((row) => row.type))].sort(),
      };
    },
  );
  return { api: { events: eventsMock } as unknown as AgentApi, eventsMock };
}

describe('HostTrajectoryPanel', () => {
  it('opens the raw event inspector focused on the selected trace node', async () => {
    const { api, eventsMock } = fakeEventsApi(traceEvents());
    const view = mount(
      <HostTrajectoryPanel sessionId="s-1" api={api} subscribeEvents={subscribe} />,
    );

    await waitFor(() => view.container.querySelector('.exec-node-tool .exec-node-card') !== null);
    interact(() => {
      view.container.querySelector<HTMLButtonElement>('.exec-node-tool .exec-node-card')?.click();
    });
    const open = view.container.querySelector<HTMLButtonElement>('.exec-open-event');
    expect(open?.textContent).toContain('查看原始事件 #3');
    interact(() => {
      open?.click();
    });

    await waitFor(() => view.container.querySelector('[data-testid="inspector-event-3"]') !== null);
    expect(eventsMock).toHaveBeenCalledWith('s-1', 0, 200, 4, undefined);
    const dialog = view.container.querySelector('[role="dialog"]');
    expect(dialog?.getAttribute('aria-label')).toBe('会话检查器');
    expect(
      view.container.querySelector('[data-testid="inspector-event-3"]')?.getAttribute('aria-selected'),
    ).toBe('true');
    expect(view.container.querySelector('[data-testid="inspector-json"]')?.textContent).toContain(
      '"type": "tool/call"',
    );

    interact(() => {
      view.container.querySelector<HTMLButtonElement>('.hs-insp-close')?.click();
    });
    expect(view.container.querySelector('[role="dialog"]')).toBeNull();
    expect(view.container.querySelector('.mo-host-trajectory')).not.toBeNull();
    view.unmount();
  });
});