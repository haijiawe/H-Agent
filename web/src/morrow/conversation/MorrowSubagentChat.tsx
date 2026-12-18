// The board's in-place subagent conversation. Clicking a subagent switches the
// centre chat from the parent agent to the child's own transcript; the parent
// chat is restored by switching back. There is no overlay panel.
//
// The child log is the same `events` route the classic window reads. A
// continuable child can receive another turn from the composer; a one-shot
// child is read-only by design (the server refuses prompts on one-shot rows).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { JSX, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { AgentClient, captureToken, type AgentApi } from '../../api/core/client';
import type { Event } from '../../api/core/events';
import { describeState, modeLabel, receiptOfEvents, type SubagentRow } from '../../api/collaboration/subagents';
import { compressedBlocks, RowAccumulator } from '../../state/transcript/rows';
import { Transcript } from '../../components/transcript/Transcript';
import { SUBAGENT_MAX_EVENTS, readSubagentLog } from '../../components/collaboration/subagentLog';
import { t as ui } from '../../i18n';

const POLL_MS = 2500;

/** Whether the log currently has a turn/start without its closing turn/end. */
function openTurn(events: readonly Event[]): boolean {
  let open = false;
  for (const event of events) {
    if (event.type === 'turn/start') open = true;
    else if (event.type === 'turn/end' || event.type === 'session/end') open = false;
  }
  return open;
}

