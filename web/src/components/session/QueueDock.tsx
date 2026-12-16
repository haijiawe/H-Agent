// DSH-style QueueDock: the durable `next-turn` / `next-step` inbox rows above
// the composer, with edit / withdraw / steer-now actions.
//
// The queue belongs to the log, not this component: every action re-reads the
// inbox snapshot instead of splicing a local array, so another process claiming
// the head cannot leave a stale row on screen.
import { useState } from 'react';
import type { JSX } from 'react';
import type { HaijiaweApi } from '../../api/core/client';
import type { InboxItem } from '../../api/control/inbox';
import { useInboxController } from '../../state/session/useInboxController';
import { t as ui } from '../../i18n';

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
  const { report, loadError, actionError, busyId, edit, steer, cancel } =
    useInboxController(api, sessionId, refreshKey);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState('');

  async function run(action: () => Promise<boolean>): Promise<void> {
    const ok = await action();
    if (ok) setEditingId(null);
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
                void run(() => edit(item.id, editText.trim()));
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
                onClick={() => void run(() => edit(item.id, editText.trim()))}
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
                  onClick={() => void run(() => steer(item.id))}
                >
                  {ui('插话')}
                </button>
              ) : null}
              <button
                type="button"
                className="link-button composer-queue-withdraw"
                disabled={busy}
                title={ui('在 agent 领取之前撤回这条消息')}
                onClick={() => void run(() => cancel(item.id))}
              >
                {busy ? ui('处理中…') : ui('撤回')}
              </button>
            </>
          )}
        </div>
      </li>
    );
  };

  const error = actionError ?? loadError;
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