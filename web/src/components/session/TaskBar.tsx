import type { Goal } from '../../api/delivery/goal';
import { fileUnit, t as ui } from '../../i18n';
import { planCounts, type Plan } from '../../state/session/plan';
import { GoalPill } from '../goals/GoalPill';

export type TaskTone = 'good' | 'busy' | 'wait' | 'muted' | 'bad';

export interface TaskBarProps {
  goal: Goal | null;
  goalError?: string | null;
  status: string;
  /** Idle alone cannot distinguish a fresh session from a failed or stopped turn. */
  lastTurnReason?: string | null;
  tone: TaskTone;
  plan: Plan | null;
  changedFiles: number;
  addedLines: number;
  removedLines: number;
  workspace: string;
  workspacePath?: string;
  blocksLabel?: string | null;
  blocksTitle?: string | null;
  rightAvailable: boolean;
  onOpenPlan: () => void;
  onOpenChanges?: (() => void) | undefined;
}

function activityText(
  status: string,
  plan: Plan | null,
  changedFiles: number,
  lastTurnReason: string | null,
): string | null {
  if (status === 'awaiting_approval') return ui('task.activity.wait');
  if (status === 'running') {
    const step = plan?.items.find((item) => item.status === 'in_progress');
    return step === undefined ? ui('task.activity.running') : ui('task.activity.step', { step: step.text });
  }
  if (status === 'ended' || status === 'aborted') return ui('task.activity.ended');
  if (lastTurnReason === 'error') return ui('task.activity.failed');
  if (lastTurnReason === 'blocked') return ui('task.activity.blocked');
  if (lastTurnReason === 'cancelled') return ui('task.activity.stopped');
  if (lastTurnReason === 'completed') {
    if (plan !== null && !plan.items.every((item) => item.status === 'completed')) {
      return ui('task.activity.planOpen');
    }
    return changedFiles > 0 ? ui('task.activity.done') : ui('task.activity.completed');
  }
  if (changedFiles > 0) return ui('task.activity.done');
  if (plan !== null && plan.items.every((item) => item.status === 'completed')) {
    return ui('plan.allDone');
  }
  return null;
}

export function TaskBar({
  goal,
  goalError = null,
  status,
  lastTurnReason = null,
  tone,
  plan,
  changedFiles,
  addedLines,
  removedLines,
  workspace,
  workspacePath,
  blocksLabel = null,
  blocksTitle,
  rightAvailable,
  onOpenPlan,
  onOpenChanges,
}: TaskBarProps) {
  const goalText = goalError === null ? (goal?.text.trim() ?? '') : '';
  const hasGoal = goal !== null || goalError !== null;
  const activity = activityText(status, plan, changedFiles, lastTurnReason);
  const total = plan?.items.length ?? 0;
  const done = plan === null ? 0 : planCounts(plan.items).completed;
  const hasBlocks = blocksLabel !== null && blocksLabel !== '';
  const hasFacts = plan !== null || changedFiles > 0 || hasBlocks;
  if (!hasGoal && activity === null && workspace === '' && !hasFacts) return null;

  const action = changedFiles > 0 && onOpenChanges !== undefined
    ? { label: ui('task.openChanges'), run: onOpenChanges }
    : plan !== null && rightAvailable
      ? { label: ui('task.openPlan'), run: onOpenPlan }
      : null;

  return (
    <section className="task-bar" data-testid="task-bar" aria-label={ui('task.kicker')}>
      {hasGoal && (
        <div className="task-bar-goal">
          {goalText !== '' && <h2 className="task-bar-title" title={goalText}>{goalText}</h2>}
          <GoalPill goal={goal} error={goalError} showText={false} />
        </div>
      )}
      {activity !== null && (
        <span className={`task-bar-state task-bar-state-${tone}`} data-testid="task-bar-state" title={activity}>
          <span className="task-bar-dot" aria-hidden="true" />
          <span className="task-bar-activity">{activity}</span>
          <span className="task-bar-signal" aria-hidden="true">
            <i />
            <i />
            <i />
            <i />
          </span>
        </span>
      )}
      {workspace !== '' && (
        <span className="task-bar-workspace" title={workspacePath ?? workspace}>
          {workspace}
        </span>
      )}
      {hasFacts && (
        <div className="task-bar-facts">
          {plan !== null && (
            <span className="task-bar-fact">
              <span>{ui('task.plan')}</span>
              <b>{String(done)}/{String(total)}</b>
              {total > 0 && <progress className="task-bar-progress" value={done} max={total} aria-hidden="true" />}
            </span>
          )}
          {changedFiles > 0 && (
            <span className="task-bar-fact">
              <span>{ui('ui.3d32e0a3a6')}</span>
              <b>{String(changedFiles)}{fileUnit(changedFiles)}</b>
              <span className="task-bar-add">{`+${String(addedLines)}`}</span>
              <span className="task-bar-del">{`−${String(removedLines)}`}</span>
            </span>
          )}
          {hasBlocks && (
            <span className="task-bar-fact session-compressed" title={blocksTitle ?? undefined}>{blocksLabel}</span>
          )}
        </div>
      )}
      {action !== null && (
        <button type="button" className="button task-bar-action" onClick={action.run}>
          {action.label}
        </button>
      )}
    </section>
  );
}
