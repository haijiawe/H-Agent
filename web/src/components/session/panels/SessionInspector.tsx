// Raw session-log inspector: pages through `GET /api/sessions/{id}/events`, keeps
// the verbatim event objects, and filters by type or text. Filtering happens on
// the server (`type` / `q` query parameters), so the browser only holds the
// matching window instead of scanning a truncated local page. Live updates are
// pushed over the session event stream instead of polled.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { JSX } from 'react';
import type { AgentApi, EventsFilter } from '../../../api/core/client';
import {
  subscribeSessionEvents,
  type EventStreamState,
  type SubscribeSessionEvents,
} from '../../../api/core/eventStream';
import { t as ui } from '../../../i18n';
import './inspector-panel.css';

export interface SessionInspectorProps {
  api: AgentApi;
  sessionId: string;
  onClose(): void;
  /** Open focused on this raw event seq, loading the page that contains it. */
  focusSeq?: number;
  /** Test seam: replace the WebSocket-backed push subscription. */
  subscribeEvents?: SubscribeSessionEvents;
}

interface InspectorEvent {
  key: string;
  seq: number;
  type: string;
  ts: number;
  raw: unknown;
}

const PAGE = 200;
const SEARCH_DEBOUNCE_MS = 220;
const CATCH_UP_PAGES = 20;

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function normalizeEvent(raw: unknown): InspectorEvent {
  const row = asRecord(raw) ?? {};
  const seqNumber = typeof row.seq === 'number' ? row.seq : Number(row.seq);
  const tsNumber = typeof row.ts === 'number' ? row.ts : Number(row.ts);
  const seq = Number.isFinite(seqNumber) ? seqNumber : 0;
  const ts = Number.isFinite(tsNumber) ? tsNumber : 0;
  const type = typeof row.type === 'string' ? row.type : '';
  const id = typeof row.id === 'string' ? row.id : '';
  return { key: id !== '' ? `${String(seq)}:${id}` : String(seq), seq, type, ts, raw };
}

function mergeEvents(existing: readonly InspectorEvent[], incoming: readonly InspectorEvent[]): InspectorEvent[] {
  const seen = new Set(existing.map((row) => row.key));
  const next = existing.slice();
  for (const row of incoming) {
    if (seen.has(row.key)) continue;
    seen.add(row.key);
    next.push(row);
  }
  next.sort((left, right) => left.seq - right.seq);
  return next;
}

function filterOf(type: string, query: string): EventsFilter | undefined {
  const filter: EventsFilter = {};
  if (type !== 'all') filter.type = type;
  const trimmed = query.trim();
  if (trimmed !== '') filter.q = trimmed;
  return filter.type === undefined && filter.q === undefined ? undefined : filter;
}

function matchesFilter(row: InspectorEvent, type: string, query: string): boolean {
  if (type !== 'all' && row.type !== type) return false;
  const needle = query.trim().toLowerCase();
  if (needle === '') return true;
  if (String(row.seq).includes(needle)) return true;
  if (row.type.toLowerCase().includes(needle)) return true;
  return searchText(row).toLowerCase().includes(needle);
}

function deriveTypes(rows: readonly InspectorEvent[]): string[] {
  const unique = new Set<string>();
  for (const row of rows) {
    if (row.type !== '') unique.add(row.type);
  }
  return [...unique].sort();
}

