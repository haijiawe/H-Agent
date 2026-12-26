// Presentation-only surface for the host shell: panel bodies, tab strips, the
// per-panel error boundary and the searchable panel switcher. This file owns
// no layout state; every action comes in as a callback from MorrowHostShell.
import { Component, lazy, Suspense, useState } from 'react';
import type {
  DragEvent as ReactDragEvent,
  ErrorInfo,
  JSX,
  ReactNode,
} from 'react';
import { PlanPanel, PlanStrip } from '../../components/goals/PlanPanel';
import { DesktopPanel } from '../../components/dock/DesktopPanel';
import type { DesktopPanelApi } from '../../components/dock/DesktopPanel';
import { BrowserPanel } from '../../components/dock/BrowserPanel';
import type { SubagentRow } from '../../api/collaboration/subagents';
import type { WorkbenchOpenRequest } from '../../components/ide/Workbench';
import type { MorrowShellModel } from '../shared/types';
import { HostManuscript } from './HostManuscript';
import { HostJobsPanel, HostTrajectoryPanel, HostWorkPanel } from './HostWorkPanels';
import { MorrowGit } from '../workspace/MorrowGit';
import { MorrowTerminal } from '../workspace/MorrowTerminal';
import {
  HOST_PANELS,
  type HostDock,
  type HostLayoutState,
  type HostPanelId,
  type HostPanelMeta,
} from './morrowHostLayout';
import { t as ui } from '../../i18n';

/**
 * 文件工作台按需加载：宿主首屏不该为 Monaco 和文件树付一份 eager 预算。
 * `Workbench` 是命名导出，lazy 需要 default，所以这里包一层。
 */
const LazyWorkbench = lazy(async () => {
  const module = await import('../../components/ide/Workbench');
  return { default: module.Workbench };
});

/**
 * 团队页也只是打开时付费：它把子代理、交付、用量和团队板装在同一个懒加载块，
 * 不把这些路由与表单塞进每个会话的首屏。
 */
const LazyHostTeamPanel = lazy(async () => {
  const module = await import('./HostTeamPanel');
  return { default: module.HostTeamPanel };
});

/** 文件面板的空态：没有会话时，编辑器没有可读的根目录。 */
function HostFilesEmpty(): JSX.Element {
  return (
    <div className="mo-host-files-empty">
      <p className="mo-host-files-empty-title">{ui('morrow.host.files.empty')}</p>
      <p className="mo-host-files-empty-note">{ui('morrow.host.files.emptyNote')}</p>
    </div>
  );
}

/** 预览面板的空态：地址历史按会话保存，没有会话就没有可归属的页面。 */
function HostPreviewEmpty(): JSX.Element {
  return (
    <div className="mo-host-files-empty">
      <p className="mo-host-files-empty-title">{ui('morrow.host.preview.empty')}</p>
      <p className="mo-host-files-empty-note">{ui('morrow.host.preview.emptyNote')}</p>
    </div>
  );
}

/** 只有前端 fixture 的示例会话没有后端可读：别拿演示 id 去请求真实路由。 */
function HostDemoEmpty(): JSX.Element {
  return (
    <div className="mo-host-files-empty">
      <p className="mo-host-files-empty-title">{ui('morrow.board.panel.demoTitle')}</p>
      <p className="mo-host-files-empty-note">{ui('morrow.board.panel.demoNote')}</p>
    </div>
  );
}

/**
 * The one run-detail surface. Plan, tools, subagents, delivery, cost and team
 * boards are runtime facts about the same session; keeping them in separate
 * top-level tabs made the shell look like a product suite instead of an agent
 * workbench. The plan stays as a compact strip until the reader expands it.
 */
