import { useEffect, useState } from 'react';
import type { WorkbenchInfo } from '../../api/core/protocol';
import { t as ui } from '../../i18n';
import { WorkbenchPicker } from './WorkbenchPicker';
import '../../styles/shell/header.css';

export type SessionHeaderStatus = 'connecting' | 'live' | 'resync' | 'ended';

const STATUS_WORDS: Record<SessionHeaderStatus, string> = {
  connecting: 'status.connecting',
  live: 'status.live',
  resync: 'status.resync',
  ended: 'status.ended',
};

export interface SessionHeaderProps {
  title: string;
  status: SessionHeaderStatus;
  /** The recorded workbench slug, or null if the log predates the field. */
  workbench: string | null;
  packs: WorkbenchInfo[];
  model: string;
  loading?: boolean;
  switching: boolean;
  switchError: string | null;
  rightOpen: boolean;
  rightAvailable?: boolean;
  onToggleRight(): void;
  onSwitch(slug: string): void;
  onRename?(title: string): void;
  /** Ask the model for a fresh title from all prompts so far. */
  onRegenerateTitle?(): void;
  onOpenSearch?(): void;
  /** 打开可停靠工作台宿主（#/host，保留当前会话）。 */
  onOpenHost?(): void;
  onOpenDetails?(): void;
  onOpenMemory?(): void;
  onOpenSchedules?(): void;
  onOpenGoal?(): void;
  onOpenInbox?(): void;
  onOpenMaintenance?(): void;
  onOpenGuard?(): void;
  onOpenInspector?(): void;
  onBack(): void;
}

export function SessionHeader({
  title,
  status,
  workbench,
  packs,
  model,
  loading = false,
  switching,
  switchError,
  rightOpen,
  rightAvailable = true,
  onToggleRight,
  onSwitch,
  onRename,
  onRegenerateTitle,
  onOpenSearch,
  onOpenHost,
  onOpenDetails,
  onOpenMemory,
  onOpenSchedules,
  onOpenGoal,
  onOpenInbox,
  onOpenMaintenance,
  onOpenGuard,
  onOpenInspector,
  onBack,
}: SessionHeaderProps) {
  const word = ui(STATUS_WORDS[status]);
  const rightLabel = ui(rightOpen ? 'header.collapseRight' : 'header.expandRight');
  const backLabel = ui('ui.dcdc8dd239');
  const renameLabel = ui('重命名');
  const regenerateLabel = ui('重新生成标题');
  const [renaming, setRenaming] = useState(false);
  const [draft, setDraft] = useState(title);
  useEffect(() => setDraft(title), [title]);
  const commit = (): void => {
    const next = draft.trim();
    setRenaming(false);
    if (next !== '' && next !== title) onRename?.(next);
  };
  const tools = [
    { id: 'search', label: '搜索', title: 'ui.2b01bb6291', glyph: '⌕', open: onOpenSearch },
    { id: 'host', label: '工作台', glyph: '▦', open: onOpenHost },
    { id: 'details', label: 'ui.sessionDetails', accessibleLabel: 'ui.sessionDetails.title', glyph: '◎', open: onOpenDetails },
    { id: 'memory', label: '记忆', glyph: '◈', open: onOpenMemory },
    { id: 'goal', label: '目标', glyph: '◉', open: onOpenGoal },
    { id: 'schedules', label: '定时', glyph: '◷', open: onOpenSchedules },
    { id: 'inbox', label: '队列', glyph: '⇥', open: onOpenInbox },
    { id: 'maintenance', label: 'tool.worktree', glyph: '⑂', open: onOpenMaintenance },
    { id: 'guard', label: '护栏', glyph: '⚖', open: onOpenGuard },
    { id: 'inspector', label: '检查器', glyph: '≣', open: onOpenInspector },
  ].filter((tool) => tool.open !== undefined);

  return (
    <header className="hs-head" data-testid="session-header">
      <div className="hs-heading">
        <button type="button" className="button button-ghost hs-back" title={backLabel} aria-label={backLabel} onClick={onBack}>
          <span aria-hidden="true">←</span>
        </button>
        <div className="hs-identity">
          {renaming && onRename ? (
            <input
              className="hs-title-input"
              data-testid="session-title-input"
              aria-label={renameLabel}
              value={draft}
              autoFocus
              maxLength={60}
              onChange={(event) => setDraft(event.target.value)}
              onBlur={commit}
              onKeyDown={(event) => {
                if (event.key === 'Enter') commit();
                if (event.key === 'Escape') {
                  setDraft(title);
                  setRenaming(false);
                }
              }}
            />
          ) : (
            <h1 className="hs-title" data-testid="session-header-title" title={title}>{title}</h1>
          )}
          {onRegenerateTitle && !renaming && (
            <button
              type="button"
              className="button button-ghost hs-regenerate"
              data-testid="session-regenerate-title"
              title={regenerateLabel}
              aria-label={regenerateLabel}
              onClick={onRegenerateTitle}
            >
              <span aria-hidden="true">↻</span>
            </button>
          )}
          {onRename && !renaming && (
            <button
              type="button"
              className="button button-ghost hs-rename"
              data-testid="session-rename"
              title={renameLabel}
              aria-label={renameLabel}
              onClick={() => setRenaming(true)}
            >
              <span aria-hidden="true">✎</span>
            </button>
          )}
        </div>
        <div className="hs-connection">
          <span className={`hs-status hs-status-${status}`} data-testid="session-status" title={ui('dyn.bebfc5bfbf', { v1: word })}>
            <span className={`hs-dot hs-dot-${status}`} aria-hidden="true" />
            <span className="hs-status-word">{word}</span>
          </span>
          <span
            className="hs-model"
            data-testid="session-header-model"
            title={loading ? ui('dyn.98dd3c1978') : model === '' ? ui('dyn.812b79c048') : ui('dyn.602bf38357', { v1: model })}
          >
            {loading ? ui('ui.f950213ab7') : model === '' ? ui('dyn.f1b46a8c5d') : model}
          </span>
        </div>
        <WorkbenchPicker
          value={workbench}
          packs={packs}
          disabled={switching}
          loading={loading}
          error={switchError}
          onPick={onSwitch}
        />
        {rightAvailable && (
          <button
            type="button"
            className="button button-ghost hs-right"
            data-testid="session-right-toggle"
            aria-pressed={rightOpen}
            aria-label={rightLabel}
            title={rightLabel}
            onClick={onToggleRight}
          >
            <span className="hs-right-icon" aria-hidden="true" />
            <span className="hs-right-label" aria-hidden="true">{rightLabel}</span>
          </button>
        )}
      </div>
      {tools.length > 0 && (
        <div className="hs-tools" role="group" aria-label={ui('会话工具')}>
          {tools.map(({ id, label, accessibleLabel, title: tooltip, glyph, open }) => (
            <button
              key={id}
              type="button"
              className="button button-ghost hs-tool"
              data-testid={`session-open-${id}`}
              title={ui(tooltip ?? accessibleLabel ?? label)}
              aria-label={ui(accessibleLabel ?? label)}
              onClick={open}
            >
              <span className="hs-tool-glyph" aria-hidden="true">{glyph}</span>
              <span className="hs-tool-label">{ui(label)}</span>
            </button>
          ))}
        </div>
      )}
    </header>
  );
}
