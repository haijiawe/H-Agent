// DSH-style QueueDock: the durable `next-turn` / `next-step` inbox rows above
// the composer, with edit / withdraw / steer-now actions.
//
// The queue belongs to the log, not this component: every action re-reads the
// inbox snapshot instead of splicing a local array, so another process claiming
// the head cannot leave a stale row on screen.
import { useCallback, useEffect, useRef, useState } from 'react';
import type { JSX } from 'react';
import type { HaijiaweApi } from '../../api/core/client';
import type { InboxItem, InboxReport } from '../../api/control/inbox';
import { t as ui } from '../../i18n';

function failureText(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

function short(text: string): string {
  const trimmed = text.trim();
  return trimmed.length <= 120 ? trimmed : `${trimmed.slice(0, 117)}…`;
}

export function QueueDock({
  api,
  sessionId,
  running,
  refreshKey,
}: {
  api: HaijiaweApi;
  sessionId: string;
  running: boolean;
  /** `inboxSeq` from the session store: an `agent/inbox` frame just arrived. */
  refreshKey: number;
}): JSX.Element | null {
  const [report, setReport] = useState<InboxReport | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState('');
  const [error, setError] = useState<string | null>(null);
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
    setEditingId(null);
    void load();
    const timer = window.setInterval(() => void load(), 4000);
    return () => {
      live.current = false;
      window.clearInterval(timer);
    };
  }, [load, sessionId]);

  // Every `agent/inbox` log row bumps refreshKey; the dock follows the stream
  // without waiting for the fallback poll when connected.
  useEffect(() => {
    if (refreshKey !== 0) void load();
  }, [load, refreshKey]);

  async function run(id: string, action: () => Promise<unknown>): Promise<void> {
    setBusyId(id);
    setError(null);
    try {
      await action();
      await load();
      setEditingId(null);
    } catch (failure: unknown) {
      setError(failureText(failure));
      await load();
    } finally {
      if (live.current) setBusyId(null);
    }
  }

  const nextTurn = report?.nextTurn ?? [];
  const nextStep = report?.nextStep ?? [];
  if (report === null || (nextTurn.length === 0 && nextStep.length === 0)) return null;

  const row = (item: InboxItem, queue: 'nextTurn' | 'nextStep', index: number): JSX.Element => {
    const busy = busyId === item.id;
    const editing = editingId === item.id;
    return (
      <li key={`${queue}:${item.id}`} className="composer-queue-row" data-testid={`queue-row-${item.id}`}>
        <span className="composer-queue-index">{index + 1}</span>
        {editing ? (
          <input
            className="composer-queue-edit"
            value={editText}
            aria-label={ui('编辑排队消息')}
            onChange={(event) => setEditText(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && editText.trim() !== '') {
                void run(item.id, () => api.editInbox(sessionId, item.id, editText.trim()));
              }
              if (event.key === 'Escape') setEditingId(null);
            }}
          />
        ) : (
          <span className="composer-queue-text" title={item.text}>{short(item.text)}</span>
        )}
        <div className="composer-queue-actions">
          {editing ? (
            <>
              <button
                type="button"
                className="link-button"
                disabled={busy || editText.trim() === ''}
                onClick={() => void run(item.id, () => api.editInbox(sessionId, item.id, editText.trim()))}
              >
                {ui('保存')}
              </button>
              <button type="button" className="link-button" onClick={() => setEditingId(null)}>
                {ui('取消')}
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                className="link-button"
                disabled={busy}
                onClick={() => {
                  setEditingId(item.id);
                  setEditText(item.text);
                }}
              >
                {ui('编辑')}
              </button>
              {queue === 'nextTurn' ? (
                <button
                  type="button"
                  className="link-button"
                  disabled={busy || !running}
                  title={running ? ui('把这条排队消息转成当前回合的插话') : ui('只有回合运行时才能插话')}
                  onClick={() => void run(item.id, () => api.steerInbox(sessionId, item.id))}
                >
                  {ui('插话')}
                </button>
              ) : null}
              <button
                type="button"
                className="link-button composer-queue-withdraw"
                disabled={busy}
                title={ui('在 agent 领取之前撤回这条消息')}
                onClick={() => void run(item.id, () => api.cancelInbox(sessionId, item.id))}
              >
                {busy ? ui('处理中…') : ui('撤回')}
              </button>
            </>
          )}
        </div>
      </li>
    );
  };

  return (
    <section className="composer-queue-dock" data-testid="queue-dock" aria-label={ui('排队消息')}>
      <header className="composer-queue-head">
        <span className="composer-queue-title">
          {ui('队列 · {v1} 条', { v1: String(nextTurn.length + nextStep.length) })}
        </span>
        {report.paused ? <span className="composer-queue-paused">{ui('已暂停投递')}</span> : null}
      </header>
      {nextTurn.length > 0 ? (
        <ol className="composer-queue-list" aria-label={ui('排队等待下一轮')}>
          {nextTurn.map((item, index) => row(item, 'nextTurn', index))}
        </ol>
      ) : null}
      {nextStep.length > 0 ? (
        <ol className="composer-queue-list" aria-label={ui('下一步插话')}>
          {nextStep.map((item, index) => row(item, 'nextStep', index))}
        </ol>
      ) : null}
      {error === null ? null : (
        <p className="composer-queue-error" role="alert">{error}</p>
      )}
    </section>
  );
}