function HostRunPanel({
  model,
  onOpenFile,
  onOpenSubagent,
}: {
  model: MorrowShellModel;
  onOpenFile: (path: string, line?: number) => void;
  onOpenSubagent?: (row: SubagentRow) => void;
}): JSX.Element {
  const [planOpen, setPlanOpen] = useState(true);
  const workspace = model.sessions.find((session) => session.id === model.activeSessionId)?.workspace;
  return (
    <div className="mo-host-run">
      {model.planDetail === null || model.planDetail === undefined ? null : (
        <div className="mo-host-run-plan">
          <PlanStrip plan={model.planDetail} onOpen={() => setPlanOpen((open) => !open)} />
          {planOpen ? (
            <div className="mo-host-run-plan-body">
              <PlanPanel plan={model.planDetail} />
            </div>
          ) : null}
        </div>
      )}
      <div className="mo-host-run-body">
        <Suspense
          fallback={(
            <div className="mo-host-files-empty">
              <p className="mo-host-files-empty-title">{ui('morrow.host.files.loading')}</p>
            </div>
          )}
        >
          <LazyHostTeamPanel
            sessionId={model.activeSessionId}
            toolNames={model.toolNames ?? []}
            presents={model.presents ?? []}
            {...(workspace === undefined ? {} : { workspace })}
            onOpenFile={onOpenFile}
            {...(onOpenSubagent === undefined ? {} : { onOpenSubagent })}
          />
        </Suspense>
      </div>
    </div>
  );
}

function HostPlanPanel({ model }: { model: MorrowShellModel }): JSX.Element {
  const [open, setOpen] = useState(true);
  const plan = model.planDetail ?? null;
  if (plan === null || plan.items.length === 0) {
    return (
      <div className="mo-host-plan-panel">
        <p className="mo-host-empty">{ui('morrow.host.run.empty')}</p>
      </div>
    );
  }
  return (
    <div className="mo-host-plan-panel">
      <PlanStrip plan={plan} onOpen={() => setOpen((value) => !value)} />
      {open ? <PlanPanel plan={plan} /> : null}
    </div>
  );
}

function panelTabLabel(id: HostPanelId): string {
  switch (id) {
    case 'files': return '文件';
    case 'run': return '详情';
    case 'preview': return '浏览器';
    case 'desktop': return ui('ui.desktop.tab');
    default: return panelLabel(id);
  }
}

export function panelLabel(id: HostPanelId): string {
  const meta = HOST_PANELS.find((panel) => panel.id === id);
  return meta === undefined ? id : ui(meta.labelKey);
}

export function panelGlyph(id: HostPanelId): string {
  return HOST_PANELS.find((panel) => panel.id === id)?.glyph ?? '·';
}

export function shortPresentName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length === 0 ? path : parts[parts.length - 1]!;
}

export function hostTabId(dock: HostDock, id: HostPanelId): string {
  return `mo-host-tab-${dock}-${id}`;
}

export function hostPanelDomId(dock: HostDock, id: HostPanelId): string {
  return `mo-host-panel-${dock}-${id}`;
}

/**
 * A panel is a separate runtime surface: a bad file payload or a broken
 * third-party view must not blank the whole workbench. React has no hook for
 * this, so the boundary is a class; the fallback names the panel and retries
 * the mount without reloading the session.
 */
export class PanelBoundary extends Component<
  { label: string; children: ReactNode },
  { failed: boolean }
> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: Error, info: ErrorInfo): void {
    // Keep the trace local; the host has no telemetry endpoint yet, and
    // swallowing it would make a panel crash invisible in the console.
    console.error(`[host-panel:${this.props.label}]`, error, info.componentStack);
  }

  override render(): ReactNode {
    if (this.state.failed) {
      return (
        <div className="mo-host-panel-error" role="alert">
          <p className="mo-host-panel-error-title">{ui('morrow.host.panelError')}</p>
          <button
            type="button"
            className="button button-ghost"
            onClick={() => {
              this.setState({ failed: false });
            }}
          >{ui('morrow.host.panelRetry')}</button>
        </div>
      );
    }
    return this.props.children;
  }
}

/**
 * 面板内容。每个分支只负责把已有组件接上；关闭动作回到宿主的 closePanel，
 * 因为面板自己的标题栏在宿主里被隐藏了，关闭入口只剩标签上的 ×。
 */
