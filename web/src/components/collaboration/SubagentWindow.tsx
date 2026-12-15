// A child agent's own transcript, read in a window beside the parent.
//
// The parent conversation must not be replaced by this: a subagent is something
// the parent delegated to, and the reason to look at it is to understand what
// the parent is waiting for. So this is a right-hand window over the dock, not
// a route change. The parent transcript stays in the centre column and keeps
// its scroll position; closing the window returns to exactly where the reader
// was.
//
// Data comes from the child's own session log through the same `events` route
// the centre column uses. The parent log only records `subagent/catalog` rows,
// so there is no second copy to reconcile. Reads are paged from zero, then
// appended from the last seq; an active child is polled, a settled one is not.
// Unknown event versions fail closed (decodeEvent throws) instead of being
// half-rendered as a conversation that looks complete.
import { useEffect, useMemo, useRef, useState } from 'react';
import type { HaijiaweApi } from '../../api/core/client';
import { decodeEvent, type Event } from '../../api/core/events';
import { describeState, type SubagentRow } from '../../api/collaboration/subagents';
import { compressedBlocks, RowAccumulator } from '../../state/transcript/rows';
import { Transcript } from '../transcript/Transcript';
import { t as ui } from '../../i18n';
import '../../styles/panels/subagent-window.css';

/** One page is the server maximum: a child log is normally far smaller. */
const PAGE_SIZE = 1000;
/** A guard against a pathological child log freezing the reader. */
const MAX_EVENTS = 20_000;
const POLL_MS = 2500;

interface LogBatch {
  events: Event[];
  next: number;
  truncated: boolean;
}

/**
 * Read from `after` to the head, one page at a time. The server's `after` is a
 * seq, not an offset, so a page boundary cannot duplicate a row.
 */
async function readLog(api: HaijiaweApi, child: string, after: number): Promise<LogBatch> {
  const events: Event[] = [];
  let cursor = after;
  let truncated = false;
  for (let page = 0; page < 20; page += 1) {
    const answer = await api.events(child, cursor, PAGE_SIZE);
    for (const raw of answer.events) events.push(decodeEvent(raw));
    if (answer.events.length === 0) break;
    if (answer.nextAfter <= cursor) {
      // A server that cannot advance would otherwise make this loop read the
      // same page twenty times. Trust `lastSeq` and stop; the next poll will
      // ask from the new head.
      cursor = answer.lastSeq;
      break;
    }
    cursor = answer.nextAfter;
    if (cursor >= answer.lastSeq) break;
    if (events.length >= MAX_EVENTS) {
      truncated = true;
      break;
    }
  }
  return { events, next: cursor, truncated };
}

export interface SubagentWindowProps {
  api: HaijiaweApi;
  child: SubagentRow;
  /** True while the child reports itself running: poll for new events. */
  live: boolean;
  onClose(): void;
}

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

