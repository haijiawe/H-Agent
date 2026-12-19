// Raw session-log inspector: pages through `GET /api/sessions/{id}/events`, keeps
// the verbatim event objects, and lets the reader filter by type or text. It
// never rewrites history into a view model, so what is shown here is exactly
// what `events-v1` put on disk.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { JSX } from 'react';
import type { AgentApi } from '../../../api/core/client';
import { t as ui } from '../../../i18n';
import './inspector-panel.css';

export interface SessionInspectorProps {
  api: AgentApi;
  sessionId: string;
  onClose(): void;
}

interface InspectorEvent {
  key: string;
  seq: number;
  type: string;
  ts: number;
  raw: unknown;
}

const PAGE = 200;
const FOLLOW_MS = 2000;

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function normalizeEvent(raw: unknown, index: number): InspectorEvent {
  const row = asRecord(raw) ?? {};
  const seqNumber = typeof row.seq === 'number' ? row.seq : Number(row.seq);
  const tsNumber = typeof row.ts === 'number' ? row.ts : Number(row.ts);
  const seq = Number.isFinite(seqNumber) ? seqNumber : index + 1;
  const ts = Number.isFinite(tsNumber) ? tsNumber : 0;
  const type = typeof row.type === 'string' ? row.type : '';
  const id = typeof row.id === 'string' ? row.id : '';
  return { key: id !== '' ? `${String(seq)}:${id}` : `${String(seq)}:${String(index)}`, seq, type, ts, raw };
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

export function SessionInspector({ api, sessionId, onClose }: SessionInspectorProps): JSX.Element {
  const [events, setEvents] = useState<InspectorEvent[]>([]);
  const [logLastSeq, setLogLastSeq] = useState(0);
  const [loadedUpTo, setLoadedUpTo] = useState(0);
  const [hasOlder, setHasOlder] = useState(false);
  const [loading, setLoading] = useState(true);
  const [olderLoading, setOlderLoading] = useState(false);
  const [newerLoading, setNewerLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [tailError, setTailError] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  const [filterType, setFilterType] = useState('all');
  const [query, setQuery] = useState('');
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [follow, setFollow] = useState(false);
  const [copied, setCopied] = useState(false);

  const aliveRef = useRef(true);
  const loadedUpToRef = useRef(0);
  const olderBusyRef = useRef(false);
  const newerBusyRef = useRef(false);

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  // Latest page: `before` with a ceiling beyond any real seq returns the tail
  // of the log in ascending order, which is what an inspector opens on.
  useEffect(() => {
    let live = true;
    setLoading(true);
    setError(null);
    setTailError(null);
    setEvents([]);
    setSelectedKey(null);
    setHasOlder(false);
    setFilterType('all');
    setQuery('');
    setFollow(false);
    olderBusyRef.current = false;
    newerBusyRef.current = false;
    loadedUpToRef.current = 0;
    api.events(sessionId, 0, PAGE, Number.MAX_SAFE_INTEGER).then(
      (page) => {
        if (!live || !aliveRef.current) return;
        const rows = page.events.map(normalizeEvent).sort((left, right) => left.seq - right.seq);
        setEvents(rows);
        setLogLastSeq(page.lastSeq);
        const maxSeq = rows.length > 0 ? rows[rows.length - 1]!.seq : 0;
        setLoadedUpTo(maxSeq);
        loadedUpToRef.current = maxSeq;
        setHasOlder(page.from > 1);
        setSelectedKey(rows.length > 0 ? rows[rows.length - 1]!.key : null);
        setLoading(false);
      },
      (failure: unknown) => {
        if (!live || !aliveRef.current) return;
        setError(failureText(failure));
        setLoading(false);
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId, reloadKey]);

  const loadOlder = useCallback(async (): Promise<void> => {
    if (olderBusyRef.current) return;
    const before = events[0]?.seq;
    if (before === undefined) return;
    olderBusyRef.current = true;
    setOlderLoading(true);
    setTailError(null);
    try {
      const page = await api.events(sessionId, 0, PAGE, before);
      if (!aliveRef.current) return;
      const incoming = page.events.map(normalizeEvent);
      setEvents((previous) => mergeEvents(previous, incoming));
      setHasOlder(page.from > 1 && incoming.length > 0);
    } catch (failure: unknown) {
      if (aliveRef.current) setTailError(failureText(failure));
    } finally {
      olderBusyRef.current = false;
      if (aliveRef.current) setOlderLoading(false);
    }
  }, [api, events, sessionId]);

  const loadNewer = useCallback(async (silent: boolean): Promise<void> => {
    if (newerBusyRef.current) return;
    const after = loadedUpToRef.current;
    newerBusyRef.current = true;
    if (!silent) setNewerLoading(true);
    if (!silent) setTailError(null);
    try {
      const page = await api.events(sessionId, after, PAGE);
      if (!aliveRef.current) return;
      setLogLastSeq(page.lastSeq);
      const incoming = page.events.map(normalizeEvent);
      if (incoming.length > 0) {
        setEvents((previous) => mergeEvents(previous, incoming));
        const maxSeq = Math.max(after, ...incoming.map((row) => row.seq));
        loadedUpToRef.current = maxSeq;
        setLoadedUpTo(maxSeq);
        // A newly opened session has no selection yet: land on the newest event.
        setSelectedKey((previous) => previous ?? incoming[incoming.length - 1]!.key);
      }
      if (!silent) setTailError(null);
    } catch (failure: unknown) {
      if (aliveRef.current) setTailError(failureText(failure));
    } finally {
      newerBusyRef.current = false;
      if (aliveRef.current && !silent) setNewerLoading(false);
    }
  }, [api, sessionId]);

  useEffect(() => {
    if (!follow || loading) return;
    void loadNewer(true);
    const timer = window.setInterval(() => {
      void loadNewer(true);
    }, FOLLOW_MS);
    return () => {
      window.clearInterval(timer);
    };
  }, [follow, loading, loadNewer]);

  const hasNewer = logLastSeq > loadedUpTo;

  const types = useMemo(() => {
    const unique = new Set<string>();
    for (const row of events) {
      if (row.type !== '') unique.add(row.type);
    }
    return [...unique].sort();
  }, [events]);

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return events.filter((row) => {
      if (filterType !== 'all' && row.type !== filterType) return false;
      if (needle === '') return true;
      if (String(row.seq).includes(needle)) return true;
      if (row.type.toLowerCase().includes(needle)) return true;
      return searchText(row).toLowerCase().includes(needle);
    });
  }, [events, filterType, query]);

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
          title={ui('每 2 秒拉取新事件')}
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
      ) : events.length === 0 ? (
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
              {ui('显示 {shown} / {total} 条 · 最新 seq {seq}', {
                shown: String(filtered.length),
                total: String(events.length),
                seq: String(logLastSeq),
              })}
            </span>
          </div>
          {tailError === null ? null : (
            <p className="hs-insp-warning" role="alert">{ui('读取失败：{v1}', { v1: tailError })}</p>
          )}
          {follow ? <p className="hs-insp-follow-note">{ui('每 2 秒自动拉取新事件。')}</p> : null}
          <div className="hs-insp-main">
            <div className="hs-insp-list" role="listbox" aria-label={ui('事件列表')} data-testid="inspector-list">
              {hasOlder ? (
                <button
                  type="button"
                  className="hs-insp-more"
                  data-testid="inspector-older"
                  disabled={olderLoading}
                  onClick={() => void loadOlder()}
                >
                  {olderLoading ? ui('加载中…') : ui('加载更早的事件')}
                </button>
              ) : null}
              {filtered.length === 0 ? (
                <p className="hs-insp-idle" data-testid="inspector-no-match">{ui('没有匹配的事件。')}</p>
              ) : (
                filtered.map((row) => (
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
                  onClick={() => void loadNewer(false)}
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