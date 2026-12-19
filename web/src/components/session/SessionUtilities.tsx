// The utility panels promoted into the production session shell.
//
// They are deliberately behind one lazy import and one overlay: opening a
// session must not pay for the search index, the memory editor or the schedule
// registry, and none of them is part of the transcript. The preview shell keeps
// its own copy of the same components; the panel components themselves are the
// contract, so a fix lands in both.
import { useEffect, useMemo, useState } from 'react';
import type { JSX } from 'react';
import type { AgentApi } from '../../api/core/client';
import type { Goal } from '../../api/delivery/goal';
import type { ScheduleReport } from '../../api/delivery/schedules';
import { GoalPanel } from '../goals/GoalPanel';
import { InboxPanel } from './panels/InboxPanel';
import { MaintenancePanel } from './panels/MaintenancePanel';
import { GuardPanel } from './panels/GuardPanel';
import { SessionInspector } from './panels/SessionInspector';
import { MorrowMemory } from '../../morrow/memory/MorrowMemory';
import { MorrowSchedules } from '../../morrow/memory/MorrowSchedules';
import { MorrowSearch } from '../../morrow/workspace/MorrowSearch';
import type { MorrowSchedule } from '../../morrow/shared/types';
import { t as ui } from '../../i18n';
import '../../morrow/shell/morrow.css';
import '../../morrow/shared/fonts';
import '../../styles/panels/session-utilities.css';
import '../../styles/panels/goal-panel.css';

export type SessionUtilityPanel =
  | 'search'
  | 'memory'
  | 'schedules'
  | 'goal'
  | 'inbox'
  | 'maintenance'
  | 'guard'
  | 'inspector';

export interface SessionUtilitiesProps {
  api: AgentApi;
  sessionId: string;
  /** Absolute workspace path; empty before the session detail arrives. */
  workspace: string;
  /** Whether the session turn is running (enables queue-to-steer). */
  running?: boolean;
  /** Latest `agent/inbox` sequence from the session stream (live inbox refresh). */
  inboxSeq?: number;
  panel: SessionUtilityPanel;
  /** The folded goal already loaded by the session view. */
  goal: Goal | null;
  onGoalChanged(goal: Goal | null): void;
  onClose(): void;
}