export interface HostPanelActions {
  fileRequest: WorkbenchOpenRequest | null;
  changesRequest: number;
  changesTurn: number | null;
  onOpenFile: (path: string, line?: number) => void;
  /** Board drawer only: opening a child switches the centre chat. */
  onOpenSubagent?: (row: SubagentRow) => void;
  desktopApi: DesktopPanelApi;
}

export function renderHostPanelContent(
  id: HostPanelId,
  model: MorrowShellModel,
  close: (id: HostPanelId) => void,
  actions: HostPanelActions,
  guardDemo = false,
): JSX.Element {
  const onClose = (): void => close(id);
  const demoBlocked = guardDemo && model.source !== 'h';
  const live = !demoBlocked;
  // 示例会话的 activeSessionId 只是 fixture 标识，不是后端日志里的会话。
  // 构建台抽屉里拿 null，避免拿演示 id 去请求文件、轨迹、终端等真实路由。
  const panelModel: MorrowShellModel = demoBlocked ? { ...model, activeSessionId: null } : model;
  switch (id) {
    case 'files':
      if (!live) return <HostDemoEmpty />;
      if (panelModel.activeSessionId === null) return <HostFilesEmpty />;
      return (
        <Suspense
          fallback={(
            <div className="mo-host-files-empty">
              <p className="mo-host-files-empty-title">{ui('morrow.host.files.loading')}</p>
            </div>
          )}
        >
          <div className="mo-host-files">
            <LazyWorkbench
              dock
              compact={false}
              sessionId={panelModel.activeSessionId}
              connecting={model.status === 'connecting'}
              needsResync={model.status === 'resync'}
              turnChanges={model.turnChanges ?? []}
              agentWrite={model.agentWrite ?? null}
              openRequest={actions.fileRequest}
              changesRequest={actions.changesRequest}
              changesTurn={actions.changesTurn}
            />
          </div>
        </Suspense>
      );
    case 'run':
      return (
        <HostRunPanel
          model={panelModel}
          onOpenFile={actions.onOpenFile}
          {...(actions.onOpenSubagent === undefined ? {} : { onOpenSubagent: actions.onOpenSubagent })}
        />
      );
    case 'plan':
      return <HostPlanPanel model={panelModel} />;
    case 'manuscript':
      return <HostManuscript model={panelModel} />;
    case 'work':
      if (!live) return <HostDemoEmpty />;
      return <HostWorkPanel model={panelModel} onClose={onClose} />;
    case 'trajectory':
      if (!live) return <HostDemoEmpty />;
      return <HostTrajectoryPanel sessionId={panelModel.activeSessionId} />;
    case 'jobs':
      if (!live) return <HostDemoEmpty />;
      return <HostJobsPanel sessionId={panelModel.activeSessionId} />;
    case 'git':
      if (!live) return <HostDemoEmpty />;
      return <MorrowGit model={panelModel} onClose={onClose} />;
    case 'preview':
      if (!live) return <HostDemoEmpty />;
      if (panelModel.activeSessionId === null) return <HostPreviewEmpty />;
      return (
        <div className="mo-host-preview">
          <BrowserPanel sessionId={panelModel.activeSessionId} />
        </div>
      );
    case 'desktop':
      if (!live) return <HostDemoEmpty />;
      return <DesktopPanel api={actions.desktopApi} />;
    case 'terminal':
      return <MorrowTerminal model={panelModel} onClose={onClose} />;
  }
}