function failureText(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

function timeText(ts: number): string {
  if (!Number.isFinite(ts) || ts <= 0) return '—';
  return new Date(ts).toLocaleTimeString([], { hour12: false });
}

function fullTimeText(ts: number): string {
  if (!Number.isFinite(ts) || ts <= 0) return ui('时间未记录');
  return new Date(ts).toLocaleString();
}

function searchText(row: InspectorEvent): string {
  try {
    return JSON.stringify(row.raw) ?? '';
  } catch {
    return '';
  }
}

interface LastLoad {
  sessionId: string;
  type: string;
  query: string;
}

export function SessionInspector({
  api,
  sessionId,
  onClose,
  focusSeq,
  subscribeEvents,
}: SessionInspectorProps): JSX.Element {
  const [events, setEvents] = useState<InspectorEvent[]>([]);
  const [allTypes, setAllTypes] = useState<string[]>([]);
  const [logLastSeq, setLogLastSeq] = useState(0);
  const [loadedUpTo, setLoadedUpTo] = useState(0);
  const [hasOlder, setHasOlder] = useState(false);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [olderLoading, setOlderLoading] = useState(false);
  const [newerLoading, setNewerLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [tailError, setTailError] = useState<string | null>(null);
  const [focusMissed, setFocusMissed] = useState<number | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  const [filterType, setFilterType] = useState('all');
  const [query, setQuery] = useState('');
  const [debouncedQuery, setDebouncedQuery] = useState('');
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [follow, setFollow] = useState(false);
  const [copied, setCopied] = useState(false);
  const [streamKey, setStreamKey] = useState(0);
  const [streamState, setStreamState] = useState<EventStreamState | 'idle'>('idle');

  const aliveRef = useRef(true);
  const loadedUpToRef = useRef(0);
  const logLastSeqRef = useRef(0);
  const cursorRef = useRef(0);
  const requestGenRef = useRef(0);
  const olderBusyRef = useRef(false);
  const newerBusyRef = useRef(false);
  const followRef = useRef(false);
  const filterRef = useRef({ type: 'all', query: '' });
  const lastLoadRef = useRef<LastLoad | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);

  followRef.current = follow;
  filterRef.current = { type: filterType, query: debouncedQuery };

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  const loadLatest = useCallback(
    async (type: string, appliedQuery: string, initial: boolean, focusAt?: number): Promise<void> => {
      const gen = ++requestGenRef.current;
      const focus =
        initial && focusAt !== undefined && Number.isFinite(focusAt) && focusAt > 0
          ? Math.floor(focusAt)
          : null;
      if (initial) {
        setLoading(true);
        setEvents([]);
        setSelectedKey(null);
        setHasOlder(false);
        setAllTypes([]);
        setFollow(false);
        setStreamKey(0);
        setStreamState('idle');
        setTailError(null);
        setFocusMissed(null);
      } else {
        setRefreshing(true);
      }
      setError(null);
      setTailError(null);
      try {
        const page = await api.events(
          sessionId,
          0,
          PAGE,
          focus === null ? Number.MAX_SAFE_INTEGER : focus + 1,
          filterOf(type, appliedQuery),
        );
        if (!aliveRef.current || gen !== requestGenRef.current) return;
        const rows = page.events
          .map(normalizeEvent)
          .filter((row) => row.seq > 0)
          .sort((left, right) => left.seq - right.seq);
        const focused = focus === null ? null : rows.find((row) => row.seq === focus) ?? null;
        setEvents(rows);
        // The server sends every type in the log regardless of the active
        // filter; an older server without `types` falls back to a local union.
        if (page.types !== undefined) {
          setAllTypes(page.types.slice().sort());
        } else {
          setAllTypes((previous) => {
            const merged = new Set<string>(previous);
            for (const typeName of deriveTypes(rows)) merged.add(typeName);
            return [...merged].sort();
          });
        }
        setLogLastSeq(page.lastSeq);
        logLastSeqRef.current = page.lastSeq;
        // Opening a filtered page lands on the log tail; a focused open lands
        // on the requested event's page so newer events stay loadable on demand.
        const upTo = focus === null ? page.lastSeq : (rows.length > 0 ? rows[rows.length - 1]!.seq : page.lastSeq);
        setLoadedUpTo(upTo);
        loadedUpToRef.current = upTo;
        cursorRef.current = page.lastSeq;
        // A filtered page returns every matching row up to `lastSeq`; when the
        // page is not full there cannot be an earlier matching row, so `from`
        // (the first *matching* seq) must not be used to offer paging.
        const filtered = type !== 'all' || appliedQuery.trim() !== '';
        setHasOlder(rows.length > 0 && (filtered ? rows.length >= PAGE : page.from > 1));
        const lastKey = rows.length > 0 ? rows[rows.length - 1]!.key : null;
        setSelectedKey(focus === null ? lastKey : (focused?.key ?? lastKey));
        setFocusMissed(focus !== null && focused === null ? focus : null);
        lastLoadRef.current = { sessionId, type, query: appliedQuery };
        setStreamKey((value) => value + 1);
      } catch (failure: unknown) {
        if (!aliveRef.current || gen !== requestGenRef.current) return;
        if (initial) setError(failureText(failure));
        else setTailError(failureText(failure));
      } finally {
        if (gen === requestGenRef.current) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [api, sessionId],
  );

  // Reset the panel and open on the newest page (or the requested focused
  // event) whenever the session, focus target or explicit refresh changes.
  useEffect(() => {
    requestGenRef.current += 1;
    olderBusyRef.current = false;
    newerBusyRef.current = false;
    loadedUpToRef.current = 0;
    logLastSeqRef.current = 0;
    cursorRef.current = 0;
    lastLoadRef.current = null;
    setFilterType('all');
    setQuery('');
    setDebouncedQuery('');
    void loadLatest('all', '', true, focusSeq);
    return () => {
      requestGenRef.current += 1;
    };
  }, [reloadKey, sessionId, loadLatest, focusSeq]);

  // Bring the selected event into view when the list is taller than the pane
  // (a focused open may land deep in the loaded page).
  useEffect(() => {
    if (loading || selectedKey === null) return;
    const row = listRef.current?.querySelector<HTMLElement>('[aria-selected="true"]');
    if (row !== null && row !== undefined && typeof row.scrollIntoView === 'function') {
      row.scrollIntoView({ block: 'nearest' });
    }
  }, [loading, selectedKey]);

  // Debounce free-text search before asking the server; type changes are
  // immediate and share the same filtered reload path below.
  useEffect(() => {
    const next = query.trim();
    if (next === debouncedQuery) return;
    const timer = window.setTimeout(() => setDebouncedQuery(next), SEARCH_DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [query, debouncedQuery]);

  useEffect(() => {
    if (loading) return;
    const last = lastLoadRef.current;
    if (last === null) return;
    if (
      last.sessionId === sessionId &&
      last.type === filterType &&
      last.query === debouncedQuery
    ) {
      return;
    }
    void loadLatest(filterType, debouncedQuery, false);
  }, [filterType, debouncedQuery, loading, loadLatest, sessionId]);

  const loadOlder = useCallback(async (): Promise<void> => {
    if (olderBusyRef.current) return;
    const before = events[0]?.seq;
    if (before === undefined) return;
    const gen = requestGenRef.current;
    olderBusyRef.current = true;
    setOlderLoading(true);
    setTailError(null);
    try {
      const page = await api.events(
        sessionId,
        0,
        PAGE,
        before,
        filterOf(filterType, debouncedQuery),
      );
      if (!aliveRef.current || gen !== requestGenRef.current) return;
      const incoming = page.events
        .map(normalizeEvent)
        .filter((row) => row.seq > 0);
      if (page.types !== undefined) setAllTypes(page.types.slice().sort());
      setEvents((previous) => mergeEvents(previous, incoming));
      setHasOlder(page.from > 1 && incoming.length > 0);
    } catch (failure: unknown) {
      if (aliveRef.current && gen === requestGenRef.current) setTailError(failureText(failure));
    } finally {
      olderBusyRef.current = false;
      if (aliveRef.current) setOlderLoading(false);
    }
  }, [api, debouncedQuery, events, filterType, sessionId]);

  const loadNewer = useCallback(async (): Promise<void> => {
    if (newerBusyRef.current) return;
    const after = loadedUpToRef.current;
    const gen = requestGenRef.current;
    newerBusyRef.current = true;
    setNewerLoading(true);
    setTailError(null);
    try {
      const page = await api.events(
        sessionId,
        after,
        PAGE,
        undefined,
        filterOf(filterType, debouncedQuery),
      );
      if (!aliveRef.current || gen !== requestGenRef.current) return;
      const nextTail = Math.max(logLastSeqRef.current, page.lastSeq);
      logLastSeqRef.current = nextTail;
      setLogLastSeq(nextTail);
      const incoming = page.events
        .map(normalizeEvent)
        .filter((row) => row.seq > 0);
      if (incoming.length > 0) {
        setEvents((previous) => mergeEvents(previous, incoming));
        setSelectedKey((previous) => previous ?? incoming[incoming.length - 1]!.key);
      }
      const lastIncoming = incoming.length > 0 ? incoming[incoming.length - 1]!.seq : 0;
      const next = Math.max(after, page.nextAfter, lastIncoming);
      loadedUpToRef.current = next;
      setLoadedUpTo(next);
      cursorRef.current = Math.max(cursorRef.current, next);
      setTailError(null);
    } catch (failure: unknown) {
      if (aliveRef.current && gen === requestGenRef.current) setTailError(failureText(failure));
    } finally {
      newerBusyRef.current = false;
      if (aliveRef.current) setNewerLoading(false);
    }
  }, [api, debouncedQuery, filterType, sessionId]);

  // When follow is switched on after a pause, pull any matching events the
  // stream saw while paused before letting live appends take over.
  useEffect(() => {
    if (!follow || loading) return;
    let cancelled = false;
    const gen = requestGenRef.current;
    void (async () => {
      for (let pageIndex = 0; pageIndex < CATCH_UP_PAGES; pageIndex += 1) {
        const after = loadedUpToRef.current;
        const tail = logLastSeqRef.current;
        if (after >= tail) return;
        let page;
        try {
          page = await api.events(
            sessionId,
            after,
            PAGE,
            undefined,
            filterOf(filterType, debouncedQuery),
          );
        } catch (failure: unknown) {
          if (!cancelled && aliveRef.current && gen === requestGenRef.current) {
            setTailError(failureText(failure));
          }
          return;
        }
        if (cancelled || !aliveRef.current || gen !== requestGenRef.current) return;
        const incoming = page.events.map(normalizeEvent).filter((row) => row.seq > 0);
        if (incoming.length > 0) {
          setEvents((previous) => mergeEvents(previous, incoming));
          setSelectedKey((previous) => previous ?? incoming[incoming.length - 1]!.key);
        }
        const nextTail = Math.max(logLastSeqRef.current, page.lastSeq);
        logLastSeqRef.current = nextTail;
        setLogLastSeq(nextTail);
        const lastIncoming = incoming.length > 0 ? incoming[incoming.length - 1]!.seq : 0;
        const next = Math.max(after, page.nextAfter, lastIncoming);
        if (next <= after) return;
        const advanced = Math.max(loadedUpToRef.current, next);
        loadedUpToRef.current = advanced;
        setLoadedUpTo(advanced);
        cursorRef.current = Math.max(cursorRef.current, advanced);
        if (next >= nextTail) return;
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [follow, loading, api, sessionId, filterType, debouncedQuery]);

  // Push subscription. Reconnects after every reload/filter change from the new
  // tail cursor so events appended while the page request was in flight are
  // replayed by the server backlog instead of being lost.
  useEffect(() => {
    if (loading || error !== null || streamKey === 0) return;
    const subscribe = subscribeEvents ?? subscribeSessionEvents;
    let disposed = false;
    setStreamState('connecting');
    const close = subscribe(
      sessionId,
      () => cursorRef.current,
      (raw) => {
        if (disposed) return;
        const row = normalizeEvent(raw);
        if (row.seq <= 0 || row.seq <= cursorRef.current) return;
        cursorRef.current = row.seq;
        if (row.seq > logLastSeqRef.current) {
          logLastSeqRef.current = row.seq;
          setLogLastSeq(row.seq);
        }
        if (!followRef.current) return;
        loadedUpToRef.current = Math.max(loadedUpToRef.current, row.seq);
        setLoadedUpTo(loadedUpToRef.current);
        if (!matchesFilter(row, filterRef.current.type, filterRef.current.query)) return;
        setEvents((previous) => mergeEvents(previous, [row]));
        setSelectedKey((previous) => previous ?? row.key);
      },
      (state) => {
        if (!disposed) setStreamState(state);
      },
    );
    return () => {
      disposed = true;
      close();
    };
  }, [subscribeEvents, sessionId, loading, error, streamKey]);

  const hasNewer = logLastSeq > loadedUpTo;

  const types = useMemo(() => {
    if (allTypes.length > 0) return allTypes;
    return deriveTypes(events);
  }, [allTypes, events]);

  const selected = useMemo(
    () => events.find((row) => row.key === selectedKey) ?? null,
    [events, selectedKey],
  );
  const selectedJson = useMemo(() => {
    if (selected === null) return '';
    try {
      return JSON.stringify(selected.raw, null, 2);
    } catch {
      return String(selected.raw);
    }
  }, [selected]);

  async function copyJson(): Promise<void> {
    if (selectedJson === '') return;
    try {
      await navigator.clipboard.writeText(selectedJson);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      setCopied(false);
    }
  }

  function retryInitial(): void {
    setReloadKey((value) => value + 1);
  }

  const hasFilter = filterType !== 'all' || debouncedQuery !== '';

  return (
    <section className="hs-insp" aria-label={ui('会话检查器')} data-testid="inspector-panel">
      <header className="hs-insp-head">
        <span className="hs-insp-heading">{ui('会话检查器')}</span>
        <button
          type="button"
          className={`hs-insp-follow${follow ? ' is-on' : ''}`}
          aria-pressed={follow}
          data-testid="inspector-follow"
          disabled={loading || error !== null}
          onClick={() => setFollow((value) => !value)}
          title={ui('通过会话事件流实时推送')}
        >
          {follow ? ui('实时跟随中') : ui('实时跟随')}
        </button>
        <button
          type="button"
          className="hs-insp-refresh"
          data-testid="inspector-refresh"
          disabled={loading}
          onClick={() => {
            setFollow(false);
            retryInitial();
          }}
        >
          {loading ? ui('读取中…') : ui('刷新')}
        </button>
        <button type="button" className="hs-insp-close" onClick={onClose}>{ui('收起')}</button>
      </header>

      {error !== null ? (
        <div className="hs-insp-body">
          <div className="hs-insp-error" role="alert">
            <p>{ui('读不出来：{v1}', { v1: error })}</p>
            <button type="button" className="hs-insp-retry" onClick={retryInitial}>{ui('再试一次')}</button>
          </div>
        </div>
      ) : loading ? (
        <div className="hs-insp-body">
          <p className="hs-insp-idle">{ui('读取事件日志…')}</p>
        </div>
      ) : logLastSeq === 0 && events.length === 0 ? (
        <div className="hs-insp-body">
          <p className="hs-insp-idle" data-testid="inspector-empty">{ui('这个会话还没有事件。')}</p>
        </div>
      ) : (
        <>
          <div className="hs-insp-toolbar">
            <input
              className="hs-insp-search"
              type="search"
              value={query}
              aria-label={ui('搜索事件')}
              placeholder={ui('搜索 seq、类型或内容')}
              onChange={(event) => setQuery(event.target.value)}
            />
            <select
              className="hs-insp-type"
              value={filterType}
              aria-label={ui('按类型筛选')}
              onChange={(event) => setFilterType(event.target.value)}
            >
              <option value="all">{ui('全部类型')}</option>
              {types.map((type) => (
                <option key={type} value={type}>{type}</option>
              ))}
            </select>
            <span className="hs-insp-count" data-testid="inspector-count">
              {refreshing
                ? ui('读取中…')
                : ui('显示 {shown} 条 · 最新 seq {seq}', {
                    shown: String(events.length),
                    seq: String(logLastSeq),
                  })}
            </span>
          </div>
          {focusMissed === null ? null : (
            <p className="hs-insp-warning" data-testid="inspector-focus-missing">
              {ui('没有找到事件 #{v1}，已显示最近的事件。', { v1: String(focusMissed) })}
            </p>
          )}
          {tailError === null ? null : (
            <p className="hs-insp-warning" role="alert">{ui('读取失败：{v1}', { v1: tailError })}</p>
          )}
          {follow ? (
            <p className="hs-insp-follow-note" data-testid="inspector-stream-state">
              {streamState === 'live'
                ? ui('实时推送中：新事件到达时自动追加。')
                : streamState === 'offline'
                  ? ui('实时连接已断开，正在重连…')
                  : ui('正在连接实时推送…')}
            </p>
          ) : null}
          <div className="hs-insp-main">
            <div
              className="hs-insp-list"
              role="listbox"
              aria-label={ui('事件列表')}
              data-testid="inspector-list"
              ref={listRef}
            >
              {hasOlder ? (
                <button
                  type="button"
                  className="hs-insp-more"
                  data-testid="inspector-older"
                  disabled={olderLoading || refreshing}
                  onClick={() => void loadOlder()}
                >
                  {olderLoading ? ui('加载中…') : ui('加载更早的事件')}
                </button>
              ) : null}
              {events.length === 0 ? (
                <p className="hs-insp-idle" data-testid="inspector-no-match">
                  {hasFilter ? ui('没有匹配的事件。') : ui('这个会话还没有事件。')}
                </p>
              ) : (
                events.map((row) => (
                  <button
                    key={row.key}
                    type="button"
                    role="option"
                    aria-selected={row.key === selectedKey}
                    className={`hs-insp-row${row.key === selectedKey ? ' is-on' : ''}`}
                    data-testid={`inspector-event-${row.seq}`}
                    onClick={() => {
                      setSelectedKey(row.key);
                      setCopied(false);
                    }}
                  >
                    <span className="hs-insp-seq mo-mono">#{row.seq}</span>
                    <span className="hs-insp-row-type mo-mono" title={row.type}>{row.type || ui('未知类型')}</span>
                    <span className="hs-insp-ts mo-mono" title={fullTimeText(row.ts)}>{timeText(row.ts)}</span>
                  </button>
                ))
              )}
              {hasNewer ? (
                <button
                  type="button"
                  className="hs-insp-more is-new"
                  data-testid="inspector-newer"
                  disabled={newerLoading}
                  onClick={() => void loadNewer()}
                >
                  {newerLoading ? ui('加载中…') : ui('有新事件 · 加载新事件')}
                </button>
              ) : null}
            </div>
            <div className="hs-insp-detail" data-testid="inspector-detail">
              {selected === null ? (
                <p className="hs-insp-idle">{ui('选择一条事件查看原始 JSON。')}</p>
              ) : (
                <>
                  <div className="hs-insp-detail-head">
                    <div className="hs-insp-detail-meta">
                      <span className="hs-insp-seq mo-mono">#{selected.seq}</span>
                      <span className="hs-insp-detail-type mo-mono">{selected.type || ui('未知类型')}</span>
                      <span className="hs-insp-detail-time">{fullTimeText(selected.ts)}</span>
                    </div>
                    <button type="button" className="hs-insp-copy" onClick={() => void copyJson()}>
                      {copied ? ui('已复制') : ui('复制 JSON')}
                    </button>
                  </div>
                  <pre className="hs-insp-json mo-mono" data-testid="inspector-json">{selectedJson}</pre>
                </>
              )}
            </div>
          </div>
        </>
      )}
    </section>
  );
}