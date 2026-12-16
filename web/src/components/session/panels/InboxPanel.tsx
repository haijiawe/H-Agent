// The two durable input queues of one session.
//
// This is a read-and-cancel surface, not a second message composer. A queued
// message is already in the log; the only thing an operator can do here is take
// one back before the loop claims it. Sending a new prompt stays in the normal
// composer, where the idempotency key and the turn boundary live.
//
// The panel polls while it is open. A queue changes as the loop consumes rows,
// often with no event addressed to this component, so a one-shot read would
// show a stale list right after the operator queued a second message.
import { useCallback, useEffect, useRef, useState } from 'react';
import type { JSX } from 'react';
import type { HaijiaweApi } from '../../../api/core/client';
import type { InboxItem, InboxReport } from '../../../api/control/inbox';
import { t as ui } from '../../../i18n';

function failureText(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

function short(text: string): string {
  const trimmed = text.trim();
  if (trimmed.length <= 160) return trimmed;
  return `${trimmed.slice(0, 157)}…`;
}

/** `来源 web · 2026-12-03 09:41`; pieces the log did not record are left out. */
function metaOf(row: InboxItem): string {
  const parts: string[] = [];
  if (row.source !== undefined) parts.push(ui('来源 {v1}', { v1: row.source }));
  if (row.at !== undefined) {
    const when = new Date(row.at);
    if (!Number.isNaN(when.getTime())) {
      parts.push(when.toLocaleString(undefined, { hour12: false }));
    }
  }
  return parts.join(' · ');
}

function Queue({
  label,
  hint,
  rows,
  queue,
  running,
  busyId,
  movingId,
  onCancel,
  onMove,
  onEdit,
  onSteer,
}: {
  label: string;
  hint: string;
  rows: InboxItem[];
  queue: 'nextTurn' | 'nextStep';
  running: boolean;
  busyId: string | null;
  movingId: string | null;
  onCancel(id: string): void;
  onMove(id: string, toIndex: number): void;
  onEdit(id: string, text: string): void;
  onSteer(id: string): void;
}): JSX.Element {
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState('');
  return (
    <section className="hs-inbox-queue" aria-label={label}>
      <header className="hs-inbox-queue-head">
        <span className="hs-inbox-queue-name">{label}</span>
        <span className="hs-inbox-count">{rows.length}</span>
      </header>
      <p className="hs-inbox-hint">{hint}</p>
      {rows.length === 0 ? (
        <p className="hs-inbox-empty">{ui('没有待处理的消息。')}</p>
      ) : (
        <ol className="hs-inbox-list">
          {rows.map((row, index) => (
            <li key={row.id} className="hs-inbox-row">
              <span className="hs-inbox-index">{index + 1}</span>
              <div className="hs-inbox-main">
                {editingId === row.id ? (
                  <input
                    className="hs-inbox-edit"
                    value={editText}
                    aria-label={ui('编辑排队消息')}
                    onChange={(event) => setEditText(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter' && editText.trim() !== '') {
                        onEdit(row.id, editText.trim());
                      }
                      if (event.key === 'Escape') setEditingId(null);
                    }}
                  />
                ) : (
                  <p className="hs-inbox-text" title={row.text}>
                    {short(row.text)}
                  </p>
                )}
                {metaOf(row) === '' ? null : <p className="hs-inbox-meta">{metaOf(row)}</p>}
              </div>
              <div className="hs-inbox-actions">
                {editingId === row.id ? (
                  <>
                    <button
                      type="button"
                      className="hs-inbox-cancel"
                      disabled={busyId === row.id || editText.trim() === ''}
                      onClick={() => onEdit(row.id, editText.trim())}
                    >
                      {ui('保存')}
                    </button>
                    <button
                      type="button"
                      className="hs-inbox-move"
                      onClick={() => setEditingId(null)}
                    >
                      {ui('取消')}
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      className="hs-inbox-move"
                      disabled={index === 0 || movingId === row.id || busyId === row.id}
                      onClick={() => onMove(row.id, index - 1)}
                      title={ui('在这条队列里上移一位')}
                      aria-label={ui('上移')}
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      className="hs-inbox-move"
                      disabled={
                        index === rows.length - 1 || movingId === row.id || busyId === row.id
                      }
                      onClick={() => onMove(row.id, index + 1)}
                      title={ui('在这条队列里下移一位')}
                      aria-label={ui('下移')}
                    >
                      ↓
                    </button>
                    <button
                      type="button"
                      className="hs-inbox-move"
                      disabled={busyId === row.id}
                      onClick={() => {
                        setEditingId(row.id);
                        setEditText(row.text);
                      }}
                    >
                      {ui('编辑')}
                    </button>
                    {queue === 'nextTurn' ? (
                      <button
                        type="button"
                        className="hs-inbox-move"
                        disabled={busyId === row.id || !running}
                        title={
                          running
                            ? ui('把这条排队消息转成当前回合的插话')
                            : ui('只有回合运行时才能插话')
                        }
                        onClick={() => onSteer(row.id)}
                      >
                        {ui('插话')}
                      </button>
                    ) : null}
                    <button
                      type="button"
                      className="hs-inbox-cancel"
                      disabled={busyId === row.id || movingId === row.id}
                      onClick={() => onCancel(row.id)}
                      title={ui('在 agent 领取之前撤回这条消息')}
                    >
                      {busyId === row.id ? ui('撤回中…') : ui('撤回')}
                    </button>
                  </>
                )}
              </div>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

export function InboxPanel({
  api,
  sessionId,
  running = false,
  refreshKey = 0,
  onClose,
}: {
  api: HaijiaweApi;
  sessionId: string;
  /** Whether a turn is running; queue-to-steer is offered only then. */
  running?: boolean;
  /** Bumped by every `agent/inbox` frame; a change re-reads the fold at once. */
  refreshKey?: number;
  onClose(): void;
}): JSX.Element {
  const [report, setReport] = useState<InboxReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [movingId, setMovingId] = useState<string | null>(null);
  const [pausing, setPausing] = useState(false);
  const live = useRef(true);

  const load = useCallback(async (): Promise<void> => {
    try {
      const next = await api.inbox(sessionId);
      if (!live.current) return;
      setReport(next);
      setError(null);
    } catch (failure: unknown) {
      if (live.current) setError(failureText(failure));
    }
  }, [api, sessionId]);

  useEffect(() => {
    live.current = true;
    setReport(null);
    setError(null);
    void load();
    const timer = window.setInterval(() => void load(), 4000);
    return () => {
      live.current = false;
      window.clearInterval(timer);
    };
  }, [load]);

  // `agent/inbox` arrives over the session WebSocket and bumps refreshKey;
  // reload immediately instead of waiting for the fallback poll. The interval
  // above only covers a disconnected stream or a missed frame.
  useEffect(() => {
    if (refreshKey !== 0) void load();
  }, [load, refreshKey]);

  async function cancel(id: string): Promise<void> {
    setBusyId(id);
    setActionError(null);
    try {
      await api.cancelInbox(sessionId, id);
      // Re-read instead of splicing locally: another process may have claimed a
      // different row while this request was in flight, and the log is the only
      // thing that says what is still pending.
      await load();
    } catch (failure: unknown) {
      setActionError(failureText(failure));
      await load();
    } finally {
      if (live.current) setBusyId(null);
    }
  }

  async function move(id: string, toIndex: number): Promise<void> {
    setMovingId(id);
    setActionError(null);
    try {
      await api.moveInbox(sessionId, id, toIndex);
      // The new order is a log fold, so read it back rather than trusting the
      // local array: a claim on either neighbour would invalidate the index.
      await load();
    } catch (failure: unknown) {
      setActionError(failureText(failure));
      await load();
    } finally {
      if (live.current) setMovingId(null);
    }
  }

  async function edit(id: string, text: string): Promise<void> {
    setBusyId(id);
    setActionError(null);
    try {
      await api.editInbox(sessionId, id, text);
      await load();
    } catch (failure: unknown) {
      setActionError(failureText(failure));
      await load();
    } finally {
      if (live.current) setBusyId(null);
    }
  }

  async function steer(id: string): Promise<void> {
    setBusyId(id);
    setActionError(null);
    try {
      await api.steerInbox(sessionId, id);
      await load();
    } catch (failure: unknown) {
      setActionError(failureText(failure));
      await load();
    } finally {
      if (live.current) setBusyId(null);
    }
  }

  async function pause(next: boolean): Promise<void> {
    setPausing(true);
    setActionError(null);
    try {
      await api.pauseInbox(sessionId, next);
      // The toggle is a log row; re-read so the banner reflects the fold, not
      // the button that was just clicked.
      await load();
    } catch (failure: unknown) {
      setActionError(failureText(failure));
      await load();
    } finally {
      if (live.current) setPausing(false);
    }
  }

  const total = report === null ? 0 : report.nextTurn.length + report.nextStep.length;

  return (
    <section className="mo-canvas-track" aria-label={ui('输入队列')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('输入队列')}</span>
        <span className="hs-inbox-total">{total === 0 ? ui('空') : ui('{v1} 条待处理', { v1: String(total) })}</span>
        <span className="mo-spacer" />
        <button
          type="button"
          className={report?.paused === true ? 'mo-canvas-close hs-inbox-paused-btn' : 'mo-canvas-close'}
          data-testid="inbox-pause"
          disabled={report === null || pausing}
          onClick={() => void pause(report?.paused !== true)}
          title={
            report?.paused === true
              ? ui('恢复后，下一次领取才会投递排队的消息')
              : ui('保留队列，但停止领取；不取消已经运行的回合')
          }
        >
          {pausing ? ui('写入中…') : report?.paused === true ? ui('恢复投递') : ui('暂停投递')}
        </button>
        <button
          type="button"
          className="mo-canvas-close"
          onClick={() => void load()}
          title={ui('重新读取队列')}
        >
          {ui('刷新')}
        </button>
        <button
          type="button"
          className="mo-canvas-close"
          data-testid="inbox-close"
          onClick={onClose}
          title={ui('收起')}
        >
          {ui('收起')}
        </button>
      </header>
      <div className="mo-canvas-body">
        {error !== null ? (
          <p className="hs-inbox-error" role="alert">
            {ui('读不出来：{v1}', { v1: error })}
          </p>
        ) : report === null ? (
          <p className="hs-inbox-empty">{ui('读取中…')}</p>
        ) : (
          <>
            {report.paused ? (
              <p className="hs-inbox-paused" role="status">
                {ui('队列已暂停：消息会保留，但不会被领取；恢复投递后从队头继续。')}
              </p>
            ) : null}
            <Queue
              label={ui('下一轮')}
              hint={ui('这一轮结束后，作为新提示开一轮。')}
              rows={report.nextTurn}
              queue="nextTurn"
              running={running}
              busyId={busyId}
              movingId={movingId}
              onCancel={(id) => void cancel(id)}
              onMove={(id, to) => void move(id, to)}
              onEdit={(id, text) => void edit(id, text)}
              onSteer={(id) => void steer(id)}
            />
            <Queue
              label={ui('下一步')}
              hint={ui('下一次模型调用前注入，不打断当前步骤。')}
              rows={report.nextStep}
              queue="nextStep"
              running={running}
              busyId={busyId}
              movingId={movingId}
              onCancel={(id) => void cancel(id)}
              onMove={(id, to) => void move(id, to)}
              onEdit={(id, text) => void edit(id, text)}
              onSteer={(id) => void steer(id)}
            />
          </>
        )}
        {actionError === null ? null : (
          <p className="hs-inbox-error" role="alert">
            {actionError}
          </p>
        )}
        {report === null ? null : (
          <p className="hs-inbox-foot">
            {ui('队列折到日志第 {v1} 行；已被领取的消息不在这里。', { v1: String(report.lastSeq) })}
          </p>
        )}
      </div>
    </section>
  );
}
