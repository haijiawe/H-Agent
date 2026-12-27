// Shared controller for the durable session inbox.
//
// Both the composer-adjacent QueueDock and the utility InboxPanel read the
// same log-backed queue, reload on the same WebSocket refresh key, and run the
// same write-then-re-read commands. Keeping that in one hook means the two
// surfaces cannot drift on error handling, polling fallback or busy state.
import { useCallback, useEffect, useRef, useState } from 'react';
import type { AgentApi } from '../../api/core/client';
import type { InboxQueue, InboxReport } from '../../api/control/inbox';

function failureText(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

export interface InboxController {
  report: InboxReport | null;
  /** Last failure from reading the fold; cleared by a successful read. */
  loadError: string | null;
  /** Last failure from a command; cleared when the next command starts. */
  actionError: string | null;
  busyId: string | null;
  movingId: string | null;
  pausing: boolean;
  load(): Promise<void>;
  cancel(id: string): Promise<boolean>;
  move(id: string, toIndex: number, toQueue?: InboxQueue): Promise<boolean>;
  edit(id: string, text: string): Promise<boolean>;
  steer(id: string): Promise<boolean>;
  pause(next: boolean): Promise<boolean>;
}

type BusyKind = 'busy' | 'moving' | 'pausing';

/**
 * @param refreshKey bumped by every `agent/inbox` row delivered over the
 *   session stream; a change re-reads immediately instead of waiting for the
 *   fallback interval.
 */
export function useInboxController(
  api: AgentApi | null,
  sessionId: string | null,
  refreshKey = 0,
  pollMs = 4000,
): InboxController {
  const [report, setReport] = useState<InboxReport | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [movingId, setMovingId] = useState<string | null>(null);
  const [pausing, setPausing] = useState(false);
  const live = useRef(true);
  const active = api !== null && sessionId !== null;

  const load = useCallback(async (): Promise<void> => {
    if (api === null || sessionId === null) return;
    try {
      const next = await api.inbox(sessionId);
      if (!live.current) return;
      setReport(next);
      setLoadError(null);
    } catch (failure: unknown) {
      if (live.current) setLoadError(failureText(failure));
    }
  }, [api, sessionId]);

  useEffect(() => {
    live.current = true;
    setReport(null);
    setLoadError(null);
    setActionError(null);
    setBusyId(null);
    setMovingId(null);
    setPausing(false);
    if (!active) return () => { live.current = false; };
    void load();
    // The stream bumps refreshKey for live rows; this interval only covers a
    // disconnected stream or a missed frame.
    const timer = window.setInterval(() => void load(), pollMs);
    return () => {
      live.current = false;
      window.clearInterval(timer);
    };
  }, [active, load, pollMs, sessionId]);

  useEffect(() => {
    if (active && refreshKey !== 0) void load();
  }, [active, load, refreshKey]);

  const perform = useCallback(
    async (
      kind: BusyKind,
      id: string | null,
      action: () => Promise<unknown>,
    ): Promise<boolean> => {
      if (api === null || sessionId === null) return false;
      if (kind === 'busy') setBusyId(id);
      else if (kind === 'moving') setMovingId(id);
      else setPausing(true);
      setActionError(null);
      let ok = true;
      try {
        await action();
      } catch (failure: unknown) {
        ok = false;
        if (live.current) setActionError(failureText(failure));
      }
      // Re-read on both outcomes: another process may have claimed a row while
      // the request was in flight, and the log is the only source of truth.
      await load();
      if (live.current) {
        if (kind === 'busy') setBusyId(null);
        else if (kind === 'moving') setMovingId(null);
        else setPausing(false);
      }
      return ok;
    },
    [api, load, sessionId],
  );

  const cancel = useCallback(
    (id: string) =>
      api === null || sessionId === null
        ? Promise.resolve(false)
        : perform('busy', id, () => api.cancelInbox(sessionId, id)),
    [api, perform, sessionId],
  );
  const move = useCallback(
    (id: string, toIndex: number, toQueue?: InboxQueue) =>
      api === null || sessionId === null
        ? Promise.resolve(false)
        : perform('moving', id, () =>
            toQueue === undefined
              ? api.moveInbox(sessionId, id, toIndex)
              : api.moveInbox(sessionId, id, toIndex, toQueue),
          ),
    [api, perform, sessionId],
  );
  const edit = useCallback(
    (id: string, text: string) =>
      api === null || sessionId === null
        ? Promise.resolve(false)
        : perform('busy', id, () => api.editInbox(sessionId, id, text)),
    [api, perform, sessionId],
  );
  const steer = useCallback(
    (id: string) =>
      api === null || sessionId === null
        ? Promise.resolve(false)
        : perform('busy', id, () => api.steerInbox(sessionId, id)),
    [api, perform, sessionId],
  );
  const pause = useCallback(
    (next: boolean) =>
      api === null || sessionId === null
        ? Promise.resolve(false)
        : perform('pausing', null, () => api.pauseInbox(sessionId, next)),
    [api, perform, sessionId],
  );

  return {
    report,
    loadError,
    actionError,
    busyId,
    movingId,
    pausing,
    load,
    cancel,
    move,
    edit,
    steer,
    pause,
  };
}