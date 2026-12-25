// Shared state for reading a child agent's session log. Both the classic
// SubagentWindow and the board's in-place subagent conversation page from zero
// and poll only while the child is running; this hook owns that lifecycle so
// the two surfaces cannot drift apart on reset, dedup, or polling rules.
import { useCallback, useEffect, useRef, useState } from 'react';
import type { RefObject } from 'react';
import type { AgentApi } from '../../api/core/client';
import type { Event } from '../../api/core/events';
import { readSubagentLog } from './subagentLog';

/** How often a running child's log is re-read while the tab is visible. */
export const SUBAGENT_POLL_MS = 2500;

export interface SubagentLog {
  events: Event[];
  loading: boolean;
  error: string | null;
  truncated: boolean;
  /** Server cursor after the last successful page; used when sending a follow-up. */
  cursor: RefObject<number>;
  /** Re-read the log now (e.g. right after prompting or interrupting a child). */
  reload: () => void;
}

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/**
 * Load and optionally poll one child's transcript.
 *
 * `live` is either a fixed flag or a predicate over the events loaded so far
 * (a log's own `session/end` may settle the child before the row snapshot
 * does). `onChildChange` lets a caller clear state that lives beside the log
 * (draft, prompting flag, ...); it is kept in a ref so the reset effect still
 * runs only when `childId` changes.
 */
export function useSubagentLog(
  api: AgentApi,
  childId: string,
  live: boolean | ((events: readonly Event[]) => boolean),
  onChildChange?: () => void,
): SubagentLog {
  const [events, setEvents] = useState<Event[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const cursor = useRef(0);
  const onChildChangeRef = useRef(onChildChange);
  onChildChangeRef.current = onChildChange;

  useEffect(() => {
    cursor.current = 0;
    setEvents([]);
    setLoading(true);
    setError(null);
    setTruncated(false);
    setAttempt(0);
    onChildChangeRef.current?.();
  }, [childId]);

  useEffect(() => {
    let alive = true;
    readSubagentLog(api, childId, cursor.current).then(
      (batch) => {
        if (!alive) return;
        cursor.current = batch.next;
        if (batch.events.length > 0) {
          setEvents((previous) => {
            if (previous.length === 0) return batch.events;
            const seen = new Set(previous.map((event) => event.seq));
            const fresh = batch.events.filter((event) => !seen.has(event.seq));
            return fresh.length === 0 ? previous : [...previous, ...fresh];
          });
        }
        if (batch.truncated) setTruncated(true);
        setLoading(false);
        setError(null);
      },
      (cause: unknown) => {
        if (!alive) return;
        setLoading(false);
        setError(errorText(cause));
      },
    );
    return () => {
      alive = false;
    };
  }, [api, childId, attempt]);

  // Only a running child gets polled. A finished log is a page of history, not
  // a live feed, and polling it would fold the whole file every few seconds for
  // an answer that cannot change.
  const running = typeof live === 'function' ? live(events) : live;
  useEffect(() => {
    if (!running) return undefined;
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') {
        setAttempt((value) => value + 1);
      }
    }, SUBAGENT_POLL_MS);
    return () => {
      window.clearInterval(timer);
    };
  }, [running, childId]);

  const reload = useCallback((): void => setAttempt((value) => value + 1), []);

  return { events, loading, error, truncated, cursor, reload };
}