export function DockTabs({
  dock,
  ids,
  active,
  onActivate,
  onClose,
  onDragStart,
  onDragEnd,
  onDrop,
  onDragOver,
  onMenu,
  badges,
  fullscreen = false,
  onToggleFullscreen,
  onCloseDock,
}: {
  dock: HostDock;
  ids: readonly HostPanelId[];
  active: HostPanelId | null;
  onActivate: (id: HostPanelId) => void;
  onClose: (id: HostPanelId) => void;
  onDragStart: (event: ReactDragEvent<HTMLElement>, id: HostPanelId) => void;
  onDragEnd: () => void;
  onDrop: (event: ReactDragEvent<HTMLElement>, dock: HostDock, before: HostPanelId | null) => void;
  onDragOver: (event: ReactDragEvent<HTMLElement>) => void;
  onMenu: () => void;
  badges?: Partial<Record<HostPanelId, string>>;
  fullscreen?: boolean;
  onToggleFullscreen?: () => void;
  onCloseDock?: () => void;
}): JSX.Element {
  return (
    <div
      className="mo-host-tabs"
      role="tablist"
      aria-label={ui('morrow.host.panel')}
      onDragOver={onDragOver}
      onDrop={(event) => onDrop(event, dock, null)}
    >
      {ids.map((id) => {
        const selected = id === active;
        return (
          <div
            key={id}
            role="presentation"
            className={'mo-host-tab' + (selected ? ' is-active' : '')}
            draggable
            onDragStart={(event) => onDragStart(event, id)}
            onDragEnd={onDragEnd}
            onDragOver={onDragOver}
            onDrop={(event) => {
              event.stopPropagation();
              onDrop(event, dock, id);
            }}
          >
            <button
              type="button"
              role="tab"
              id={hostTabId(dock, id)}
              className="mo-host-tab-main"
              aria-selected={selected}
              tabIndex={selected ? 0 : -1}
              title={ui('morrow.host.dragHint')}
              onClick={() => onActivate(id)}
              onKeyDown={(event) => {
                const index = ids.indexOf(id);
                let nextIndex = -1;
                if (event.key === 'ArrowRight') nextIndex = (index + 1) % ids.length;
                else if (event.key === 'ArrowLeft') nextIndex = (index - 1 + ids.length) % ids.length;
                else if (event.key === 'Home') nextIndex = 0;
                else if (event.key === 'End') nextIndex = ids.length - 1;
                if (nextIndex < 0) return;
                event.preventDefault();
                const next = ids[nextIndex];
                if (next === undefined) return;
                onActivate(next);
                window.requestAnimationFrame(() => {
                  document.getElementById(hostTabId(dock, next))?.focus();
                });
              }}
            >
              <span className="mo-host-tab-glyph" aria-hidden="true">{panelGlyph(id)}</span>
              <span className="mo-host-tab-label mo-truncate">{panelTabLabel(id)}</span>
              {badges?.[id] === undefined ? null : (
                <span className="mo-host-tab-badge">{badges[id]}</span>
              )}
            </button>
            <button
              type="button"
              className="mo-host-tab-close"
              tabIndex={selected ? 0 : -1}
              aria-label={ui('morrow.host.close')}
              title={ui('morrow.host.close')}
              onDragStart={(event) => event.preventDefault()}
              onClick={(event) => {
                event.stopPropagation();
                onClose(id);
              }}
            >
              ×
            </button>
          </div>
        );
      })}
      <button
        type="button"
        className="mo-host-tab-add"
        aria-label={ui('morrow.host.menu')}
        title={ui('morrow.host.menu')}
        onClick={onMenu}
      >
        +
      </button>
      {dock === 'right' && onToggleFullscreen !== undefined ? (
        <button
          type="button"
          className="mo-host-tab-add mo-host-dock-btn"
          aria-label={fullscreen ? ui('morrow.host.exitFullscreen') : ui('morrow.host.fullscreen')}
          aria-pressed={fullscreen}
          title={fullscreen ? ui('morrow.host.exitFullscreen') : ui('morrow.host.fullscreen')}
          onClick={onToggleFullscreen}
        >
          <svg viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true">
            {fullscreen
              ? <path d="M13.5 6.5h-4v-4M2.5 9.5h4v4M9.5 6.5 14 2M6.5 9.5 2 14" />
              : <path d="M9.5 2.5h4v4M6.5 13.5h-4v-4M13.5 2.5 9 7M2.5 13.5 7 9" />}
          </svg>
        </button>
      ) : null}
      {dock === 'right' && onCloseDock !== undefined ? (
        <button
          type="button"
          className="mo-host-tab-add mo-host-dock-btn"
          aria-label={ui('morrow.host.close')}
          title={ui('morrow.host.close')}
          onClick={onCloseDock}
        >
          <svg viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true">
            <path d="M3.5 3.5 12.5 12.5M12.5 3.5 3.5 12.5" />
          </svg>
        </button>
      ) : null}
    </div>
  );
}

