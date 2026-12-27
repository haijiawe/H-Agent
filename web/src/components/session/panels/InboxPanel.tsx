// The two durable input queues of one session.
//
// This is a read-and-cancel surface, not a second message composer. A queued
// message is already in the log; the only thing an operator can do here is take
// one back before the loop claims it. Sending a new prompt stays in the normal
// composer, where the idempotency key and the turn boundary live.
//
// The shared controller reloads on `agent/inbox` stream frames and keeps a
// fallback poll for a disconnected stream or a missed event.
import { useState } from 'react';
import type { JSX } from 'react';
import type { AgentApi } from '../../../api/core/client';
import type { InboxItem, InboxQueue } from '../../../api/control/inbox';
import { useInboxController } from '../../../state/session/useInboxController';
import { t as ui } from '../../../i18n';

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
  onTransfer,
  onEdit,
  onSteer,
}: {
  label: string;
  hint: string;
  rows: InboxItem[];
  queue: InboxQueue;
  running: boolean;
  busyId: string | null;
  movingId: string | null;
  onCancel(id: string): void;
  onMove(id: string, toIndex: number): void;
  onTransfer(id: string): void;
  onEdit(id: string, text: string): Promise<boolean>;
  onSteer(id: string): void;
}): JSX.Element {
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState('');

  async function save(id: string): Promise<void> {
    const text = editText.trim();
    if (text === '') return;
    if (await onEdit(id, text)) setEditingId(null);
  }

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
                        void save(row.id);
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
                      onClick={() => void save(row.id)}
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
                      disabled={busyId === row.id || movingId === row.id}
                      onClick={() => onTransfer(row.id)}
                      title={
                        queue === 'nextTurn'
                          ? ui('把这条消息移到「下一步」队列末尾；模型会在下一次调用前看到它')
                          : ui('把这条消息移到「下一轮」队列末尾；这一轮结束后作为新提示开一轮')
                      }
                    >
                      {queue === 'nextTurn' ? ui('移到下一步') : ui('移到下一轮')}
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
  api: AgentApi;
  sessionId: string;
  /** Whether a turn is running; queue-to-steer is offered only then. */
  running?: boolean;
  /** Bumped by every `agent/inbox` frame; a change re-reads the fold at once. */
  refreshKey?: number;
  onClose(): void;
}): JSX.Element {
  const {
    report,
    loadError: error,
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
  } = useInboxController(api, sessionId, refreshKey);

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
              onTransfer={(id) => void move(id, report.nextStep.length, 'nextStep')}
              onEdit={(id, text) => edit(id, text)}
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
              onTransfer={(id) => void move(id, report.nextTurn.length, 'nextTurn')}
              onEdit={(id, text) => edit(id, text)}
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