export function SubagentWindow({ api, child, live, onClose }: SubagentWindowProps) {
  const [events, setEvents] = useState<Event[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const cursor = useRef(0);
  const closeRef = useRef<HTMLButtonElement | null>(null);

  const childId = child.sessionId;
  const title = child.name ?? child.label ?? child.sessionId;
  // The row is a snapshot from the moment the window opened. A one-shot child
  // may settle while the window is reading, so the log's own `session/end` is
  // the authority for "running" — not the snapshot that said `active`.
  const ended = events.some((event) => event.type === 'session/end');
  const running = live && !ended;

  // A different child is a different log. Resetting here also makes the
  // component safe if a caller ever reuses it without a key.
  useEffect(() => {
    cursor.current = 0;
    setEvents([]);
    setLoading(true);
    setError(null);
    setTruncated(false);
  }, [childId]);

  useEffect(() => {
    let alive = true;
    readLog(api, childId, cursor.current).then(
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
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') setAttempt((value) => value + 1);
    }, POLL_MS);
    return () => {
      window.clearInterval(timer);
    };
  }, [running, childId]);

  // Escape closes the window, matching every other overlay in the app. The
  // parent stays mounted underneath; this listener never touches its state.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [onClose]);

  // Opening the window moves focus into it once. Without this a keyboard user
  // is left on the row behind the overlay and has to guess where they are.
  useEffect(() => {
    closeRef.current?.focus();
  }, []);

  const projection = useMemo(() => {
    if (events.length === 0) return { rows: [], rowKeys: [] as string[] };
    const accumulator = new RowAccumulator();
    accumulator.rebuild(events);
    const head = events[events.length - 1]?.seq ?? 0;
    accumulator.setBlocks(compressedBlocks(events, head));
    return { rows: accumulator.rows, rowKeys: accumulator.rowKeys() };
  }, [events]);

  const state = useMemo(() => {
    if (error !== null) return { label: ui('日志不可读'), tone: 'bad' as const };
    if (loading && events.length === 0) return { label: ui('读取中…'), tone: 'muted' as const };
    if (running) return { label: ui('运行中'), tone: 'live' as const };
    if (ended) return { label: ui('已结束'), tone: 'muted' as const };
    if (child.timing !== undefined) {
      return {
        label: describeState({ ...child, diagnostic: undefined }),
        tone: 'muted' as const,
      };
    }
    // A row is catalogued before its process writes the first line. Once the
    // window has read events, that older "unavailable" diagnostic is stale by
    // definition: the log exists, and this reader is looking at it.
    if (events.length > 0) return { label: ui('已结束'), tone: 'muted' as const };
    if (child.diagnostic !== undefined) return { label: ui('日志尚未写入'), tone: 'muted' as const };
    return { label: ui('等待开始'), tone: 'muted' as const };
  }, [child, ended, error, events.length, running, loading]);

  const meta = (
    <div className="subagent-window-meta">
      <span className="mono subagent-window-path" title={child.sessionId}>
        {child.path}
      </span>
      <span className="subagent-window-mode">{child.mode}</span>
      <span className={`subagent-window-state subagent-window-state-${state.tone}`}>
        {state.label}
      </span>
    </div>
  );

  return (
    <>
      <div
        className="subagent-window-scrim"
        data-testid="subagent-window-scrim"
        aria-hidden="true"
        onClick={onClose}
      />
      <aside
        className="subagent-window"
        data-testid="subagent-window"
        role="dialog"
        aria-modal="false"
        aria-labelledby="subagent-window-title"
      >
        <header className="subagent-window-head">
          <div className="subagent-window-heading">
            <span className="subagent-window-kicker">{ui('子代理对话')}</span>
            <h2 className="subagent-window-title" id="subagent-window-title">
              {title}
            </h2>
            {meta}
          </div>
          <div className="subagent-window-actions">
            <button
              type="button"
              className="button subagent-window-refresh"
              data-testid="subagent-window-refresh"
              disabled={loading}
              onClick={() => {
                setAttempt((value) => value + 1);
              }}
            >
              {loading ? ui('读取中…') : ui('刷新')}
            </button>
            <button
              type="button"
              className="subagent-window-close"
              data-testid="subagent-window-close"
              ref={closeRef}
              aria-label={ui('关闭子代理对话')}
              title={ui('关闭子代理对话')}
              onClick={onClose}
            >
              <span aria-hidden="true">✕</span>
            </button>
          </div>
        </header>

        {error !== null && (
          <p className="banner banner-error subagent-window-error" role="alert" title={error}>
            <span>{ui('子代理日志读取失败')}</span>
            <span className="subagent-window-error-detail">{error}</span>
          </p>
        )}
        {truncated && (
          <p className="subagent-window-note">{ui('这个子代理的日志很长；这里只显示前 {v1} 条事件。', { v1: String(MAX_EVENTS) })}</p>
        )}

        <div className="subagent-window-body" data-testid="subagent-window-transcript">
          {loading && events.length === 0 ? (
            <p className="subagent-window-empty">{ui('读取子代理日志…')}</p>
          ) : events.length === 0 ? (
            <p className="subagent-window-empty">
              {error === null
                ? ui('子代理还没有写下任何事件。')
                : ui('日志不可读；上面的错误说明了原因。')}
            </p>
          ) : (
            <Transcript
              rows={projection.rows}
              rowKeys={projection.rowKeys}
              emptyHint={ui('子代理还没有说话。')}
            />
          )}
        </div>

        <footer className="subagent-window-foot">
          <span>{ui('只读 · 父会话仍在中列')}</span>
          {running ? <span>{ui('运行中，自动刷新')}</span> : null}
        </footer>
      </aside>
    </>
  );
}