interface HostPanelMenuProps {
  panels: readonly HostPanelMeta[];
  isOpen: (panel: HostPanelMeta) => boolean;
  describe: (panel: HostPanelMeta, opened: boolean) => ReactNode;
  footerActions: ReactNode;
  layoutStudio: ReactNode;
  menuQuery: string;
  onMenuQueryChange: (value: string) => void;
  onClose: () => void;
  onOpenPanel: (id: HostPanelId) => void;
  onOpenPosition: (id: HostPanelId) => void;
}

/** Searchable panel switcher shared by the board and workbench layouts. */
export function HostPanelMenu({
  panels,
  isOpen,
  describe,
  footerActions,
  layoutStudio,
  menuQuery,
  onMenuQueryChange,
  onClose,
  onOpenPanel,
  onOpenPosition,
}: HostPanelMenuProps): JSX.Element {
  return (
    <>
      <button
        type="button"
        className="mo-host-menu-scrim"
        aria-label={ui('morrow.host.close')}
        onClick={onClose}
      />
      <section
        className={'mo-host-menu' + (layoutStudio !== null ? ' is-layout-studio' : '')}
        role="dialog"
        aria-label={ui('morrow.host.menu')}
      >
        {layoutStudio !== null ? layoutStudio : (
          <>
            <header className="mo-host-menu-head">
              <strong>{ui('morrow.host.menu')}</strong>
              <span className="mo-host-menu-hint">{ui('morrow.host.dragHint')}</span>
            </header>
            <input
              className="mo-host-menu-search"
              value={menuQuery}
              onChange={(event) => onMenuQueryChange(event.target.value)}
              placeholder={ui('morrow.host.search')}
              aria-label={ui('morrow.host.search')}
              autoFocus
            />
            <div className="mo-host-menu-list">
              {panels.map((panel) => {
                const opened = isOpen(panel);
                return (
                  <div className="mo-host-menu-rowwrap" key={panel.id}>
                    <button
                      type="button"
                      className={'mo-host-menu-row' + (opened ? ' is-open' : '')}
                      onClick={() => onOpenPanel(panel.id)}
                    >
                      <span className="mo-host-menu-glyph" aria-hidden="true">{panel.glyph}</span>
                      <span className="mo-host-menu-copy">
                        <span className="mo-host-menu-label">{ui(panel.labelKey)}</span>
                        <span className="mo-host-menu-desc">{describe(panel, opened)}</span>
                      </span>
                      <span className="mo-host-menu-state" aria-hidden="true">{opened ? '•' : '+'}</span>
                    </button>
                    <button
                      type="button"
                      className="mo-host-menu-pos"
                      data-testid="panel-position-open"
                      data-panel={panel.id}
                      aria-label={`${ui('morrow.host.panelPosition')}：${ui(panel.labelKey)}`}
                      title={ui('morrow.host.panelPosition')}
                      onClick={() => onOpenPosition(panel.id)}
                    >
                      ☰
                    </button>
                  </div>
                );
              })}
              {panels.length === 0 ? <p className="mo-host-empty">{ui('morrow.host.empty')}</p> : null}
            </div>
            <footer className="mo-host-menu-foot">
              <span>{ui('morrow.host.apiHint')}</span>
              <div className="bd-menu-actions">{footerActions}</div>
            </footer>
          </>
        )}
      </section>
    </>
  );
}

/** The left grip only exists when the left rail is in flow. */
export function showLeftResize(layout: HostLayoutState): boolean {
  return layout.sizes.left > 0;
}