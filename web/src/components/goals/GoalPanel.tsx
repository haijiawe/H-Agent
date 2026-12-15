// The goal editor for the production session shell.
//
// A goal is a log fact, not a server-side switch: creating one writes
// `goal/created`, ending one writes `goal/ended`. Neither call starts a turn.
// The copy below says "记录" rather than "开始执行" for that reason; a button
// that promised a running goal would be lying about what the route does.
import { useEffect, useState } from 'react';
import type { JSX } from 'react';
import type { HaijiaweApi } from '../../api/core/client';
import {
  currentRound,
  goalStatusLabel,
  type Goal,
} from '../../api/delivery/goal';
import { t as ui } from '../../i18n';

export interface GoalPanelProps {
  api: HaijiaweApi;
  sessionId: string;
  /** The goal the parent already folded; `null` means this session has none. */
  goal: Goal | null;
  onChanged(goal: Goal | null): void;
  onClose(): void;
}

function failureText(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

export function GoalPanel({
  api,
  sessionId,
  goal,
  onChanged,
  onClose,
}: GoalPanelProps): JSX.Element {
  const [current, setCurrent] = useState<Goal | null>(goal);
  const [text, setText] = useState('');
  const [maxRounds, setMaxRounds] = useState('10');
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // The parent can replace the goal after a refresh or a session switch. The
  // editor must not keep showing a goal that no longer exists.
  useEffect(() => {
    setCurrent(goal);
  }, [goal]);

  const active = current?.status === 'active';
  const status = current === null
    ? ui('这个会话还没有目标。')
    : ui('{v1} · 第 {v2} / {v3} 轮', {
        v1: goalStatusLabel(current.status),
        v2: String(currentRound(current)),
        v3: String(current.maxRounds),
      });

  async function start(): Promise<void> {
    const body = text.trim();
    const budget = Number.parseInt(maxRounds, 10);
    if (body === '') {
      setError(ui('写一句要持续做的事，再记录目标。'));
      return;
    }
    if (!Number.isFinite(budget) || budget < 1) {
      setError(ui('轮数至少是 1。'));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const next = await api.startGoal(sessionId, body, budget);
      if (next === null) {
        setError(ui('服务端没有返回目标；刷新后再看一次日志。'));
        return;
      }
      setCurrent(next);
      onChanged(next);
      setText('');
      setNote('');
    } catch (failure: unknown) {
      setError(failureText(failure));
    } finally {
      setBusy(false);
    }
  }

  async function end(reason: 'complete' | 'blocked'): Promise<void> {
    setBusy(true);
    setError(null);
    try {
      const next = await api.endGoal(sessionId, reason, note.trim() || undefined);
      if (next === null) {
        setError(ui('服务端没有返回目标；刷新后再看一次日志。'));
        return;
      }
      setCurrent(next);
      onChanged(next);
      setNote('');
    } catch (failure: unknown) {
      setError(failureText(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="mo-canvas-track" aria-label={ui('目标')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('目标')}</span>
        <span className="mo-spacer" />
        <button type="button" className="mo-canvas-close" onClick={onClose} title={ui('收起')}>
          {ui('收起')}
        </button>
      </header>
      <div className="mo-canvas-body goal-panel">
        <p className="goal-panel-status" aria-live="polite">{status}</p>
        {current === null ? null : (
          <div className={`goal-current goal-${current.status}`}>
            <p className="goal-current-text">{current.text}</p>
            <p className="goal-current-meta">
              {ui('已继续 {v1} 次', { v1: String(current.rounds) })}
              {current.nextRound === undefined
                ? ui(' · 没有下一轮承诺')
                : ui(' · 下一轮 {v1}', { v1: String(current.nextRound) })}
            </p>
          </div>
        )}

        {active ? (
          <div className="goal-end">
            <label className="goal-field">
              <span>{ui('结束备注（可选）')}</span>
              <input
                value={note}
                maxLength={2000}
                onChange={(event) => setNote(event.target.value)}
                placeholder={ui('为什么停在这里')}
              />
            </label>
            <div className="goal-actions">
              <button
                type="button"
                className="goal-primary"
                disabled={busy}
                onClick={() => void end('complete')}
              >
                {ui('标记完成')}
              </button>
              <button
                type="button"
                className="goal-secondary"
                disabled={busy}
                onClick={() => void end('blocked')}
              >
                {ui('标记受阻')}
              </button>
            </div>
          </div>
        ) : (
          <div className="goal-start">
            <label className="goal-field">
              <span>{current === null ? ui('要持续做什么') : ui('下一个目标')}</span>
              <textarea
                value={text}
                maxLength={2000}
                rows={3}
                onChange={(event) => setText(event.target.value)}
                placeholder={ui('例如：把 P1 的写路径补齐，并让每条拒绝都有测试')}
              />
            </label>
            <label className="goal-field goal-budget">
              <span>{ui('轮数预算')}</span>
              <input
                type="number"
                min={1}
                step={1}
                value={maxRounds}
                onChange={(event) => setMaxRounds(event.target.value)}
              />
            </label>
            <button
              type="button"
              className="goal-primary"
              disabled={busy}
              onClick={() => void start()}
            >
              {ui('记录目标')}
            </button>
            <p className="goal-hint">
              {ui('记录不会自动开启下一轮；发消息或由 CLI 的 goal 回合继续。')}
            </p>
          </div>
        )}

        {error === null ? null : (
          <p className="goal-error" role="alert">{error}</p>
        )}
      </div>
    </section>
  );
}
