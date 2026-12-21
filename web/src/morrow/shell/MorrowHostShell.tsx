// React 宿主壳：固定左栏/中列 + 可停靠的右栏与底栏。
//
// 这不是 MorrowShell 的换皮。MorrowShell 的右栏一次只画一个视图，视图之间
// 只能通过导航切换；这里把面板变成可拖动的标签，右栏和底栏都能接收，布局
// 与尺寸写 localStorage。左栏会话与中列对话保留固定轨道：它们承载路由和
// 输入焦点，跟着标签跑会把「现在在看哪个会话」变成布局状态。
//
// 面板内容全部复用已有组件；宿主只负责 chrome（标签、拖拽、尺寸、预设、
// 面板菜单）。面板自己的标题栏在宿主里隐藏，避免一个面板两条标题。
import { Component, lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  CSSProperties,
  DragEvent as ReactDragEvent,
  ErrorInfo,
  JSX,
  KeyboardEvent as ReactKeyboardEvent,
  PointerEvent as ReactPointerEvent,
  ReactNode,
} from 'react';
import { MorrowTitlebar } from './MorrowTitlebar';
import { HostConvHeader } from './HostConvHeader';
import { HostTaskBar } from './HostTaskBar';
import { HostManuscript } from './HostManuscript';
import { BoardActivity, BoardContext, BoardDiff, BoardPlan, BoardTeam } from './HostBoardPanels';
import { MorrowSidebar } from './MorrowSidebar';
import { MorrowPalette } from './MorrowPalette';
import { MorrowConversation } from '../conversation/MorrowConversation';
import { MorrowSubagentChat } from '../conversation/MorrowSubagentChat';
import type { SubagentRow } from '../../api/collaboration/subagents';
import { HostJobsPanel, HostTrajectoryPanel, HostWorkPanel } from './HostWorkPanels';
import { MorrowComposer } from '../conversation/MorrowComposer';
import type { ProviderCatalog } from '../../api/providers/models';
import type { ModelSwitchReply, ProviderEffortReply } from '../../api/providers/providers';
import { MorrowGit } from '../workspace/MorrowGit';
import { MorrowTerminal } from '../workspace/MorrowTerminal';
import { BrowserPanel } from '../../components/dock/BrowserPanel';
import { DesktopPanel } from '../../components/dock/DesktopPanel';
import type { DesktopPanelApi } from '../../components/dock/DesktopPanel';
import { AgentClient, captureToken } from '../../api/core/client';
import { PlanPanel, PlanStrip } from '../../components/goals/PlanPanel';
import type { MorrowShellModel } from '../shared/types';
import type { WorkbenchOpenRequest } from '../../components/ide/Workbench';
import { readBrowserUrl } from '../../state/workspace/browser';
import { compactSession, downloadSessionLog, searchPaths } from '../../api/workspace/workbench';
import {
  HOST_PANEL_IDS,
  HOST_PANELS,
  HOST_DEFAULT_SIZES,
  HOST_FLOAT_LIMITS,
  HOST_SIZE_LIMITS,
  HOST_STORAGE_KEY,
  applyHostPreset,
  applyHostSavedLayout,
  autoTileHostFloats,
  captureHostLayoutSnapshot,
  clampHostFloatRect,
  clampHostSize,
  closeHostPanel,
  defaultHostLayout,
  deleteHostSavedLayout,
  enterHostCanvasMode,
  exitHostCanvasMode,
  exportHostLayout,
  floatHostPanel,
  floatWindowOf,
  focusHostFloat,
  importHostLayout,
  loadHostLayout,
  minimizeHostFloat,
  moveHostFloat,
  moveHostFloatSnapped,
  moveHostPanel,
  openHostPanel,
  placeHostFloatInSlot,
  placementOfPanel,
  renameHostSavedLayout,
  resizeHostFloatSnapped,
  restoreHostFloat,
  saveHostLayout,
  saveHostSavedLayout,
  sendHostFloatToBack,
  setHostActive,
  setHostDockOpen,
  setHostPanelPlacement,
  setHostSizes,
  setHostSnapSettings,
  switchHostLayoutMode,
  toggleHostFloatLocked,
  toggleHostFloatMaximized,
  type HostDock,
  type HostFloatRect,
  type HostFloatSlot,
  type HostLayoutState,
  type HostPanelId,
  type HostPlacement,
  type HostPreset,
  type HostViewport,
  type WorkspaceHostApi,
} from './morrowHostLayout';
import { LayoutStudio } from './LayoutStudio';
import type { ApprovalDecision, PendingApproval } from '../../api/core/types';
import { ApprovalDialog } from '../../components/session/approvals/ApprovalDialog';
import { RetryTurnBanner } from '../../components/session/RetryTurnBanner';
import { ErrorBanner } from '../../components/ui/ErrorBanner';
import type { FailedTurn } from '../../state/session/retryTurn';
import { t as ui } from '../../i18n';
import './morrow-host.css';
import './morrow-host-shell.css';
import './morrow-board.css';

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

/** 宿主对话列里的失败回合收尾条；状态由 MorrowHostPage 持有。 */
export interface HostRetryPrompt {
  target: FailedTurn;
  busy: 'continue' | 'retry' | null;
  onContinue: () => void;
  onRetry: () => void;
  onAbandon: () => void;
}

export interface MorrowHostShellProps {
  model: MorrowShellModel;
  /** 默认是可停靠工作台；构建台（方案 A）由宿主页传入 board。 */
  variant?: 'workbench' | 'board';
  onNewSession: () => void;
  /** Start the next conversation inside one folder, without a global chip. */
  onNewSessionIn?: (workspace: string) => void;
  /** Folders shown as first-class navigation in the sidebar. */
  workspaces?: string[];
  workspaceTitles?: Readonly<Record<string, string>>;
  removedWorkspaces?: readonly string[];
  workspace?: string;
  onPickWorkspace?: () => Promise<string | null>;
  /** Remove a registered folder from the rail; sessions stay under Ungrouped. */
  onRemoveWorkspace?: (path: string) => void;
  onRenameWorkspace?: (path: string, title: string) => void;
  sidebarGroupBy?: import('../../state/preferences/preferences').SidebarGroupBy;
  onSidebarGroupBy?: (mode: import('../../state/preferences/preferences').SidebarGroupBy) => void;
  sidebarArchived?: import('../../state/preferences/preferences').SidebarArchived;
  onSidebarArchived?: (mode: import('../../state/preferences/preferences').SidebarArchived) => void;
  pins?: ReadonlySet<string>;
  onTogglePin?: (id: string) => void;
  workspacePicking?: boolean;
  workspaceError?: string | null;
  onOpenSession: (id: string) => void;
  onOpenSettings: () => void;
  onLeave: () => void;
  onSend: (text: string) => Promise<boolean>;
  /** 宿主输入区的附件与计划位；demo 只有 onSend。 */
  onSendRich?: (
    text: string,
    attachments: readonly import('../../api/core/client').OutgoingAttachment[],
    plan: boolean,
  ) => Promise<boolean>;
  /** Append text to the running turn; Ctrl/Cmd+Enter uses it. */
  onSteer?: (text: string) => Promise<boolean>;
  /** Live only: POST a message into the durable next-turn queue. */
  onQueueMessage?: (
    text: string,
    attachments: readonly import('../../api/core/client').OutgoingAttachment[],
    plan: boolean,
  ) => Promise<boolean>;
  /** Live only: durable inbox API + current session/stream cursor. */
  inboxApi?: import('../../api/core/client').AgentApi;
  inboxSessionId?: string;
  inboxSeq?: number;
  /** Live upstream catalogue for the composer's model picker. Omitted in demo. */
  modelOptions?: () => Promise<ProviderCatalog>;
  /** Switch the running model; the next turn uses it without a restart. */
  onSelectModel?: (model: string) => Promise<ModelSwitchReply>;
  /** The reasoning level in force; empty means provider default. */
  effort?: string;
  /** Whether the running line's wire has a reasoning-effort field. */
  effortSupported?: boolean;
  /** Change the reasoning level for the next turn; omitted in demo. */
  onSelectEffort?: (level: string) => Promise<ProviderEffortReply>;
  /** Switch this session to a permission preset; omitted in demo. */
  onSelectPermission?: (preset: string, confirm?: boolean) => Promise<boolean>;
  onStop: () => Promise<boolean>;
  /** Live only: copy this log through a completed turn into a child session. */
  onFork?: (atSeq: number) => Promise<void>;
  /** Live only: record an operator's like/dislike on one assistant message. */
  onFeedback?: (targetSeq: number, rating: 'like' | 'dislike') => Promise<boolean>;
  /** 真实会话的待审批；demo 不传，宿主仍能独立渲染。 */
  pendingApproval?: PendingApproval | null;
  onDecideApproval?: (decision: ApprovalDecision, note?: string) => Promise<unknown> | void;
  /** Live only: cancel the host deadline once the person touches the card. */
  onHoldApproval?: (approvalId: string) => Promise<unknown> | void;
  /** 真实会话的失败回合；demo 不传，宿主仍能独立渲染。 */
  retryPrompt?: HostRetryPrompt | null;
  /** 发送 / 重试 / 停止等动作的失败；不是日志里的回合错误。 */
  actionError?: string | null;
  onDismissActionError?: () => void;
  onRenameSession: (id: string, title: string) => void;
  onArchiveSession: (id: string) => void;
  onDeleteSession: (id: string) => void;
}

const MOBILE_QUERY = '(max-width: 1023px)';
const DRAG_MIME = 'application/x-agent-host-panel';

function readCompact(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false;
  return window.matchMedia(MOBILE_QUERY).matches;
}

function readViewport(): HostViewport {
  if (typeof window === 'undefined') return { width: 1280, height: 800 };
  return { width: window.innerWidth, height: window.innerHeight };
}