function errorText(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

export interface MorrowSubagentChatProps {
  parentSessionId: string;
  child: SubagentRow;
  onBack: () => void;
  /** Injected in tests; defaults to the current page's client. */
  api?: AgentApi;
}

export function MorrowSubagentChat({
  parentSessionId,
  child,
  onBack,
  api,
}: MorrowSubagentChatProps): JSX.Element {
  const client = useMemo(() => api ?? new AgentClient({ token: captureToken() }), [api]);
  const childId = child.sessionId;
  const continuable = child.mode === 'continuable';

  const [events, setEvents] = useState<Event[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [prompting, setPrompting] = useState(false);
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const [stopping, setStopping] = useState(false);
  const [stopNotice, setStopNotice] = useState<string | null>(null);
  const [stopError, setStopError] = useState<string | null>(null);
  const cursor = useRef(0);
  const promptBase = useRef<number | null>(null);

  // A different child is a different log.
  useEffect(() => {
    cursor.current = 0;
    setEvents([]);
    setLoading(true);
    setError(null);
    setTruncated(false);
    setPrompting(false);
    setDraft('');
    setSending(false);
    setSendError(null);
    setStopping(false);
    setStopNotice(null);
    setStopError(null);
    promptBase.current = null;
  }, [childId]);

  useEffect(() => {
    let alive = true;
    readSubagentLog(client, childId, cursor.current).then(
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
  }, [client, childId, attempt]);

  const lastEvent = events[events.length - 1];
  const terminal = lastEvent?.type === 'session/end';
  const open = openTurn(events);
  const snapshotActive = child.timing?.active === true;
  const hasClosedTurn = events.some((event) => event.type === 'turn/end');
  const running = !terminal && (prompting || open || (snapshotActive && !hasClosedTurn));

  // Fresh events after a follow-up: the new turn's `turn/end` (or a terminal
  // `session/end`) settles the child again.
  useEffect(() => {
    if (!prompting) return;
    const base = promptBase.current ?? 0;
    const fresh = events.filter((event) => event.seq > base);
    if (
      fresh.length > 0 &&
      !openTurn(fresh) &&
      fresh.some((event) => event.type === 'turn/end' || event.type === 'session/end')
    ) {
      setPrompting(false);
      promptBase.current = null;
    }
  }, [events, prompting]);

  useEffect(() => {
    if (!running) return undefined;
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') setAttempt((value) => value + 1);
    }, POLL_MS);
    return () => {
      window.clearInterval(timer);
    };
  }, [running, childId]);

  const projection = useMemo(() => {
    if (events.length === 0) return { rows: [], rowKeys: [] as string[] };
    const accumulator = new RowAccumulator();
    accumulator.rebuild(events);
    const head = events[events.length - 1]?.seq ?? 0;
    accumulator.setBlocks(compressedBlocks(events, head));
    return { rows: accumulator.rows, rowKeys: accumulator.rowKeys() };
  }, [events]);

  // The child's last receipt: read from the events we already polled, so a
  // submission made during this visit appears without a second round trip. The
  // row snapshot is only the first paint, before any event has arrived.
  const receipt = useMemo(
    () => receiptOfEvents(events) ?? child.receipt,
    [events, child.receipt],
  );

  const state = useMemo(() => {
    if (error !== null) return { label: ui('日志不可读'), tone: 'bad' as const };
    if (loading && events.length === 0) return { label: ui('读取中…'), tone: 'muted' as const };
    if (running) return { label: ui('运行中'), tone: 'live' as const };
    // Once the readable log has rows and no turn is open, the child is at rest
    // even if the row snapshot we entered with still said `active: true`.
    if (terminal || events.length > 0) return { label: ui('已结束'), tone: 'muted' as const };
    if (child.timing !== undefined) {
      return { label: describeState({ ...child, diagnostic: undefined }), tone: 'muted' as const };
    }
    if (child.diagnostic !== undefined) return { label: ui('日志尚未写入'), tone: 'muted' as const };
    return { label: ui('等待开始'), tone: 'muted' as const };
  }, [child, error, events.length, loading, running, terminal]);

  const send = useCallback(async (): Promise<void> => {
    const text = draft.trim();
    if (!continuable || text === '' || sending || running) return;
    setSending(true);
    setSendError(null);
    try {
      await client.promptSubagent(parentSessionId, childId, text);
      promptBase.current = cursor.current;
      setPrompting(true);
      setDraft('');
      setAttempt((value) => value + 1);
    } catch (cause) {
      setSendError(errorText(cause));
    } finally {
      setSending(false);
    }
  }, [childId, client, continuable, draft, parentSessionId, running, sending]);

  // Stop a child that is still running. The stop is a request: the server
  // writes the child's cancel marker and its running turn ends at the next
  // boundary; a continuable child can then be given another turn below.
  const stop = useCallback(async (): Promise<void> => {
    if (!running || stopping || parentSessionId === '') return;
    setStopping(true);
    setStopError(null);
    try {
      await client.interruptSubagent(parentSessionId, childId);
      setStopNotice(ui('已请求停止 {v1}', { v1: child.name ?? childId }));
      setAttempt((value) => value + 1);
    } catch (cause) {
      setStopError(errorText(cause));
    } finally {
      setStopping(false);
    }
  }, [child.name, childId, client, parentSessionId, running, stopping]);

  const onComposerKeyDown = (event: ReactKeyboardEvent<HTMLTextAreaElement>): void => {
    if (event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing) return;
    event.preventDefault();
    void send();
  };

  const ready = continuable && !sending && !running && draft.trim() !== '';

  return (
    <div className="bd-subagent-theme bd-subagent-view" data-testid="board-subagent-view">
      <div className="bd-subagent-meta">
        <span className="bd-mini-label">{ui('子代理对话')}</span>
        <span className="mono bd-subagent-path" title={child.sessionId}>{child.path}</span>
        <span className="bd-subagent-mode">{modeLabel(child.mode)}</span>
        <span className={`bd-subagent-state is-${state.tone}`}>{state.label}</span>
        <span className="bd-spacer" />
        {running ? <span className="bd-subagent-live">{ui('自动刷新中')}</span> : null}
        {running && parentSessionId !== '' ? (
          <button
            type="button"
            className="bd-btn bd-subagent-stop"
            data-testid="board-subagent-stop"
            disabled={stopping}
            onClick={() => {
              void stop();
            }}
          >
            {stopping ? ui('停止中…') : ui('停止')}
          </button>
        ) : null}
        <button
          type="button"
          className="bd-link"
          disabled={loading}
          onClick={() => {
            setAttempt((value) => value + 1);
          }}
        >
          {loading ? ui('读取中…') : ui('刷新')}
        </button>
      </div>
      {stopNotice !== null && running ? (
        <p className="bd-subagent-note" role="status">
          {stopNotice}
        </p>
      ) : null}
      {stopError !== null ? (
        <p className="bd-subagent-error" role="alert" title={stopError}>
          {ui('停止失败')}：{stopError}
        </p>
      ) : null}
      {error !== null ? (
        <p className="bd-subagent-error" role="alert" title={error}>
          {ui('子代理日志读取失败')}：{error}
        </p>
      ) : null}
      {truncated ? (
        <p className="bd-subagent-note">
          {ui('这个子代理的日志很长；这里只显示前 {v1} 条事件。', { v1: String(SUBAGENT_MAX_EVENTS) })}
        </p>
      ) : null}
      {receipt === undefined ? null : (
        <section className="bd-subagent-receipt" aria-label={ui('交接回执')}>
          <header className="bd-receipt-head">
            <span className="bd-mini-label">{ui('交接回执')}</span>
            {receipt.next === undefined ? null : (
              <span className="bd-receipt-next">{ui('下一步')}：{receipt.next}</span>
            )}
          </header>
          {receipt.answer === undefined ? null : (
            <p className="bd-receipt-answer">{receipt.answer}</p>
          )}
          <div className="bd-receipt-grid">
            {receipt.evidence === undefined ? null : (
              <div className="bd-receipt-col">
                <span className="bd-receipt-label">{ui('证据')}</span>
                <ul>
                  {receipt.evidence.map((item, index) => (
                    <li key={`evidence-${String(index)}`} title={item.note}>
                      <code>
                        {item.file ?? ui('未知位置')}
                        {item.line === undefined ? '' : `:${String(item.line)}`}
                      </code>
                      {item.note === undefined ? null : <em>{item.note}</em>}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {receipt.tried === undefined ? null : (
              <div className="bd-receipt-col">
                <span className="bd-receipt-label">{ui('试过')}</span>
                <ul>
                  {receipt.tried.map((item, index) => (
                    <li key={`tried-${String(index)}`}>{item}</li>
                  ))}
                </ul>
              </div>
            )}
            {receipt.open === undefined ? null : (
              <div className="bd-receipt-col">
                <span className="bd-receipt-label">{ui('未解')}</span>
                <ul>
                  {receipt.open.map((item, index) => (
                    <li key={`open-${String(index)}`}>{item}</li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        </section>
      )}
      <div className="bd-subagent-transcript">
        {loading && events.length === 0 ? (
          <p className="bd-subagent-empty">{ui('读取子代理日志…')}</p>
        ) : events.length === 0 ? (
          <p className="bd-subagent-empty">
            {error === null ? ui('子代理还没有写下任何事件。') : ui('日志不可读；上面的错误说明了原因。')}
          </p>
        ) : (
          <Transcript
            rows={projection.rows}
            rowKeys={projection.rowKeys}
            emptyHint={ui('子代理还没有说话。')}
          />
        )}
      </div>
      {continuable ? (
        <div className="bd-composer">
          <div className="app-dock">
            <form
              className="bd-subagent-composer"
              onSubmit={(event) => {
                event.preventDefault();
                void send();
              }}
            >
              <textarea
                className="bd-subagent-input"
                value={draft}
                rows={2}
                disabled={running || sending}
                placeholder={
                  running
                    ? ui('子代理正在运行，结束后再发下一轮指令')
                    : ui('给子代理下达下一轮指令…')
                }
                aria-label={ui('给 {v1} 的指令', { v1: child.name ?? childId })}
                onChange={(event) => {
                  setDraft(event.target.value);
                }}
                onKeyDown={onComposerKeyDown}
              />
              <div className="bd-subagent-composer-row">
                <span className="bd-subagent-hint">
                  {running ? ui('运行中…') : ui('Enter 发送 · Shift+Enter 换行')}
                </span>
                <button type="submit" className="bd-btn is-primary" disabled={!ready}>
                  {sending ? ui('发送中…') : ui('发送')}
                </button>
              </div>
              {sendError !== null ? (
                <p className="bd-subagent-send-error" role="alert">
                  {ui('发送失败')}：{sendError}
                </p>
              ) : null}
            </form>
          </div>
        </div>
      ) : (
        <div className="bd-composer">
          <div className="app-dock">
            <div className="bd-subagent-readonly">
              <span>
                <b>{ui('一次性子代理')}</b>
                {' · '}
                {ui('对话只读，不能再追问。新建的子代理默认「可继续」，中断或额度用尽后能接着下指令。')}
              </span>
              <button type="button" className="bd-btn" onClick={onBack}>
                {ui('返回父代理')}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}