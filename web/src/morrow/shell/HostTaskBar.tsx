import type { JSX } from 'react';
import { t as ui } from '../../i18n';
import type { MorrowShellModel } from '../shared/types';

export interface HostTaskBarProps {
  model: MorrowShellModel;
  workspaceLabel: string;
  onOpenChanges: (turn: number) => void;
  onOpenPlan: () => void;
}

const STATUS_TEXT: Record<MorrowShellModel['status'], string> = {
  connecting: '连接中',
  live: '就绪',
  resync: '同步中',
  ended: '已结束',
};

/**
 * 会话头下方的任务摘要条：把原型里「当前目标 / 状态 / 工作区 / 计划 / 改动」
 * 这一行落到真实会话数据上；没有数据和入口时就不画多余按钮。
 */
export function HostTaskBar({
  model,
  workspaceLabel,
  onOpenChanges,
  onOpenPlan,
}: HostTaskBarProps): JSX.Element {
  const latest = model.turnChanges !== undefined && model.turnChanges.length > 0
    ? (model.turnChanges[model.turnChanges.length - 1] ?? null)
    : null;
  const fileCount = latest === null ? 0 : latest.files.length;
  const plan = model.plan;
  return (
    <div className="mo-host-taskbar" role="status">
      <span className="mo-host-taskbar-goal mo-truncate">
        {model.title || ui('morrow.sidebar.newSession')}
      </span>
      <span className="mo-host-taskbar-status">
        <span className={'mo-status-dot is-' + model.status} aria-hidden="true" />
        {STATUS_TEXT[model.status]}
      </span>
      {workspaceLabel === '' ? null : (
        <span className="mo-host-taskbar-meta mo-truncate">工作区 {workspaceLabel}</span>
      )}
      {plan === null ? null : (
        <span className="mo-host-taskbar-meta mo-mono">计划 {plan.done}/{plan.total}</span>
      )}
      {latest === null ? null : (
        <span className="mo-host-taskbar-meta mo-mono">
          改动 {fileCount} 个文件
          {latest.added > 0 ? ` +${latest.added}` : ''}
          {latest.removed > 0 ? ` -${latest.removed}` : ''}
        </span>
      )}
      <span className="mo-host-spacer" />
      {latest === null ? null : (
        <button type="button" className="mo-host-taskbar-link" onClick={() => onOpenChanges(latest.turn)}>
          查看改动
        </button>
      )}
      {plan === null ? null : (
        <button type="button" className="mo-host-taskbar-link" onClick={onOpenPlan}>
          打开计划
        </button>
      )}
    </div>
  );
}