function browserStorage(): Pick<Storage, 'getItem' | 'setItem'> | null {
  if (typeof window === 'undefined') return null;
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

/**
 * 第一次进入 Coding 时，只有「没有保存过宿主布局」且这个会话已经留下过浏览器
 * 地址」才把预览放在前面。没有地址时不抢文件页，避免每次打开都是一个空 iframe；
 * 有地址时不把用户上一次看过的页面藏到第三个标签里。
 */
function initialHostLayout(
  storage: Pick<Storage, 'getItem' | 'setItem'> | null,
  model: MorrowShellModel,
): HostLayoutState {
  const fallback: HostPreset = model.workbench === 'coding' ? 'coding' : 'general';
  const layout = loadHostLayout(storage, fallback);
  if (storage === null || model.workbench !== 'coding' || model.activeSessionId === null) {
    return layout;
  }
  try {
    if (storage.getItem(HOST_STORAGE_KEY) !== null) return layout;
  } catch {
    return layout;
  }
  if (!layout.right.includes('preview')) return layout;
  if (readBrowserUrl(model.activeSessionId) === null) return layout;
  return { ...layout, activeRight: 'preview', rightOpen: true };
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

function panelLabel(id: HostPanelId): string {
  const meta = HOST_PANELS.find((panel) => panel.id === id);
  return meta === undefined ? id : ui(meta.labelKey);
}

function panelGlyph(id: HostPanelId): string {
  return HOST_PANELS.find((panel) => panel.id === id)?.glyph ?? '·';
}

function shortPresentName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length === 0 ? path : parts[parts.length - 1]!;
}

function hostTabId(dock: HostDock, id: HostPanelId): string {
  return `mo-host-tab-${dock}-${id}`;
}

function hostPanelDomId(dock: HostDock, id: HostPanelId): string {
  return `mo-host-panel-${dock}-${id}`;
}

/**
 * A panel is a separate runtime surface: a bad file payload or a broken
 * third-party view must not blank the whole workbench. React has no hook for
 * this, so the boundary is a class; the fallback names the panel and retries
 * the mount without reloading the session.
 */
class PanelBoundary extends Component<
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
interface HostPanelActions {
  fileRequest: WorkbenchOpenRequest | null;
  changesRequest: number;
  changesTurn: number | null;
  onOpenFile: (path: string, line?: number) => void;
  /** Board drawer only: opening a child switches the centre chat. */
  onOpenSubagent?: (row: SubagentRow) => void;
  desktopApi: DesktopPanelApi;
}

function panelContent(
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

function DockTabs({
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

export function MorrowHostShell({
  model,
  variant = 'workbench',
  onNewSession,
  onNewSessionIn,
  workspaces = [],
  workspaceTitles,
  removedWorkspaces,
  workspace = '',
  onPickWorkspace,
  onRemoveWorkspace,
  onRenameWorkspace,
  sidebarGroupBy,
  onSidebarGroupBy,
  sidebarArchived,
  onSidebarArchived,
  pins,
  onTogglePin,
  workspacePicking = false,
  workspaceError = null,
  onOpenSession,
  onOpenSettings,
  onLeave,
  onSend,
  onSendRich,
  onQueueMessage,
  inboxApi,
  inboxSessionId,
  inboxSeq = 0,
  onSteer,
  modelOptions,
  onSelectModel,
  effort = '',
  effortSupported = false,
  onSelectEffort,
  onSelectPermission,
  onStop,
  onFork,
  onFeedback,
  pendingApproval = null,
  onDecideApproval,
  onHoldApproval,
  retryPrompt = null,
  actionError = null,
  onDismissActionError,
  onRenameSession,
  onArchiveSession,
  onDeleteSession,
}: MorrowHostShellProps): JSX.Element {
  const storage = useMemo(browserStorage, []);
  const [layout, setLayoutState] = useState<HostLayoutState>(() =>
    initialHostLayout(storage, model),
  );
  // 布局命令可能在同一帧里连续发出（页面脚本、拖拽、菜单都算）。用 ref 先记下
  // 计算后的状态，getState 才不会读到上一帧；React 的 setState 仍然只用于渲染。
  const layoutRef = useRef(layout);
  const commitLayout = useCallback((update: (current: HostLayoutState) => HostLayoutState) => {
    const next = update(layoutRef.current);
    layoutRef.current = next;
    setLayoutState(next);
  }, []);

  // The `@` picker asks the server that owns the session's workspace, not a
  // guessed file list. A blank answer is still a real answer: no session, no
  // references.
  const activeSessionId = model.activeSessionId;
  const [commandNotice, setCommandNotice] = useState<string>('');
  const searchWorkspacePaths = useCallback(
    async (query: string) => {
      if (activeSessionId === null) {
        return { query, entries: [], visited: 0, truncated: false };
      }
      return await searchPaths(activeSessionId, query);
    },
    [activeSessionId],
  );

  const downloadSessionLogFile = useCallback(async (): Promise<void> => {
    if (activeSessionId === null) return;
    setCommandNotice('');
    try {
      const blob = await downloadSessionLog(activeSessionId);
      const url = URL.createObjectURL(blob);
      const link = document.createElement('a');
      link.href = url;
      link.download = `${activeSessionId}.jsonl`;
      document.body.appendChild(link);
      link.click();
      link.remove();
      window.setTimeout(() => { URL.revokeObjectURL(url); }, 1000);
    } catch (cause) {
      setCommandNotice(cause instanceof Error ? cause.message : String(cause));
    }
  }, [activeSessionId]);

  const compactSessionHistory = useCallback(async (): Promise<void> => {
    if (activeSessionId === null) return;
    setCommandNotice('');
    try {
      const answer = await compactSession(activeSessionId);
      setCommandNotice(answer.compacted ? ui('composer.compacted') : ui('composer.nothingToCompact'));
    } catch (cause) {
      setCommandNotice(cause instanceof Error ? cause.message : String(cause));
    }
  }, [activeSessionId]);

  // The host first paints the demo model while the live session detail is in
  // flight. When that detail says the session started in Coding, open the
  // coding view once — but only if the reader has not already arranged a
  // layout of their own.
  const appliedWorkbench = useRef<string | null>(null);
  useEffect(() => {
    const pack = model.workbench ?? '';
    if (pack === '' || appliedWorkbench.current === pack) return;
    appliedWorkbench.current = pack;
    const current = layoutRef.current;
    if (current.preset !== 'general') return;
    if (pack === 'coding') {
      const wantsPreview =
        model.activeSessionId !== null && readBrowserUrl(model.activeSessionId) !== null;
      commitLayout((state) => {
        const next = applyHostPreset(state, 'coding');
        return wantsPreview ? { ...next, activeRight: 'preview' } : next;
      });
    }
  }, [model.workbench, model.activeSessionId, commitLayout]);
  const [compact, setCompact] = useState(readCompact);
  const [boardMode, setBoardMode] = useState(variant === 'board');
  const [boardRightOpen, setBoardRightOpen] = useState(true);
  const [boardPanel, setBoardPanel] = useState<HostPanelId | null>(null);
  const [boardSubagent, setBoardSubagent] = useState<SubagentRow | null>(null);
  const useBoard = boardMode && !compact && variant === 'board';
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [fileRequest, setFileRequest] = useState<WorkbenchOpenRequest | null>(null);
  const fileRequestSeq = useRef(0);
  const [changesRequest, setChangesRequest] = useState(0);
  const [changesTurn, setChangesTurn] = useState<number | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [menuQuery, setMenuQuery] = useState('');
  const [positionTarget, setPositionTarget] = useState<HostPanelId | null>(null);
  const [layoutCopied, setLayoutCopied] = useState(false);
  const [mobilePanel, setMobilePanel] = useState<HostPanelId | null>(null);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [rightFullscreen, setRightFullscreen] = useState(false);
  const [query, setQuery] = useState('');
  const [draft, setDraft] = useState('');
  const [dragging, setDragging] = useState<HostPanelId | null>(null);
  const [resizeHint, setResizeHint] = useState<ResizeHint | null>(null);
  const [viewport, setViewport] = useState<HostViewport>(() => readViewport());
  const viewportRef = useRef<HostViewport>(viewport);
  const [visited, setVisited] = useState<ReadonlySet<HostPanelId>>(() => {
    const initial = new Set<HostPanelId>();
    if (layout.activeRight !== null) initial.add(layout.activeRight);
    if (layout.activeBottom !== null) initial.add(layout.activeBottom);
    return initial;
  });
  const searchRef = useRef<HTMLInputElement | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const sheetRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    setBoardSubagent(null);
  }, [activeSessionId]);

  useEffect(() => {
    if (!useBoard) return undefined;
    const onKey = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return;
      if (boardPanel !== null) {
        event.preventDefault();
        setBoardPanel(null);
      } else if (menuOpen) {
        event.preventDefault();
        setMenuOpen(false);
      } else if (boardSubagent !== null) {
        event.preventDefault();
        setBoardSubagent(null);
      }
    };
    document.addEventListener('keydown', onKey);
    return () => { document.removeEventListener('keydown', onKey); };
  }, [useBoard, boardPanel, menuOpen, boardSubagent]);

  useEffect(() => {
    const syncViewport = (): void => {
      const next = readViewport();
      viewportRef.current = next;
      setViewport((previous) =>
        previous.width === next.width && previous.height === next.height ? previous : next,
      );
    };
    syncViewport();
    window.addEventListener('resize', syncViewport);
    return () => { window.removeEventListener('resize', syncViewport); };
  }, []);

  // 窗口变窄时把浮动窗收回可视区域，避免下次找不到窗口。
  useEffect(() => {
    viewportRef.current = viewport;
    commitLayout((current) => {
      if (current.floats.length === 0) return current;
      let changed = false;
      const floats = current.floats.map((window) => {
        const clamped = clampHostFloatRect(window, viewport);
        if (
          clamped.x === window.x &&
          clamped.y === window.y &&
          clamped.width === window.width &&
          clamped.height === window.height
        ) {
          return window;
        }
        changed = true;
        return { ...window, ...clamped };
      });
      return changed ? { ...current, floats } : current;
    });
  }, [viewport, commitLayout]);

  useEffect(() => {
    saveHostLayout(storage, layout);
  }, [layout, storage]);

  // Closing the panel sheet also leaves the position sub-page; reopening starts
  // from the panel list instead of a stale "panel position" screen.
  useEffect(() => {
    if (!menuOpen) setPositionTarget(null);
  }, [menuOpen]);

  // 宿主命令面：页面脚本、agent 和以后的 command bus 都从这里改布局，
  // 不直接碰 .mo-host DOM。方法内部只调用 morrowHostLayout 的纯函数，
  // 所以同样的命令在测试里也能复现。
  const hostApi = useMemo<WorkspaceHostApi>(() => ({
    getState: () => ({
      ...layoutRef.current,
      right: [...layoutRef.current.right],
      bottom: [...layoutRef.current.bottom],
      sizes: { ...layoutRef.current.sizes },
      floats: layoutRef.current.floats.map((window) => ({ ...window })),
      savedLayouts: layoutRef.current.savedLayouts.map((layoutItem) => ({
        ...layoutItem,
        snapshot: captureHostLayoutSnapshot(layoutItem.snapshot),
      })),
    }),
    panels: () => HOST_PANELS,
    applyPreset: (preset) => commitLayout((current) => applyHostPreset(current, preset)),
    openPanel: (id, dock) => {
      commitLayout((current) => {
        const opened = current.right.includes(id) || current.bottom.includes(id)
          ? current
          : openHostPanel(current, id, viewportRef.current);
        return dock === undefined ? opened : moveHostPanel(opened, id, dock);
      });
      // 命令面和 UI 菜单面走同一条打开路径：窄屏下也要把 sheet 拉起来，
      // 否则脚本能改布局状态，用户却看不到面板。
      if (compact) setMobilePanel(id);
    },
    closePanel: (id) => {
      commitLayout((current) => closeHostPanel(current, id));
      setMobilePanel((current) => (current === id ? null : current));
    },
    movePanel: (id, dock, before) => commitLayout((current) => moveHostPanel(current, id, dock, before)),
    floatPanel: (id, rect) =>
      commitLayout((current) => floatHostPanel(current, id, rect, viewportRef.current)),
    setPanelPlacement: (id, placement) =>
      commitLayout((current) => setHostPanelPlacement(current, id, placement, viewportRef.current)),
    setSizes: (sizes) => commitLayout((current) => setHostSizes(current, sizes)),
    moveFloat: (id, rect) =>
      commitLayout((current) => moveHostFloat(current, id, rect, viewportRef.current)),
    resizeFloat: (id, size) =>
      commitLayout((current) => moveHostFloat(current, id, size, viewportRef.current)),
    moveFloatSnapped: (id, rect) =>
      commitLayout((current) => moveHostFloatSnapped(current, id, rect, viewportRef.current)),
    resizeFloatSnapped: (id, size) =>
      commitLayout((current) => resizeHostFloatSnapped(current, id, size, viewportRef.current)),
    focusFloat: (id) => commitLayout((current) => focusHostFloat(current, id)),
    enterCanvas: () => commitLayout((current) => enterHostCanvasMode(current, viewportRef.current)),
    exitCanvas: () => commitLayout((current) => exitHostCanvasMode(current)),
    autoTile: () => commitLayout((current) => autoTileHostFloats(current, viewportRef.current)),
    minimizeFloat: (id) => commitLayout((current) => minimizeHostFloat(current, id)),
    restoreFloat: (id) =>
      commitLayout((current) => restoreHostFloat(focusHostFloat(current, id), id)),
    toggleFloatMaximized: (id) =>
      commitLayout((current) => toggleHostFloatMaximized(current, id)),
    toggleFloatLocked: (id) => commitLayout((current) => toggleHostFloatLocked(current, id)),
    placeFloatSlot: (id, slot) =>
      commitLayout((current) => placeHostFloatInSlot(current, id, slot, viewportRef.current)),
    sendFloatToBack: (id) => commitLayout((current) => sendHostFloatToBack(current, id)),
    setSnap: (gridSize, snapEdges) =>
      commitLayout((current) => setHostSnapSettings(current, { gridSize, snapEdges })),
    saveLayout: (name) => {
      const trimmed = name.trim().slice(0, 80);
      if (trimmed === '') return '';
      commitLayout((current) => saveHostSavedLayout(current, name));
      return layoutRef.current.savedLayouts.find((layoutItem) => layoutItem.name === trimmed)?.id ?? '';
    },
    applySavedLayout: (id) => {
      const current = layoutRef.current;
      const next = applyHostSavedLayout(current, id);
      if (next === current) return false;
      commitLayout(() => next);
      return true;
    },
    renameSavedLayout: (id, name) => {
      const current = layoutRef.current;
      const next = renameHostSavedLayout(current, id, name);
      if (next === current) return false;
      commitLayout(() => next);
      return true;
    },
    deleteSavedLayout: (id) => {
      const current = layoutRef.current;
      const next = deleteHostSavedLayout(current, id);
      if (next === current) return false;
      commitLayout(() => next);
      return true;
    },
    exportLayout: () => exportHostLayout(layoutRef.current),
    importLayout: (raw) => {
      const current = layoutRef.current;
      const next = importHostLayout(current, raw);
      if (next === null) return false;
      commitLayout(() => next);
      return true;
    },
    reset: () => commitLayout((current) => ({
      ...defaultHostLayout(),
      sizes: current.sizes,
      savedLayouts: current.savedLayouts,
    })),
  }), [commitLayout, compact]);

  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const target = window as Window & { workspaceHost?: WorkspaceHostApi };
    target.workspaceHost = hostApi;
    return () => {
      if (target.workspaceHost === hostApi) delete target.workspaceHost;
    };
  }, [hostApi]);

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return undefined;
    const media = window.matchMedia(MOBILE_QUERY);
    const onChange = (): void => setCompact(media.matches);
    media.addEventListener('change', onChange);
    return () => media.removeEventListener('change', onChange);
  }, []);

  useEffect(() => {
    if (!compact) setMobilePanel(null);
    if (!compact) setSidebarOpen(false);
  }, [compact]);

  useEffect(() => {
    if (layout.activeRight !== null) {
      setVisited((previous) => {
        if (previous.has(layout.activeRight as HostPanelId)) return previous;
        const next = new Set(previous);
        next.add(layout.activeRight as HostPanelId);
        return next;
      });
    }
    if (layout.activeBottom !== null) {
      setVisited((previous) => {
        if (previous.has(layout.activeBottom as HostPanelId)) return previous;
        const next = new Set(previous);
        next.add(layout.activeBottom as HostPanelId);
        return next;
      });
    }
  }, [layout.activeRight, layout.activeBottom]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
      if (event.key.toLowerCase() !== 'k') return;
      event.preventDefault();
      setPaletteOpen((openNow) => !openNow);
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, []);

  useEffect(() => {
    if (!menuOpen) return undefined;
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') setMenuOpen(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [menuOpen]);

  // A mobile panel is a modal sheet: focus enters it, Tab stays inside, Escape
  // closes it, and closing returns to the control that opened it. Without this
  // the dialog role was only a label; keyboard and screen-reader users could
  // tab into the page behind the scrim.
  useEffect(() => {
    if (!compact || mobilePanel === null) return undefined;
    const sheet = sheetRef.current;
    if (sheet === null) return undefined;
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const focusable = (): HTMLElement[] =>
      Array.from(
        sheet.querySelectorAll<HTMLElement>(
          'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
        ),
      ).filter((node) => !node.hasAttribute('hidden'));
    const first = focusable()[0];
    (first ?? sheet).focus();
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') {
        event.preventDefault();
        setMobilePanel(null);
        return;
      }
      if (event.key !== 'Tab') return;
      const nodes = focusable();
      if (nodes.length === 0) {
        event.preventDefault();
        sheet.focus();
        return;
      }
      const firstNode = nodes[0];
      const lastNode = nodes[nodes.length - 1];
      if (firstNode === undefined || lastNode === undefined) {
        event.preventDefault();
        sheet.focus();
        return;
      }
      const active = document.activeElement;
      if (event.shiftKey && (active === firstNode || !sheet.contains(active))) {
        event.preventDefault();
        lastNode.focus();
      } else if (!event.shiftKey && active === lastNode) {
        event.preventDefault();
        firstNode.focus();
      }
    };
    document.addEventListener('keydown', onKey, true);
    return () => {
      document.removeEventListener('keydown', onKey, true);
      if (opener !== null && document.contains(opener)) opener.focus();
    };
  }, [compact, mobilePanel]);

  const close = useCallback((id: HostPanelId) => {
    commitLayout((current) => closeHostPanel(current, id));
    setMobilePanel((current) => (current === id ? null : current));
    setBoardPanel((current) => (current === id ? null : current));
  }, []);

  const activate = useCallback((dock: HostDock, id: HostPanelId) => {
    commitLayout((current) => setHostActive(current, dock, id));
  }, []);

  const open = useCallback(
    (id: HostPanelId) => {
      commitLayout((current) => openHostPanel(current, id));
      setMenuOpen(false);
      setMenuQuery('');
      if (useBoard) setBoardPanel(id);
      if (compact) setMobilePanel(id);
    },
    [compact, useBoard],
  );

  const openBoardSubagent = useCallback((row: SubagentRow): void => {
    setBoardSubagent(row);
    setBoardPanel(null);
    setMenuOpen(false);
  }, []);

  /**
   * 聊天里的文件引用先落到宿主的请求上，再打开文件面板。请求是 state，不是
   * 一次性事件：Workbench 是懒加载的，点击时它可能还没挂载。
   */
  const openFile = useCallback((path: string, line?: number): void => {
    fileRequestSeq.current += 1;
    setFileRequest({
      seq: fileRequestSeq.current,
      path,
      ...(line === undefined ? {} : { line }),
    });
    open('files');
  }, [open]);

  /** 轮次 +/− 统计：打开文件工作台的「本轮改动」，而不是 git 工作树。 */
  const openChanges = useCallback((turn: number): void => {
    setChangesTurn(turn);
    setChangesRequest((request) => request + 1);
    open('files');
  }, [open]);

  const dragStart = useCallback((event: ReactDragEvent<HTMLElement>, id: HostPanelId) => {
    event.dataTransfer.effectAllowed = 'move';
    event.dataTransfer.setData(DRAG_MIME, id);
    event.dataTransfer.setData('text/plain', id);
    setDragging(id);
  }, []);

  const dragOver = useCallback((event: ReactDragEvent<HTMLElement>) => {
    event.preventDefault();
    event.dataTransfer.dropEffect = 'move';
  }, []);

  const drop = useCallback(
    (event: ReactDragEvent<HTMLElement>, dock: HostDock, before: HostPanelId | null) => {
      event.preventDefault();
      const raw = event.dataTransfer.getData(DRAG_MIME) || event.dataTransfer.getData('text/plain');
      if (!(HOST_PANEL_IDS as readonly string[]).includes(raw)) {
        setDragging(null);
        return;
      }
      const id = raw as HostPanelId;
      if (id === before) {
        setDragging(null);
        return;
      }
      commitLayout((current) => moveHostPanel(current, id, dock, before));
      setDragging(null);
    },
    [],
  );

  const applyPreset = useCallback((preset: HostPreset) => {
    commitLayout((current) => applyHostPreset(current, preset));
    setMenuOpen(false);
    setMobilePanel(null);
  }, []);

  const reset = useCallback(() => {
    commitLayout((current) => ({
      ...defaultHostLayout(),
      sizes: current.sizes,
      savedLayouts: current.savedLayouts,
    }));
    setMenuOpen(false);
    setMobilePanel(null);
  }, [commitLayout]);

  const copyText = useCallback(async (raw: string): Promise<boolean> => {
    try {
      await navigator.clipboard.writeText(raw);
      return true;
    } catch {
      // 剪贴板权限被拒绝时不要假装成功；状态保持原样，用户仍可手动复制。
      return false;
    }
  }, []);

  const copyLayout = useCallback(async () => {
    const ok = await copyText(exportHostLayout(layoutRef.current));
    setLayoutCopied(ok);
    if (ok) window.setTimeout(() => setLayoutCopied(false), 1600);
  }, [copyText]);

  const toggleRight = useCallback(() => {
    if (compact) {
      setMobilePanel((current) => current ?? layout.right[0] ?? 'files');
      return;
    }
    setRightFullscreen(false);
    commitLayout((current) => {
      if (current.mode === 'canvas') return exitHostCanvasMode(current);
      if (current.right.length === 0) return openHostPanel(current, 'files', viewportRef.current);
      return setHostDockOpen(current, 'right', !current.rightOpen);
    });
  }, [compact, layout.right]);

  const toggleCanvas = useCallback(() => {
    if (compact) {
      setMobilePanel((current) => current ?? 'run');
      return;
    }
    setRightFullscreen(false);
    commitLayout((current) =>
      switchHostLayoutMode(
        current,
        current.mode === 'canvas' ? 'dock' : 'canvas',
        viewportRef.current,
      ),
    );
  }, [compact, commitLayout]);

  useEffect(() => {
    if (!rightFullscreen) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') setRightFullscreen(false);
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [rightFullscreen]);

  const beginResize = useCallback(
    (dock: HostDock | 'left', event: ReactPointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) return;
      event.preventDefault();
      const body = bodyRef.current;
      if (body === null) return;
      const rect = body.getBoundingClientRect();
      const startX = event.clientX;
      const startY = event.clientY;
      const base = layout.sizes;
      const note = (size: number, move: PointerEvent): void => {
        setResizeHint({ dock, size, x: move.clientX, y: move.clientY });
      };
      const onMove = (move: PointerEvent): void => {
        if (dock === 'left') {
          const next = clampHostSize(
            base.left + (move.clientX - startX),
            HOST_SIZE_LIMITS.left.min,
            HOST_SIZE_LIMITS.left.max,
          );
          if (next > window.innerWidth - 320) return;
          commitLayout((current) => setHostSizes(current, { left: next }));
          note(next, move);
        } else if (dock === 'right') {
          const next = clampHostSize(
            base.right - (move.clientX - startX),
            HOST_SIZE_LIMITS.right.min,
            Math.min(HOST_SIZE_LIMITS.right.max, Math.max(HOST_SIZE_LIMITS.right.min, rect.width - 360)),
          );
          commitLayout((current) => setHostSizes(current, { right: next }));
          note(next, move);
        } else {
          const next = clampHostSize(
            base.bottom - (move.clientY - startY),
            HOST_SIZE_LIMITS.bottom.min,
            HOST_SIZE_LIMITS.bottom.max,
          );
          commitLayout((current) => setHostSizes(current, { bottom: next }));
          note(next, move);
        }
      };
      const finish = (): void => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', finish);
        window.removeEventListener('pointercancel', finish);
        document.body.classList.remove('mo-host-resizing', 'mo-host-resizing-col', 'mo-host-resizing-row');
        setResizeHint(null);
      };
      const resizingClass = dock === 'bottom' ? 'mo-host-resizing-row' : 'mo-host-resizing-col';
      document.body.classList.add('mo-host-resizing', resizingClass);
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', finish);
      window.addEventListener('pointercancel', finish);
    },
    [layout.sizes],
  );

  const sizeLimitFor = useCallback((dock: HostDock | 'left'): { min: number; max: number } => {
    if (dock === 'right') {
      const measured = bodyRef.current?.getBoundingClientRect().width ?? 0;
      const bodyWidth = measured > 0 ? measured : window.innerWidth;
      return {
        min: HOST_SIZE_LIMITS.right.min,
        max: Math.min(
          HOST_SIZE_LIMITS.right.max,
          Math.max(HOST_SIZE_LIMITS.right.min, bodyWidth - 360),
        ),
      };
    }
    return HOST_SIZE_LIMITS[dock];
  }, []);

  const resizeBy = useCallback(
    (dock: HostDock | 'left', delta: number): void => {
      const limit = sizeLimitFor(dock);
      commitLayout((current) =>
        setHostSizes(current, {
          [dock]: clampHostSize(current.sizes[dock] + delta, limit.min, limit.max),
        }),
      );
    },
    [commitLayout, sizeLimitFor],
  );

  const resetSize = useCallback(
    (dock: HostDock | 'left'): void => {
      const limit = sizeLimitFor(dock);
      commitLayout((current) =>
        setHostSizes(current, {
          [dock]: clampHostSize(HOST_DEFAULT_SIZES[dock], limit.min, limit.max),
        }),
      );
    },
    [commitLayout, sizeLimitFor],
  );

  const resizeKey = useCallback(
    (dock: HostDock | 'left', event: ReactKeyboardEvent<HTMLDivElement>): void => {
      const step = event.shiftKey ? 64 : 16;
      let delta = 0;
      if (dock === 'bottom') {
        if (event.key === 'ArrowUp') delta = step;
        else if (event.key === 'ArrowDown') delta = -step;
      } else if (dock === 'right') {
        if (event.key === 'ArrowLeft') delta = step;
        else if (event.key === 'ArrowRight') delta = -step;
      } else {
        if (event.key === 'ArrowRight') delta = step;
        else if (event.key === 'ArrowLeft') delta = -step;
      }
      if (delta === 0) return;
      event.preventDefault();
      resizeBy(dock, delta);
    },
    [resizeBy],
  );

  const beginFloatDrag = useCallback(
    (event: ReactPointerEvent<HTMLElement>, id: HostPanelId): void => {
      if (event.button !== 0) return;
      const target = event.target as HTMLElement | null;
      if (target !== null && target.closest('button, input, textarea, select, a') !== null) return;
      const windowState = floatWindowOf(layoutRef.current, id);
      if (windowState === null || windowState.locked === true || windowState.maximized === true) return;
      event.preventDefault();
      commitLayout((current) => focusHostFloat(current, id));
      const startX = event.clientX;
      const startY = event.clientY;
      const base = {
        x: windowState.x,
        y: windowState.y,
        width: windowState.width,
        height: windowState.height,
      };
      const viewportSize = readViewport();
      document.body.classList.add('mo-host-dragging-float');
      const onMove = (move: PointerEvent): void => {
        commitLayout((current) =>
          moveHostFloatSnapped(
            current,
            id,
            {
              x: base.x + (move.clientX - startX),
              y: base.y + (move.clientY - startY),
            },
            viewportSize,
          ),
        );
      };
      const finish = (): void => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', finish);
        window.removeEventListener('pointercancel', finish);
        document.body.classList.remove('mo-host-dragging-float');
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', finish);
      window.addEventListener('pointercancel', finish);
    },
    [commitLayout],
  );

  const beginFloatResize = useCallback(
    (
      event: ReactPointerEvent<HTMLElement>,
      id: HostPanelId,
      direction: 'n' | 's' | 'e' | 'w' | 'ne' | 'nw' | 'se' | 'sw',
    ): void => {
      if (event.button !== 0) return;
      event.preventDefault();
      event.stopPropagation();
      const windowState = floatWindowOf(layoutRef.current, id);
      if (windowState === null || windowState.locked === true || windowState.maximized === true) return;
      commitLayout((current) => focusHostFloat(current, id));
      const startX = event.clientX;
      const startY = event.clientY;
      const base = { ...windowState };
      const viewportSize = readViewport();
      const minWidth = Math.min(
        HOST_FLOAT_LIMITS.minWidth,
        Math.max(220, viewportSize.width - 16),
      );
      const minHeight = Math.min(
        HOST_FLOAT_LIMITS.minHeight,
        Math.max(160, viewportSize.height - 16),
      );
      document.body.classList.add('mo-host-resizing-float');
      const onMove = (move: PointerEvent): void => {
        const dx = move.clientX - startX;
        const dy = move.clientY - startY;
        let { x, y, width, height } = base;
        if (direction.includes('e')) width = Math.max(minWidth, base.width + dx);
        if (direction.includes('w')) {
          width = Math.max(minWidth, base.width - dx);
          x = base.x + base.width - width;
        }
        if (direction.includes('s')) height = Math.max(minHeight, base.height + dy);
        if (direction.includes('n')) {
          height = Math.max(minHeight, base.height - dy);
          y = base.y + base.height - height;
        }
        commitLayout((current) =>
          resizeHostFloatSnapped(current, id, { x, y, width, height }, viewportSize),
        );
      };
      const finish = (): void => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', finish);
        window.removeEventListener('pointercancel', finish);
        document.body.classList.remove('mo-host-resizing-float');
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', finish);
      window.addEventListener('pointercancel', finish);
    },
    [commitLayout],
  );

  const rightActive =
    layout.activeRight !== null && layout.right.includes(layout.activeRight)
      ? layout.activeRight
      : (layout.right[0] ?? null);
  const bottomActive =
    layout.activeBottom !== null && layout.bottom.includes(layout.activeBottom)
      ? layout.activeBottom
      : (layout.bottom[0] ?? null);
  const filteredPanels = useMemo(() => {
    const needle = menuQuery.trim().toLowerCase();
    if (needle === '') return HOST_PANELS;
    return HOST_PANELS.filter((panel) => {
      const label = ui(panel.labelKey).toLowerCase();
      return label.includes(needle) || panel.id.includes(needle);
    });
  }, [menuQuery]);
  const positionPanel =
    positionTarget === null
      ? null
      : (HOST_PANELS.find((panel) => panel.id === positionTarget) ?? null);
  const leaveBoardForLayout = useCallback((): void => {
    if (!useBoard) return;
    setBoardPanel(null);
    setMenuOpen(false);
    setPositionTarget(null);
    setBoardMode(false);
  }, [useBoard]);
  const studioPlace = useCallback((id: HostPanelId, placement: HostPlacement): void => {
    commitLayout((current) => setHostPanelPlacement(current, id, placement, viewportRef.current));
    if (placement === 'closed') {
      setMobilePanel((current) => (current === id ? null : current));
      setBoardPanel((current) => (current === id ? null : current));
    } else {
      leaveBoardForLayout();
    }
  }, [commitLayout, leaveBoardForLayout]);
  const studioMovePanel = useCallback((id: HostPanelId, dock: HostDock, before?: HostPanelId | null): void => {
    commitLayout((current) => moveHostPanel(current, id, dock, before));
    leaveBoardForLayout();
  }, [commitLayout, leaveBoardForLayout]);
  const studioFloatRect = useCallback((id: HostPanelId, rect: Partial<HostFloatRect>): void => {
    commitLayout((current) => moveHostFloat(current, id, rect, viewportRef.current));
  }, [commitLayout]);
  const studioFloatRectSnapped = useCallback((id: HostPanelId, rect: Partial<HostFloatRect>): void => {
    commitLayout((current) => moveHostFloatSnapped(current, id, rect, viewportRef.current));
  }, [commitLayout]);
  const studioPlaceSlot = useCallback((id: HostPanelId, slot: HostFloatSlot): void => {
    commitLayout((current) => placeHostFloatInSlot(current, id, slot, viewportRef.current));
    leaveBoardForLayout();
  }, [commitLayout, leaveBoardForLayout]);
  const studioEnterCanvas = useCallback((): void => {
    commitLayout((current) => enterHostCanvasMode(current, viewportRef.current));
    leaveBoardForLayout();
  }, [commitLayout, leaveBoardForLayout]);
  const studioExitCanvas = useCallback((): void => {
    commitLayout((current) => exitHostCanvasMode(current));
  }, [commitLayout]);
  const studioAutoTile = useCallback((): void => {
    commitLayout((current) => autoTileHostFloats(current, viewportRef.current));
  }, [commitLayout]);
  const studioMinimizeFloat = useCallback((id: HostPanelId): void => {
    commitLayout((current) => minimizeHostFloat(current, id));
  }, [commitLayout]);
  const studioRestoreFloat = useCallback((id: HostPanelId): void => {
    commitLayout((current) => restoreHostFloat(focusHostFloat(current, id), id));
  }, [commitLayout]);
  const studioMaximizeFloat = useCallback((id: HostPanelId): void => {
    commitLayout((current) => toggleHostFloatMaximized(current, id));
  }, [commitLayout]);
  const studioLockFloat = useCallback((id: HostPanelId): void => {
    commitLayout((current) => toggleHostFloatLocked(current, id));
  }, [commitLayout]);
  const studioFloatToFront = useCallback((id: HostPanelId): void => {
    commitLayout((current) => focusHostFloat(current, id));
  }, [commitLayout]);
  const studioFloatToBack = useCallback((id: HostPanelId): void => {
    commitLayout((current) => sendHostFloatToBack(current, id));
  }, [commitLayout]);
  const studioSetSnap = useCallback((gridSize: number, snapEdges: boolean): void => {
    commitLayout((current) => setHostSnapSettings(current, { gridSize, snapEdges }));
  }, [commitLayout]);
  const studioSizes = useCallback((sizes: Partial<{ left: number; right: number; bottom: number }>): void => {
    commitLayout((current) => setHostSizes(current, sizes));
  }, [commitLayout]);
  const studioApplyPreset = useCallback((preset: HostPreset): void => {
    commitLayout((current) => applyHostPreset(current, preset));
    setMenuOpen(false);
    setPositionTarget(null);
    setMobilePanel(null);
    if (useBoard) {
      setBoardPanel(null);
      setBoardMode(false);
    }
  }, [commitLayout, useBoard]);
  const studioSaveLayout = useCallback((name: string): void => {
    commitLayout((current) => saveHostSavedLayout(current, name));
  }, [commitLayout]);
  const studioApplySavedLayout = useCallback((id: string): boolean => {
    const current = layoutRef.current;
    const next = applyHostSavedLayout(current, id);
    if (next === current) return false;
    commitLayout(() => next);
    leaveBoardForLayout();
    return true;
  }, [commitLayout, leaveBoardForLayout]);
  const studioRenameSavedLayout = useCallback((id: string, name: string): boolean => {
    const current = layoutRef.current;
    const next = renameHostSavedLayout(current, id, name);
    if (next === current) return false;
    commitLayout(() => next);
    return true;
  }, [commitLayout]);
  const studioDeleteSavedLayout = useCallback((id: string): void => {
    const current = layoutRef.current;
    const next = deleteHostSavedLayout(current, id);
    if (next !== current) commitLayout(() => next);
  }, [commitLayout]);
  const studioImportLayout = useCallback((raw: string): boolean => {
    const current = layoutRef.current;
    const next = importHostLayout(current, raw);
    if (next === null) return false;
    commitLayout(() => next);
    leaveBoardForLayout();
    return true;
  }, [commitLayout, leaveBoardForLayout]);
  const studioExportLayout = useCallback((): string => exportHostLayout(layoutRef.current), []);
  const layoutStudio = positionTarget !== null && positionPanel !== null ? (
    <LayoutStudio
      panelId={positionTarget}
      layout={layout}
      viewport={viewport}
      onPlace={studioPlace}
      onMovePanel={studioMovePanel}
      onFloatRect={studioFloatRect}
      onFloatRectSnapped={studioFloatRectSnapped}
      onPlaceSlot={studioPlaceSlot}
      onEnterCanvas={studioEnterCanvas}
      onExitCanvas={studioExitCanvas}
      onAutoTile={studioAutoTile}
      onMinimizeFloat={studioMinimizeFloat}
      onRestoreFloat={studioRestoreFloat}
      onMaximizeFloat={studioMaximizeFloat}
      onLockFloat={studioLockFloat}
      onFloatToFront={studioFloatToFront}
      onFloatToBack={studioFloatToBack}
      onSetSnap={studioSetSnap}
      onSizes={studioSizes}
      onApplyPreset={studioApplyPreset}
      onSaveLayout={studioSaveLayout}
      onApplySavedLayout={studioApplySavedLayout}
      onRenameSavedLayout={studioRenameSavedLayout}
      onDeleteSavedLayout={studioDeleteSavedLayout}
      onImportLayout={studioImportLayout}
      exportLayoutJson={studioExportLayout}
      onCopyText={copyText}
      onBack={() => setPositionTarget(null)}
    />
  ) : null;
  const openLayoutStudio = useCallback((): void => {
    const topFloat = [...layout.floats].reverse().find((window) => window.minimized !== true) ?? layout.floats.at(-1);
    const target = layout.activeRight ?? layout.right[0] ?? layout.activeBottom ?? layout.bottom[0] ?? topFloat?.id ?? 'run';
    // 布局工作台编辑的是可停靠工作台；从总览板打开时直接切到工作台并保持菜单打开，
    // 这样用户不用先点一次“进入工作台”才能连续摆放多个面板。
    if (boardMode) {
      setBoardMode(false);
      setBoardPanel(null);
    }
    setPositionTarget(target);
    setMenuQuery('');
    setMenuOpen(true);
  }, [layout, boardMode]);

  const desktopApi = useMemo<DesktopPanelApi>(() => {
    const client = new AgentClient({ token: captureToken() });
    return {
      desktopState: () => client.desktopState(),
      desktopFrame: () => client.desktopFrame(),
    };
  }, []);

  const renderPanel = useCallback(
    (id: HostPanelId, guardDemo = false, board = false): JSX.Element => panelContent(id, model, close, {
      fileRequest,
      changesRequest,
      changesTurn,
      onOpenFile: openFile,
      ...(board ? { onOpenSubagent: openBoardSubagent } : {}),
      desktopApi,
    }, guardDemo),
    [model, close, fileRequest, changesRequest, changesTurn, openFile, openBoardSubagent, desktopApi],
  );

  const renderDockBody = (dock: HostDock, ids: readonly HostPanelId[], active: HostPanelId | null): JSX.Element => (
    <div className={'mo-host-panelstage mo-host-panelstage-' + dock} onDragOver={dragOver} onDrop={(event) => drop(event, dock, null)}>
      {ids.map((id) => {
        if (id !== active && !visited.has(id)) return null;
        return (
          <div
            key={id}
            className="mo-host-panel"
            id={hostPanelDomId(dock, id)}
            role="tabpanel"
            aria-labelledby={hostTabId(dock, id)}
            hidden={id !== active}
            data-panel={id}
          >
            <PanelBoundary label={panelLabel(id)}>{renderPanel(id)}</PanelBoundary>
          </div>
        );
      })}
      {ids.length === 0 ? <p className="mo-host-empty">{ui('morrow.host.empty')}</p> : null}
    </div>
  );

  const tabBadges = useMemo<Partial<Record<HostPanelId, string>>>(() => {
    const badges: Partial<Record<HostPanelId, string>> = {};
    const latestChanges = model.turnChanges !== undefined && model.turnChanges.length > 0
      ? model.turnChanges[model.turnChanges.length - 1]
      : undefined;
    if (latestChanges !== undefined && latestChanges.files.length > 0) {
      badges.files = String(latestChanges.files.length);
    }
    const plan = model.plan ?? (model.planDetail == null
      ? null
      : {
          done: model.planDetail.items.filter((item) => item.status === 'completed').length,
          total: model.planDetail.items.length,
        });
    if (plan !== null && plan.total > 0) badges.plan = `${String(plan.done)}/${String(plan.total)}`;
    if ((model.presents ?? []).length > 0) badges.run = String((model.presents ?? []).length);
    return badges;
  }, [model.turnChanges, model.plan, model.planDetail, model.presents]);

  const canvasMode = layout.mode === 'canvas';
  const gridStyle = {
    '--mo-host-left': compact || sidebarCollapsed ? '0px' : `${layout.sizes.left}px`,
    '--mo-host-right': compact || canvasMode || !layout.rightOpen || layout.right.length === 0 ? '0px' : `${layout.sizes.right}px`,
    '--mo-host-bottom': compact || canvasMode || !layout.bottomOpen || layout.bottom.length === 0 ? '0px' : `${layout.sizes.bottom}px`,
  } as CSSProperties;

  const rootClass = ['morrow-root', 'mo-host-root', sidebarOpen ? 'has-drawer' : '', compact ? 'is-compact' : '', canvasMode ? 'is-canvas' : '', sidebarCollapsed ? 'is-left-collapsed' : '', rightFullscreen && !compact && layout.rightOpen && layout.right.length > 0 ? 'is-right-fullscreen' : ''].filter(Boolean).join(' ');
  const workspaceSource = model.workspace || workspace || workspaces?.[0] || '';
  const workspaceLabel = workspaceSource.split(/[\\/]/).filter(Boolean).pop() ?? workspaceSource;
  const titlebarModel = workspaceLabel === '' || model.workspace === workspaceLabel
    ? model
    : { ...model, workspace: workspaceLabel };

  if (useBoard) {
    const latestTurn = [...model.messages].reverse().find((message) => message.kind === 'turn');
    const turnNumber = latestTurn !== undefined && latestTurn.kind === 'turn' ? latestTurn.turn : 1;
    const streaming = model.messages.some((message) => message.kind === 'assistant' && message.streaming === true);
    const statusLabel = ui(`morrow.status.${model.status}`);
    const modeLabel = model.workbench === 'coding'
      ? ui('morrow.board.shell.mode.coding')
      : model.workbench === 'creator'
        ? ui('workbench.creator.name')
        : ui('morrow.board.shell.mode.general');
    const presents = model.presents ?? [];

    return (
      <div className={`${rootClass} mo-board-root`} data-testid="host-shell" data-variant="board">
        <div className="mo-board">
          <header className="bd-topbar">
            <button type="button" className="bd-brand" onClick={onLeave} title={ui('morrow.board.shell.back')}>
              <span className="bd-brand-mark" aria-hidden="true">H</span>
              <span className="bd-brand-name">
                <small>{ui('morrow.board.shell.workspace')}</small>
                <strong>{workspaceLabel || ui('morrow.board.shell.noWorkspace')}</strong>
              </span>
            </button>
            <button
              type="button"
              className="bd-command"
              onClick={() => setPaletteOpen(true)}
              aria-label={ui('morrow.sidebar.palette')}
            >
              <span className="bd-command-label"><span aria-hidden="true">⌕</span>{ui('morrow.sidebar.palette')}</span>
              <kbd>Ctrl K</kbd>
            </button>
            <div className="bd-top-cells">
              <span className={`bd-cell is-${model.status}`} role="status" aria-label={ui('morrow.board.shell.statusAria', { v1: statusLabel })}>
                <i className="bd-cell-dot" aria-hidden="true" />
                {statusLabel}
              </span>
              <span className="bd-cell" title={ui('morrow.board.shell.modeTitle')}>{modeLabel}</span>
              <span className="bd-cell" title={model.composer.model || ui('morrow.board.shell.modelTitle')}>
                {model.composer.model || ui('morrow.board.shell.noModel')}
              </span>
              <button
                type="button"
                className={'bd-cell' + (boardRightOpen ? ' is-on' : '')}
                aria-pressed={boardRightOpen}
                title={ui('morrow.host.right')}
                onClick={() => setBoardRightOpen((value) => !value)}
              >
                {ui('morrow.host.right')}
              </button>
              <button type="button" className="bd-cell bd-avatar" onClick={onOpenSettings} title={ui('morrow.board.shell.settings')}>
                {ui('morrow.board.shell.me')}
              </button>
            </div>
          </header>

          <main className={'bd-grid' + (boardRightOpen ? '' : ' is-right-closed')}>
            <section className="bd-panel bd-history" aria-label={ui('morrow.board.shell.history')}>
              <header className="bd-history-head">
                <span>
                  <b>{ui('morrow.board.shell.history')}</b>
                  <em>{String(model.sessions.length).padStart(2, '0')}</em>
                </span>
                <button type="button" className="bd-btn" onClick={onNewSession}>{ui('morrow.board.shell.newChat')}</button>
              </header>
              <div className="bd-history-body">
                <MorrowSidebar
                  model={model}
                  open={false}
                  onClose={() => undefined}
                  onNewSession={onNewSession}
                  {...(onNewSessionIn === undefined ? {} : { onNewSessionIn })}
                  workspaces={workspaces}
                  {...(workspaceTitles === undefined ? {} : { workspaceTitles })}
                  {...(removedWorkspaces === undefined ? {} : { removedWorkspaces })}
                  workspace={workspace}
                  {...(onPickWorkspace === undefined ? {} : { onPickWorkspace })}
                  {...(onRemoveWorkspace === undefined ? {} : { onRemoveWorkspace })}
                  {...(onRenameWorkspace === undefined ? {} : { onRenameWorkspace })}
                  {...(sidebarGroupBy === undefined ? {} : { sidebarGroupBy })}
                  {...(onSidebarGroupBy === undefined ? {} : { onSidebarGroupBy })}
                  {...(sidebarArchived === undefined ? {} : { sidebarArchived })}
                  {...(onSidebarArchived === undefined ? {} : { onSidebarArchived })}
                  {...(pins === undefined ? {} : { pins })}
                  {...(onTogglePin === undefined ? {} : { onTogglePin })}
                  workspacePicking={workspacePicking}
                  workspaceError={workspaceError}
                  onOpenSession={onOpenSession}
                  onOpenSettings={onOpenSettings}
                  query={query}
                  onQueryChange={setQuery}
                  searchRef={searchRef}
                  onOpenPalette={() => setPaletteOpen(true)}
                  onRename={onRenameSession}
                  onArchive={onArchiveSession}
                  onDelete={onDeleteSession}
                />
              </div>
              <footer className="bd-history-foot">
                <span><i aria-hidden="true" />{ui('morrow.board.shell.workspaceStatus', { v1: statusLabel })}</span>
                <span>v{model.version || '—'}</span>
              </footer>
            </section>

            <BoardActivity
              model={model}
              pendingApproval={pendingApproval}
              {...(model.source === 'h' && activeSessionId !== null ? { onDownloadLog: downloadSessionLogFile } : {})}
            />

            <section className="bd-panel bd-chat" aria-label={model.title || ui('morrow.board.shell.chat')}>
              <header className="bd-chat-head">
                {boardSubagent === null ? (
                  <>
                    <div className="bd-chat-title">
                      <strong>{model.title || ui('morrow.board.shell.untitled')}</strong>
                      <span className="bd-round">
                        {ui('morrow.board.context.turn', { v1: String(Math.max(1, turnNumber)) })}
                        {streaming ? ui('morrow.board.shell.streaming') : ''}
                      </span>
                    </div>
                    <span className="bd-spacer" />
                    <button
                      type="button"
                      className="bd-btn"
                      aria-expanded={menuOpen}
                      onClick={() => setMenuOpen((value) => !value)}
                    >
                      {ui('morrow.host.panel')}
                    </button>
                    <button
                      type="button"
                      className="bd-btn"
                      onClick={() => {
                        reset();
                        setBoardPanel(null);
                        setBoardRightOpen(true);
                      }}
                    >
                      {ui('morrow.host.reset')}
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      className="bd-btn bd-subagent-back"
                      onClick={() => setBoardSubagent(null)}
                    >
                      ← {ui('返回父代理')}
                    </button>
                    <div className="bd-chat-title">
                      <strong>{boardSubagent.label ?? boardSubagent.name ?? boardSubagent.path}</strong>
                      <span className="bd-round">
                        {boardSubagent.mode === 'continuable' ? ui('可持续对话') : ui('一次性')}
                      </span>
                    </div>
                    <span className="bd-spacer" />
                    <span className="bd-mini-label">{ui('子代理对话')}</span>
                  </>
                )}
              </header>

              <div className="bd-chat-scroll">
                {boardSubagent !== null ? (
                  <MorrowSubagentChat
                    parentSessionId={activeSessionId ?? ''}
                    child={boardSubagent}
                    onBack={() => setBoardSubagent(null)}
                  />
                ) : (
                <div className="mo-host-conversation">
                  <MorrowConversation
                    model={model}
                    onOpenFile={(target) => openFile(target.path, target.line)}
                    onOpenChanges={openChanges}
                    turnChanges={model.turnChanges ?? []}
                    {...(onFeedback === undefined ? {} : { onFeedback })}
                    {...(onFork === undefined ? {} : {
                      onBranch: (atSeq: number) => onFork(atSeq).then(() => true, () => false),
                    })}
                  />
                  {actionError !== null ? (
                    <div className="mo-host-action-error" data-testid="host-action-error">
                      <ErrorBanner
                        detail={actionError}
                        action={
                          onDismissActionError === undefined
                            ? undefined
                            : { label: ui('close'), onClick: onDismissActionError }
                        }
                      />
                    </div>
                  ) : null}
                  {commandNotice === '' ? null : (
                    <div className="mo-host-command-notice" role="status">
                      <span>{commandNotice}</span>
                      <button
                        type="button"
                        className="mo-host-command-notice-close"
                        aria-label={ui('close')}
                        onClick={() => { setCommandNotice(''); }}
                      >×</button>
                    </div>
                  )}
                  {retryPrompt !== null ? (
                    <div className="mo-host-retry" data-testid="host-retry-turn">
                      <RetryTurnBanner
                        target={retryPrompt.target}
                        busy={retryPrompt.busy}
                        onContinue={retryPrompt.onContinue}
                        onRetry={retryPrompt.onRetry}
                        onAbandon={retryPrompt.onAbandon}
                      />
                    </div>
                  ) : null}
                  {presents.length === 0 ? null : (
                    <div className="bd-deliveries" aria-label={ui('morrow.board.shell.deliveries')}>
                      <span className="bd-mini-label">{ui('morrow.board.shell.deliveries')}</span>
                      {presents.slice(-2).map((present) => (
                        <button
                          key={`${String(present.ts)}-${present.path}`}
                          type="button"
                          className="bd-delivery"
                          title={present.path}
                          onClick={() => {
                            if (present.remote === undefined) openFile(present.path);
                            else onOpenSettings();
                          }}
                        >
                          <b>{shortPresentName(present.path)}</b>
                          <span>{(present.size / 1024).toFixed(1)} KB</span>
                          <small>{present.description}</small>
                        </button>
                      ))}
                    </div>
                  )}
                  <div className="bd-composer">
                    <div className="app-dock">
                      <MorrowComposer
                        value={draft}
                        onChange={setDraft}
                        onSend={onSend}
                        onSendRich={onSendRich}
                        onQueueMessage={onQueueMessage}
                        inboxApi={inboxApi}
                        inboxSessionId={inboxSessionId}
                        inboxSeq={inboxSeq}
                        onSteer={onSteer}
                        onLoadModels={modelOptions}
                        onSelectModel={onSelectModel}
                        effort={effort}
                        effortSupported={effortSupported}
                        onSelectEffort={onSelectEffort}
                        onStop={onStop}
                        disabled={model.composer.disabled}
                        running={model.composer.running}
                        model={model.composer.model}
                        mode={model.composer.mode}
                        permission={model.composer.permission}
                        permissionValue={model.composer.permissionValue}
                        permissionOptions={model.composer.permissionOptions}
                        onSelectPermission={onSelectPermission}
                        onSearchPaths={searchWorkspacePaths}
                        mentionSessions={model.sessions.map((session) => ({ id: session.id, title: session.title }))}
                        onDownloadLog={activeSessionId === null ? undefined : downloadSessionLogFile}
                        onCompact={activeSessionId === null ? undefined : compactSessionHistory}
                      />
                    </div>
                  </div>
                </div>
                )}
              </div>
            </section>

            {boardRightOpen ? (
              <>
                <BoardTeam model={model} onOpenPanel={open} onOpenSubagent={openBoardSubagent} />
                <BoardPlan model={model} onOpenPanel={open} />
                <BoardContext
                  model={model}
                  {...(activeSessionId === null ? {} : { onCompact: compactSessionHistory })}
                />
                <BoardDiff model={model} onOpenPanel={open} onOpenFile={openFile} />
              </>
            ) : null}
          </main>

          {menuOpen ? (
            <>
              <button
                type="button"
                className="mo-host-menu-scrim"
                aria-label={ui('morrow.host.close')}
                onClick={() => setMenuOpen(false)}
              />
              <section
                className={'mo-host-menu' + (layoutStudio !== null ? ' is-layout-studio' : '')}
                role="dialog"
                aria-label={ui('morrow.host.menu')}
              >
                {layoutStudio !== null ? (
                  layoutStudio
                ) : (
                  <>
                <header className="mo-host-menu-head">
                  <strong>{ui('morrow.host.menu')}</strong>
                  <span className="mo-host-menu-hint">{ui('morrow.host.dragHint')}</span>
                </header>
                <input
                  className="mo-host-menu-search"
                  value={menuQuery}
                  onChange={(event) => setMenuQuery(event.target.value)}
                  placeholder={ui('morrow.host.search')}
                  aria-label={ui('morrow.host.search')}
                  autoFocus
                />
                <div className="mo-host-menu-list">
                  {filteredPanels.map((panel) => {
                    const opened = boardPanel === panel.id;
                    return (
                      <div className="mo-host-menu-rowwrap" key={panel.id}>
                        <button
                          type="button"
                          className={'mo-host-menu-row' + (opened ? ' is-open' : '')}
                          onClick={() => open(panel.id)}
                        >
                          <span className="mo-host-menu-glyph" aria-hidden="true">{panel.glyph}</span>
                          <span className="mo-host-menu-copy">
                            <span className="mo-host-menu-label">{ui(panel.labelKey)}</span>
                            <span className="mo-host-menu-desc">
                              {opened ? ui('morrow.board.shell.menu.opened') : ui('morrow.board.shell.menu.openDrawer')}
                            </span>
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
                          onClick={() => setPositionTarget(panel.id)}
                        >
                          ☰
                        </button>
                      </div>
                    );
                  })}
                  {filteredPanels.length === 0 ? <p className="mo-host-empty">{ui('morrow.host.empty')}</p> : null}
                </div>
                <footer className="mo-host-menu-foot">
                  <span>{ui('morrow.host.apiHint')}</span>
                  <div className="bd-menu-actions">
                    <button
                      type="button"
                      onClick={() => {
                        setBoardMode(false);
                        setBoardPanel(null);
                        setMenuOpen(false);
                      }}
                    >
                      {ui('morrow.board.shell.menu.workbench')}
                    </button>
                    <button type="button" data-testid="layout-studio-open" onClick={openLayoutStudio}>
                      {ui('morrow.host.layoutStudio')}
                    </button>
                    <button type="button" onClick={() => void copyLayout()}>
                      {layoutCopied ? ui('morrow.host.copied') : ui('morrow.host.copyLayout')}
                    </button>
                  </div>
                </footer>
                  </>
                )}
              </section>
            </>
          ) : null}

          {boardPanel !== null ? (
            <>
              <button
                type="button"
                className="bd-drawer-scrim"
                aria-label={ui('morrow.host.close')}
                onClick={() => setBoardPanel(null)}
              />
              <aside
                className="bd-drawer"
                role="dialog"
                aria-modal="true"
                aria-label={panelLabel(boardPanel)}
              >
                <header className="bd-drawer-head">
                  <strong>{panelLabel(boardPanel)}</strong>
                  <div className="bd-drawer-actions">
                    <button type="button" className="bd-btn" onClick={() => setBoardPanel(null)}>
                      {ui('morrow.host.close')} ×
                    </button>
                    <button
                      type="button"
                      className="bd-btn"
                      data-testid="board-panel-position"
                      onClick={() => {
                        setPositionTarget(boardPanel);
                        setMenuQuery('');
                        setMenuOpen(true);
                      }}
                    >
                      {ui('morrow.host.panelPosition')}
                    </button>
                  </div>
                </header>
                <div className="bd-drawer-body">
                  <PanelBoundary label={panelLabel(boardPanel)}>{renderPanel(boardPanel, true, true)}</PanelBoundary>
                </div>
              </aside>
            </>
          ) : null}

          {pendingApproval !== null && onDecideApproval !== undefined ? (
            <ApprovalDialog
              pending={pendingApproval}
              onDecide={async (decision, note) => {
                await onDecideApproval(decision, note);
              }}
              onHold={onHoldApproval}
            />
          ) : null}

          <MorrowPalette
            open={paletteOpen}
            sessions={model.sessions}
            activeSessionId={model.activeSessionId}
            panels={HOST_PANELS.map((panel) => ({ id: panel.id, label: ui(panel.labelKey) }))}
            onOpenPanel={(id) => {
              setPaletteOpen(false);
              if ((HOST_PANEL_IDS as readonly string[]).includes(id)) open(id as HostPanelId);
            }}
            onClose={() => setPaletteOpen(false)}
            onOpenSession={(id) => {
              setPaletteOpen(false);
              onOpenSession(id);
            }}
            onInsertCommand={(text) => setDraft(text)}
          />
        </div>
      </div>
    );
  }

  return (
    <div className={rootClass} data-testid="host-shell">
      <div className="mo-host">
        <MorrowTitlebar
          model={titlebarModel}
          onLeave={onLeave}
          onOpenSidebar={() => setSidebarOpen(true)}
          sidebarOpen={sidebarOpen}
          onToggleCanvas={toggleRight}
          rightOpen={!compact && layout.rightOpen && layout.right.length > 0}
          onOpenPalette={() => setPaletteOpen(true)}
          onToggleLeft={() => setSidebarCollapsed((value) => !value)}
          leftCollapsed={sidebarCollapsed}
          showThemeToggle
          extraRight={
            <button
              type="button"
              className="tb-panel-toggle mo-host-mobile-only mo-host-action"
              onClick={() => setMenuOpen((value) => !value)}
              aria-expanded={menuOpen}
              aria-label={ui('morrow.host.mobile')}
              title={ui('morrow.host.mobile')}
            >
              {ui('morrow.host.mobile')}
            </button>
          }
        />
        <div className="mo-host-body" ref={bodyRef} style={gridStyle}>
          <aside className="mo-host-left" aria-label={ui('morrow.sidebar.aria')}>
            <MorrowSidebar
              model={model}
              open={sidebarOpen}
              onClose={() => setSidebarOpen(false)}
              onNewSession={onNewSession}
              {...(onNewSessionIn === undefined ? {} : { onNewSessionIn })}
              workspaces={workspaces}
              {...(workspaceTitles === undefined ? {} : { workspaceTitles })}
              {...(removedWorkspaces === undefined ? {} : { removedWorkspaces })}
              workspace={workspace}
              {...(onPickWorkspace === undefined ? {} : { onPickWorkspace })}
              {...(onRemoveWorkspace === undefined ? {} : { onRemoveWorkspace })}
              {...(onRenameWorkspace === undefined ? {} : { onRenameWorkspace })}
              {...(sidebarGroupBy === undefined ? {} : { sidebarGroupBy })}
              {...(onSidebarGroupBy === undefined ? {} : { onSidebarGroupBy })}
              {...(sidebarArchived === undefined ? {} : { sidebarArchived })}
              {...(onSidebarArchived === undefined ? {} : { onSidebarArchived })}
              {...(pins === undefined ? {} : { pins })}
              {...(onTogglePin === undefined ? {} : { onTogglePin })}
              workspacePicking={workspacePicking}
              workspaceError={workspaceError}
              onOpenSession={(id) => {
                setSidebarOpen(false);
                onOpenSession(id);
              }}
              onOpenSettings={() => {
                setSidebarOpen(false);
                onOpenSettings();
              }}
              query={query}
              onQueryChange={setQuery}
              searchRef={searchRef}
              onOpenPalette={() => setPaletteOpen(true)}
              onRename={onRenameSession}
              onArchive={onArchiveSession}
              onDelete={onDeleteSession}
            />
          </aside>

          <HostConvHeader
            model={model}
            layout={layout}
            compact={compact}
            menuOpen={menuOpen}
            onApplyPreset={applyPreset}
            canvas={canvasMode}
            onToggleCanvas={toggleCanvas}
            onToggleMenu={() => setMenuOpen((value) => !value)}
            onToggleRight={toggleRight}
            onReset={reset}
          />

          {activeSessionId === null ? null : (
            <HostTaskBar
              model={model}
              workspaceLabel={workspaceLabel}
              onOpenChanges={openChanges}
              onOpenPlan={() => open('run')}
            />
          )}

          <div className="mo-host-center">
            <span className="star-sea-meteor star-sea-meteor-a" aria-hidden="true" />
            <span className="star-sea-meteor star-sea-meteor-b" aria-hidden="true" />
            {menuOpen ? (
              <>
                <button
                  type="button"
                  className="mo-host-menu-scrim"
                  aria-label={ui('morrow.host.close')}
                  onClick={() => setMenuOpen(false)}
                />
                <section
                  className={'mo-host-menu' + (layoutStudio !== null ? ' is-layout-studio' : '')}
                  role="dialog"
                  aria-label={ui('morrow.host.menu')}
                >
                  {layoutStudio !== null ? (
                    layoutStudio
                  ) : (
                    <>
                  <header className="mo-host-menu-head">
                    <strong>{ui('morrow.host.menu')}</strong>
                    <span className="mo-host-menu-hint">{ui('morrow.host.dragHint')}</span>
                  </header>
                  <input
                    className="mo-host-menu-search"
                    value={menuQuery}
                    onChange={(event) => setMenuQuery(event.target.value)}
                    placeholder={ui('morrow.host.search')}
                    aria-label={ui('morrow.host.search')}
                    autoFocus
                  />
                  <div className="mo-host-menu-list">
                    {filteredPanels.map((panel) => {
                      const placement = placementOfPanel(layout, panel.id);
                      const opened = placement !== 'closed';
                      return (
                        <div className="mo-host-menu-rowwrap" key={panel.id}>
                          <button
                            type="button"
                            className={'mo-host-menu-row' + (opened ? ' is-open' : '')}
                            onClick={() => open(panel.id)}
                          >
                            <span className="mo-host-menu-glyph" aria-hidden="true">{panel.glyph}</span>
                            <span className="mo-host-menu-copy">
                              <span className="mo-host-menu-label">{ui(panel.labelKey)}</span>
                              <span className="mo-host-menu-desc">
                                {opened ? ui('morrow.host.opened') : ui('morrow.host.closed')}
                                {placement === 'right' ? ' · ' + ui('morrow.host.right') : ''}
                                {placement === 'bottom' ? ' · ' + ui('morrow.host.bottom') : ''}
                                {placement === 'float' ? ' · ' + ui('morrow.host.float') : ''}
                              </span>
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
                            onClick={() => setPositionTarget(panel.id)}
                          >
                            ☰
                          </button>
                        </div>
                      );
                    })}
                    {filteredPanels.length === 0 ? <p className="mo-host-empty">{ui('morrow.host.empty')}</p> : null}
                  </div>
                  <footer className="mo-host-menu-foot">
                    <span>{ui('morrow.host.apiHint')}</span>
                    <div className="bd-menu-actions">
                      {variant === 'board' ? (
                        <button
                          type="button"
                          onClick={() => {
                            setBoardMode(true);
                            setMenuOpen(false);
                            setMobilePanel(null);
                          }}
                        >
                          {ui('morrow.board.shell.menu.board')}
                        </button>
                      ) : null}
                      <button type="button" data-testid="layout-studio-open" onClick={openLayoutStudio}>
                        {ui('morrow.host.layoutStudio')}
                      </button>
                      <button type="button" onClick={() => void copyLayout()}>
                        {layoutCopied ? ui('morrow.host.copied') : ui('morrow.host.copyLayout')}
                      </button>
                    </div>
                  </footer>
                    </>
                  )}
                </section>
              </>
            ) : null}

            <div className="mo-host-conversation">
              <MorrowConversation
                model={model}
                onOpenFile={(target) => openFile(target.path, target.line)}
                onOpenChanges={openChanges}
                turnChanges={model.turnChanges ?? []}
                {...(onFeedback === undefined ? {} : { onFeedback })}
                {...(onFork === undefined ? {} : {
                  onBranch: (atSeq: number) => onFork(atSeq).then(() => true, () => false),
                })}
              />
              {actionError !== null ? (
                <div className="mo-host-action-error" data-testid="host-action-error">
                  <ErrorBanner
                    detail={actionError}
                    action={
                      onDismissActionError === undefined
                        ? undefined
                        : { label: ui('close'), onClick: onDismissActionError }
                    }
                  />
                </div>
              ) : null}
              {commandNotice === '' ? null : (
                <div className="mo-host-command-notice" role="status">
                  <span>{commandNotice}</span>
                  <button
                    type="button"
                    className="mo-host-command-notice-close"
                    aria-label={ui('close')}
                    onClick={() => { setCommandNotice(''); }}
                  >×</button>
                </div>
              )}
              {retryPrompt !== null ? (
                <div className="mo-host-retry" data-testid="host-retry-turn">
                  <RetryTurnBanner
                    target={retryPrompt.target}
                    busy={retryPrompt.busy}
                    onContinue={retryPrompt.onContinue}
                    onRetry={retryPrompt.onRetry}
                    onAbandon={retryPrompt.onAbandon}
                  />
                </div>
              ) : null}
              {model.planDetail !== null && model.planDetail !== undefined ? (
                <div className="mo-host-planstrip">
                  <PlanStrip plan={model.planDetail} onOpen={() => open('plan')} />
                </div>
              ) : null}
              <div className="app-dock">
                <MorrowComposer
                  value={draft}
                  onChange={setDraft}
                  onSend={onSend}
                  onSendRich={onSendRich}
                  onQueueMessage={onQueueMessage}
                  inboxApi={inboxApi}
                  inboxSessionId={inboxSessionId}
                  inboxSeq={inboxSeq}
                  onSteer={onSteer}
                  onLoadModels={modelOptions}
                  onSelectModel={onSelectModel}
                  effort={effort}
                  effortSupported={effortSupported}
                  onSelectEffort={onSelectEffort}
                  onStop={onStop}
                  disabled={model.composer.disabled}
                  running={model.composer.running}
                  model={model.composer.model}
                  mode={model.composer.mode}
                  permission={model.composer.permission}
                  permissionValue={model.composer.permissionValue}
                  permissionOptions={model.composer.permissionOptions}
                  onSelectPermission={onSelectPermission}
                  onSearchPaths={searchWorkspacePaths}
                  mentionSessions={model.sessions.map((session) => ({ id: session.id, title: session.title }))}
                  onDownloadLog={activeSessionId === null ? undefined : downloadSessionLogFile}
                  onCompact={activeSessionId === null ? undefined : compactSessionHistory}
                />
              </div>
            </div>
          </div>

          {!compact && !canvasMode && layout.rightOpen && layout.right.length > 0 ? (
            <aside
              className="mo-host-right"
              aria-label={ui('morrow.host.right')}
            >
              <div
                className="mo-host-resize mo-host-resize-left"
                role="separator"
                aria-orientation="vertical"
                aria-label={ui('morrow.host.resizeRight')}
                aria-valuemin={HOST_SIZE_LIMITS.right.min}
                aria-valuemax={HOST_SIZE_LIMITS.right.max}
                aria-valuenow={layout.sizes.right}
                aria-valuetext={`${String(layout.sizes.right)} px`}
                aria-keyshortcuts="ArrowLeft ArrowRight"
                tabIndex={0}
                title={ui('morrow.host.resizeRight')}
                onPointerDown={(event) => beginResize('right', event)}
                onKeyDown={(event) => resizeKey('right', event)}
                onDoubleClick={() => resetSize('right')}
              />
              <DockTabs
                dock="right"
                ids={layout.right}
                active={rightActive}
                onActivate={(id) => activate('right', id)}
                onClose={close}
                onDragStart={dragStart}
                onDragEnd={() => setDragging(null)}
                onDrop={drop}
                onDragOver={dragOver}
                onMenu={() => setMenuOpen(true)}
                badges={tabBadges}
                fullscreen={rightFullscreen}
                onToggleFullscreen={() => setRightFullscreen((value) => !value)}
                onCloseDock={() => {
                  setRightFullscreen(false);
                  toggleRight();
                }}
              />
              {renderDockBody('right', layout.right, rightActive)}
            </aside>
          ) : null}

          {!compact && !canvasMode && layout.bottomOpen && layout.bottom.length > 0 ? (
            <section className="mo-host-bottom" aria-label={ui('morrow.host.bottom')}>
              <div
                className="mo-host-resize mo-host-resize-top"
                role="separator"
                aria-orientation="horizontal"
                aria-label={ui('morrow.host.resizeBottom')}
                aria-valuemin={HOST_SIZE_LIMITS.bottom.min}
                aria-valuemax={HOST_SIZE_LIMITS.bottom.max}
                aria-valuenow={layout.sizes.bottom}
                aria-valuetext={`${String(layout.sizes.bottom)} px`}
                aria-keyshortcuts="ArrowUp ArrowDown"
                tabIndex={0}
                title={ui('morrow.host.resizeBottom')}
                onPointerDown={(event) => beginResize('bottom', event)}
                onKeyDown={(event) => resizeKey('bottom', event)}
                onDoubleClick={() => resetSize('bottom')}
              />
              <DockTabs
                dock="bottom"
                ids={layout.bottom}
                active={bottomActive}
                onActivate={(id) => activate('bottom', id)}
                onClose={close}
                onDragStart={dragStart}
                onDragEnd={() => setDragging(null)}
                onDrop={drop}
                onDragOver={dragOver}
                onMenu={() => setMenuOpen(true)}
                badges={tabBadges}
              />
              {renderDockBody('bottom', layout.bottom, bottomActive)}
            </section>
          ) : null}

          {!compact && showLeftResize(layout) ? (
            <div
              className="mo-host-resize mo-host-resize-right"
              role="separator"
              aria-orientation="vertical"
              aria-label={ui('morrow.host.resizeLeft')}
              aria-valuemin={HOST_SIZE_LIMITS.left.min}
              aria-valuemax={HOST_SIZE_LIMITS.left.max}
              aria-valuenow={layout.sizes.left}
              aria-valuetext={`${String(layout.sizes.left)} px`}
              aria-keyshortcuts="ArrowLeft ArrowRight"
              tabIndex={0}
              title={ui('morrow.host.resizeLeft')}
              onPointerDown={(event) => beginResize('left', event)}
              onKeyDown={(event) => resizeKey('left', event)}
              onDoubleClick={() => resetSize('left')}
            />
          ) : null}
        </div>

        {!compact
          ? layout.floats.filter((window) => window.minimized !== true).map((window) => {
            const windowStyle: CSSProperties = window.maximized === true
              ? {
                  left: 8,
                  top: 8,
                  width: Math.max(260, viewport.width - 16),
                  height: Math.max(180, viewport.height - 16),
                  zIndex: 12 + Math.min(window.z, 7),
                }
              : {
                  left: window.x,
                  top: window.y,
                  width: window.width,
                  height: window.height,
                  zIndex: 12 + Math.min(window.z, 7),
                };
            const windowClass = [
              'mo-host-floating',
              layout.floating === window.id ? 'is-topmost' : '',
              window.maximized === true ? 'is-maximized' : '',
              window.locked === true ? 'is-locked' : '',
              canvasMode ? 'is-canvas-window' : '',
            ].filter(Boolean).join(' ');
            return (
              <section
                key={window.id}
                className={windowClass}
                role="dialog"
                aria-label={panelLabel(window.id)}
                data-testid="host-floating-panel"
                data-panel={window.id}
                data-z={window.z}
                data-maximized={window.maximized === true ? 'true' : 'false'}
                data-locked={window.locked === true ? 'true' : 'false'}
                style={windowStyle}
                onPointerDown={(event) => {
                  if (event.button !== 0) return;
                  commitLayout((current) => focusHostFloat(current, window.id));
                }}
              >
                <header
                  className="mo-host-floating-head"
                  title={window.locked === true ? ui('morrow.host.lock') : ui('morrow.host.dragWindow')}
                  onPointerDown={(event) => beginFloatDrag(event, window.id)}
                  onDoubleClick={(event) => {
                    if (window.locked === true) return;
                    const target = event.target as HTMLElement | null;
                    if (target !== null && target.closest('button, input, textarea, select, a') !== null) return;
                    commitLayout((current) => toggleHostFloatMaximized(current, window.id));
                  }}
                >
                  <span className="mo-host-floating-title">
                    <span aria-hidden="true">{panelGlyph(window.id)}</span>
                    {panelLabel(window.id)}
                  </span>
                  <div className="mo-host-floating-actions">
                    <button
                      type="button"
                      className="mo-host-float-icon"
                      data-testid="host-float-minimize"
                      aria-label={ui('morrow.host.minimize')}
                      title={ui('morrow.host.minimize')}
                      onClick={() => commitLayout((current) => minimizeHostFloat(current, window.id))}
                    >
                      –
                    </button>
                    <button
                      type="button"
                      className="mo-host-float-icon"
                      data-testid="host-float-maximize"
                      aria-label={window.maximized === true ? ui('morrow.host.restoreWindow') : ui('morrow.host.maximize')}
                      aria-pressed={window.maximized === true}
                      title={window.maximized === true ? ui('morrow.host.restoreWindow') : ui('morrow.host.maximize')}
                      onClick={() => commitLayout((current) => toggleHostFloatMaximized(current, window.id))}
                    >
                      {window.maximized === true ? '❐' : '□'}
                    </button>
                    <button
                      type="button"
                      className="mo-host-float-icon"
                      data-testid="host-float-lock"
                      aria-label={window.locked === true ? ui('morrow.host.unlock') : ui('morrow.host.lock')}
                      aria-pressed={window.locked === true}
                      title={window.locked === true ? ui('morrow.host.unlock') : ui('morrow.host.lock')}
                      onClick={() => commitLayout((current) => toggleHostFloatLocked(current, window.id))}
                    >
                      {window.locked === true ? '锁' : '解'}
                    </button>
                    <button
                      type="button"
                      className="mo-host-float-icon"
                      data-testid="host-float-front"
                      aria-label={ui('morrow.host.bringFront')}
                      title={ui('morrow.host.bringFront')}
                      onClick={() => commitLayout((current) => focusHostFloat(current, window.id))}
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      className="mo-host-float-icon"
                      data-testid="host-float-back"
                      aria-label={ui('morrow.host.sendBack')}
                      title={ui('morrow.host.sendBack')}
                      onClick={() => commitLayout((current) => sendHostFloatToBack(current, window.id))}
                    >
                      ↓
                    </button>
                    {!canvasMode ? (
                      <>
                        <button
                          type="button"
                          data-testid="host-float-dock-right"
                          onClick={() => commitLayout((current) => moveHostPanel(current, window.id, 'right'))}
                        >
                          {ui('morrow.host.dockRight')}
                        </button>
                        <button
                          type="button"
                          data-testid="host-float-dock-bottom"
                          onClick={() => commitLayout((current) => moveHostPanel(current, window.id, 'bottom'))}
                        >
                          {ui('morrow.host.dockBottom')}
                        </button>
                      </>
                    ) : null}
                    <button
                      type="button"
                      data-testid="host-float-close"
                      onClick={() => close(window.id)}
                    >
                      {ui('morrow.host.close')} ×
                    </button>
                  </div>
                </header>
                <div className="mo-host-floating-body">
                  <PanelBoundary label={panelLabel(window.id)}>{renderPanel(window.id)}</PanelBoundary>
                </div>
                {window.locked !== true && window.maximized !== true
                  ? (['n', 's', 'e', 'w', 'ne', 'nw', 'se', 'sw'] as const).map((direction) => (
                    <div
                      key={direction}
                      className={'mo-host-float-resize is-' + direction}
                      data-testid={'host-float-resize-' + direction}
                      data-resize={direction}
                      aria-hidden="true"
                      onPointerDown={(event) => beginFloatResize(event, window.id, direction)}
                    />
                  ))
                  : null}
              </section>
            );
          })
          : null}

        {!compact && canvasMode ? (
          <div
            className="mo-host-canvas-bar"
            data-testid="host-canvas-bar"
            role="toolbar"
            aria-label={ui('morrow.host.freeCanvas')}
          >
            <span className="mo-host-canvas-bar-title" aria-hidden="true">
              <span>❐</span>
              {ui('morrow.host.freeCanvas')}
            </span>
            <button
              type="button"
              className="mo-host-float-icon"
              data-testid="host-canvas-autotile"
              title={ui('morrow.host.autoTile')}
              onClick={() => commitLayout((current) => autoTileHostFloats(current, viewport))}
            >
              {ui('morrow.host.autoTile')}
            </button>
            <button
              type="button"
              className="mo-host-float-icon"
              data-testid="host-canvas-studio"
              title={ui('morrow.host.layoutStudio')}
              onClick={() => {
                setBoardMode(false);
                setBoardPanel(null);
                openLayoutStudio();
              }}
            >
              {ui('morrow.host.layoutStudio')}
            </button>
            <button
              type="button"
              className="mo-host-float-icon"
              data-testid="host-canvas-exit"
              title={ui('morrow.host.exitCanvas')}
              onClick={toggleCanvas}
            >
              {ui('morrow.host.exitCanvas')}
            </button>
          </div>
        ) : null}

        {!compact && layout.floats.some((window) => window.minimized === true) ? (
          <div
            className="mo-host-canvas-tray"
            data-testid="host-canvas-tray"
            role="toolbar"
            aria-label={ui('morrow.host.canvasTray')}
          >
            <span className="mo-host-canvas-tray-label">{ui('morrow.host.canvasTray')}</span>
            {layout.floats.filter((window) => window.minimized === true).map((window) => (
              <button
                key={window.id}
                type="button"
                className="mo-host-canvas-tray-item"
                data-testid="host-canvas-restore"
                data-panel={window.id}
                title={ui('morrow.host.restoreWindow')}
                onClick={() => {
                  commitLayout((current) => restoreHostFloat(focusHostFloat(current, window.id), window.id));
                }}
              >
                <span aria-hidden="true">{panelGlyph(window.id)}</span>
                {panelLabel(window.id)}
              </button>
            ))}
          </div>
        ) : null}

        {resizeHint !== null ? (
          <div
            className="mo-host-size-hint"
            style={{
              left: Math.min(resizeHint.x + 14, Math.max(8, window.innerWidth - 96)),
              top: Math.min(resizeHint.y + 14, Math.max(8, window.innerHeight - 32)),
            }}
            aria-hidden="true"
          >
            <span className="mo-host-size-hint-axis">
              {resizeHint.dock === 'bottom' ? '↕' : '↔'}
            </span>
            {resizeHint.size} px
          </div>
        ) : null}

        {pendingApproval !== null && onDecideApproval !== undefined ? (
          <ApprovalDialog
            pending={pendingApproval}
            onDecide={async (decision, note) => {
              await onDecideApproval(decision, note);
            }}
            onHold={onHoldApproval}
          />
        ) : null}

        {dragging !== null ? (
          <>
            <div className="mo-host-drag-hint">{ui('morrow.host.dragHint')}</div>
            <div
              className="mo-host-dropzone mo-host-dropzone-right"
              onDragOver={dragOver}
              onDrop={(event) => drop(event, 'right', null)}
            >
              {ui('morrow.host.dropRight')}
            </div>
            <div
              className="mo-host-dropzone mo-host-dropzone-bottom"
              onDragOver={dragOver}
              onDrop={(event) => drop(event, 'bottom', null)}
            >
              {ui('morrow.host.dropBottom')}
            </div>
          </>
        ) : null}

        {compact && mobilePanel !== null ? (
          <>
            <button
              type="button"
              className="mo-host-sheet-scrim"
              aria-label={ui('morrow.host.close')}
              onClick={() => setMobilePanel(null)}
            />
            <section
              ref={sheetRef}
              className="mo-host-sheet"
              role="dialog"
              aria-modal="true"
              aria-label={panelLabel(mobilePanel)}
              tabIndex={-1}
            >
              <header className="mo-host-sheet-head">
                <span className="mo-host-sheet-title">{panelLabel(mobilePanel)}</span>
                <button type="button" className="mo-host-sheet-close" onClick={() => setMobilePanel(null)} aria-label={ui('morrow.host.close')}>
                  ×
                </button>
              </header>
              <div className="mo-host-sheet-body">
                <PanelBoundary label={panelLabel(mobilePanel)}>{renderPanel(mobilePanel)}</PanelBoundary>
              </div>
            </section>
          </>
        ) : null}

        <MorrowPalette
          open={paletteOpen}
          sessions={model.sessions}
          activeSessionId={model.activeSessionId}
          panels={HOST_PANELS.map((panel) => ({ id: panel.id, label: ui(panel.labelKey) }))}
          onOpenPanel={(id) => {
            setPaletteOpen(false);
            if ((HOST_PANEL_IDS as readonly string[]).includes(id)) open(id as HostPanelId);
          }}
          onClose={() => setPaletteOpen(false)}
          onOpenSession={(id) => {
            setPaletteOpen(false);
            onOpenSession(id);
          }}
          onInsertCommand={(text) => setDraft(text)}
        />
        <div className="mo-host-grain" aria-hidden="true" />
      </div>
    </div>
  );
}

/** The left grip only exists when the left rail is in flow. */
function showLeftResize(layout: HostLayoutState): boolean {
  return layout.sizes.left > 0;
}

interface ResizeHint {
  dock: HostDock | 'left';
  size: number;
  x: number;
  y: number;
}