function failureText(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

function titleOf(panel: SessionUtilityPanel): string {
  if (panel === 'search') return ui('搜索工作区');
  if (panel === 'memory') return ui('记忆');
  if (panel === 'goal') return ui('目标');
  if (panel === 'inbox') return ui('输入队列');
  if (panel === 'maintenance') return ui('工作树与恢复点');
  if (panel === 'guard') return ui('护栏与审查');
  if (panel === 'inspector') return ui('会话检查器');
  return ui('定时任务');
}

function LoadingPanel({
  title,
  text,
  onClose,
}: {
  title: string;
  text: string;
  onClose(): void;
}): JSX.Element {
  return (
    <section className="mo-canvas-track" aria-label={title}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{title}</span>
        <span className="mo-spacer" />
        <button type="button" className="mo-canvas-close" onClick={onClose} title={ui('收起')}>
          {ui('收起')}
        </button>
      </header>
      <div className="mo-canvas-body">
        <p className="mo-srch-idle-title">{text}</p>
      </div>
    </section>
  );
}

function scheduleRows(report: ScheduleReport): MorrowSchedule[] {
  return report.tasks.map((task) => ({
    id: task.id,
    rule: task.rule,
    prompt: task.prompt,
    nextMs: task.nextMs,
    lastRunMs: task.lastRunMs,
    runs: task.runs,
    paused: task.paused,
    runRequestedMs: task.runRequestedMs,
    // Registry diagnostics belong to the file, not to one row; the panel takes
    // them as a separate prop and renders one note above the list.
    diagnostics: [],
  }));
}

const SCHEDULE_PRESETS = [
  { label: '每天 09:00', rule: 'FREQ=DAILY;BYHOUR=9;BYMINUTE=0' },
  { label: '每周一 09:00', rule: 'FREQ=WEEKLY;BYDAY=MO;BYHOUR=9;BYMINUTE=0' },
  { label: '每小时', rule: 'FREQ=HOURLY;BYMINUTE=0' },
] as const;

function SchedulesPanel({
  api,
  sessionId,
  onClose,
}: {
  api: AgentApi;
  sessionId: string;
  onClose(): void;
}): JSX.Element {
  const [report, setReport] = useState<ScheduleReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [formOpen, setFormOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [rule, setRule] = useState<string>(SCHEDULE_PRESETS[0].rule);
  const [prompt, setPrompt] = useState('');
  const [busy, setBusy] = useState(false);
  const [removingId, setRemovingId] = useState<string | null>(null);
  const [togglingId, setTogglingId] = useState<string | null>(null);
  const [runningId, setRunningId] = useState<string | null>(null);
  const [actionNotice, setActionNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setReport(null);
    setError(null);
    api.schedules().then(
      (next) => {
        if (live) setReport(next);
      },
      (failure: unknown) => {
        if (live) setError(failureText(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId]);

  const rows = useMemo(() => (report === null ? [] : scheduleRows(report)), [report]);

  async function add(): Promise<void> {
    const body = prompt.trim();
    const expression = rule.trim();
    if (expression === '' || body === '') {
      setActionError(ui('规则和提示都要填。'));
      return;
    }
    setBusy(true);
    setActionError(null);
    try {
      if (editingId !== null) {
        // Editing changes the plan, not the identity: the id, run history and
        // target stay as the registry recorded them.
        const next = await api.updateSchedule(editingId, { rule: expression, prompt: body });
        setReport(next);
        setEditingId(null);
        setPrompt('');
        setFormOpen(false);
        return;
      }
      // Tie the task to the session the operator is looking at. The server
      // keeps `target` optional; this panel is the place that chooses it.
      const next = await api.addSchedule({ rule: expression, prompt: body, target: sessionId });
      setReport(next);
      setPrompt('');
      setFormOpen(false);
    } catch (failure: unknown) {
      setActionError(failureText(failure));
    } finally {
      setBusy(false);
    }
  }

  function beginEdit(task: MorrowSchedule): void {
    setEditingId(task.id);
    setRule(task.rule);
    setPrompt(task.prompt);
    setFormOpen(true);
    setActionError(null);
  }

  async function togglePaused(task: MorrowSchedule): Promise<void> {
    setTogglingId(task.id);
    setActionError(null);
    setActionNotice(null);
    try {
      setReport(await api.updateSchedule(task.id, { paused: task.paused !== true }));
    } catch (failure: unknown) {
      setActionError(failureText(failure));
    } finally {
      setTogglingId(null);
    }
  }

  async function runNow(task: MorrowSchedule): Promise<void> {
    setRunningId(task.id);
    setActionError(null);
    setActionNotice(null);
    try {
      setReport(await api.runSchedule(task.id));
      // The route only queues the request; execution belongs to the tick. Say
      // that instead of claiming a turn already opened.
      setActionNotice(ui('已排队：下一次 tick 会运行这条任务。'));
    } catch (failure: unknown) {
      setActionError(failureText(failure));
    } finally {
      setRunningId(null);
    }
  }

  async function remove(id: string): Promise<void> {
    setRemovingId(id);
    setActionError(null);
    try {
      setReport(await api.removeSchedule(id));
    } catch (failure: unknown) {
      setActionError(failureText(failure));
    } finally {
      setRemovingId(null);
    }
  }

  if (error !== null) {
    return <LoadingPanel title={ui('定时任务')} text={ui('读不出来：{v1}', { v1: error })} onClose={onClose} />;
  }
  if (report === null) {
    return <LoadingPanel title={ui('定时任务')} text={ui('读取中…')} onClose={onClose} />;
  }

  const toolbar = (
    <div className="hs-sched-toolbar">
      {formOpen ? (
        <form
          className="hs-sched-form"
          onSubmit={(event) => {
            event.preventDefault();
            void add();
          }}
        >
          <label className="hs-sched-field">
            <span>{ui('提示')}</span>
            <input
              value={prompt}
              maxLength={4000}
              onChange={(event) => setPrompt(event.target.value)}
              placeholder={ui('到点时要 agent 做什么')}
              autoFocus
            />
          </label>
          <label className="hs-sched-field">
            <span>{ui('规则')}</span>
            <input
              className="mo-mono"
              value={rule}
              maxLength={1000}
              onChange={(event) => setRule(event.target.value)}
              placeholder="FREQ=DAILY;BYHOUR=9;BYMINUTE=0"
            />
          </label>
          <div className="hs-sched-presets" aria-label={ui('规则预设')}>
            {SCHEDULE_PRESETS.map((preset) => (
              <button
                key={preset.rule}
                type="button"
                className="hs-sched-preset"
                aria-pressed={rule === preset.rule}
                onClick={() => setRule(preset.rule)}
              >
                {ui(preset.label)}
              </button>
            ))}
          </div>
          <div className="hs-sched-form-actions">
            <button type="submit" className="hs-sched-primary" disabled={busy}>
              {busy ? ui('保存中…') : editingId === null ? ui('创建') : ui('保存')}
            </button>
            <button
              type="button"
              className="hs-sched-cancel"
              disabled={busy}
              onClick={() => {
                setFormOpen(false);
                setEditingId(null);
                setActionError(null);
              }}
            >
              {ui('取消')}
            </button>
          </div>
        </form>
      ) : (
        <button
          type="button"
          className="hs-sched-primary"
          onClick={() => {
            setEditingId(null);
            setFormOpen(true);
          }}
        >
          {ui('新建任务')}
        </button>
      )}
      {actionError === null ? null : (
        <p className="hs-sched-error" role="alert">{actionError}</p>
      )}
      {actionNotice === null ? null : (
        <p className="hs-sched-notice" role="status">{actionNotice}</p>
      )}
    </div>
  );

  return (
    <MorrowSchedules
      schedules={rows}
      diagnostics={report.diagnostics}
      toolbar={toolbar}
      rowActions={(task) => (
        <div className="hs-sched-row-actions">
          <button
            type="button"
            className="hs-sched-run"
            disabled={
              removingId === task.id || togglingId === task.id || runningId === task.id
            }
            onClick={() => void runNow(task)}
            title={ui('排队一次手工运行；真正开回合的是下一次 schedule tick')}
          >
            {runningId === task.id ? ui('排队中…') : ui('立即运行')}
          </button>
          <button
            type="button"
            className="hs-sched-edit"
            disabled={removingId === task.id || togglingId === task.id}
            onClick={() => beginEdit(task)}
            title={ui('修改这条定时任务的规则或提示')}
          >
            {ui('编辑')}
          </button>
          <button
            type="button"
            className={task.paused === true ? 'hs-sched-resume' : 'hs-sched-pause'}
            disabled={removingId === task.id || togglingId === task.id}
            onClick={() => void togglePaused(task)}
            title={
              task.paused === true
                ? ui('恢复后下一次到点会重新开回合')
                : ui('暂停后保留规则与历史，但不再到点开回合')
            }
          >
            {togglingId === task.id ? ui('切换中…') : task.paused === true ? ui('恢复') : ui('暂停')}
          </button>
          <button
            type="button"
            className="hs-sched-remove"
            disabled={removingId === task.id || togglingId === task.id}
            onClick={() => void remove(task.id)}
            title={ui('删除这条定时任务')}
          >
            {removingId === task.id ? ui('删除中…') : ui('删除')}
          </button>
        </div>
      )}
      onClose={onClose}
    />
  );
}

export function SessionUtilities({
  api,
  sessionId,
  workspace,
  running = false,
  inboxSeq = 0,
  panel,
  goal,
  onGoalChanged,
  onClose,
}: SessionUtilitiesProps): JSX.Element {
  const title = titleOf(panel);
  return (
    <div className="hs-utility-layer">
      <button
        type="button"
        className="hs-utility-scrim"
        aria-label={ui('关闭工具面板')}
        onClick={onClose}
      />
      <div
        className="morrow-root hs-utility"
        role="dialog"
        aria-modal="true"
        aria-label={title}
      >
        {panel === 'search' ? (
          <MorrowSearch
            model={{ activeSessionId: sessionId, workspace }}
            source={api}
            onClose={onClose}
          />
        ) : null}
        {panel === 'memory' ? (
          <MorrowMemory
            scope="project"
            workspace={workspace}
            source={api}
            onClose={onClose}
          />
        ) : null}
        {panel === 'schedules' ? (
          <SchedulesPanel api={api} sessionId={sessionId} onClose={onClose} />
        ) : null}
        {panel === 'goal' ? (
          <GoalPanel
            api={api}
            sessionId={sessionId}
            goal={goal}
            onChanged={onGoalChanged}
            onClose={onClose}
          />
        ) : null}
        {panel === 'inbox' ? (
          <InboxPanel
            api={api}
            sessionId={sessionId}
            running={running}
            refreshKey={inboxSeq}
            onClose={onClose}
          />
        ) : null}
        {panel === 'maintenance' ? (
          <MaintenancePanel api={api} sessionId={sessionId} onClose={onClose} />
        ) : null}
        {panel === 'guard' ? (
          <GuardPanel api={api} sessionId={sessionId} onClose={onClose} />
        ) : null}
        {panel === 'inspector' ? (
          <SessionInspector api={api} sessionId={sessionId} onClose={onClose} />
        ) : null}
      </div>
    </div>
  );
}
