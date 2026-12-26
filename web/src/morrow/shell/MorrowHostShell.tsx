// React 宿主壳：固定左栏/中列 + 可停靠的右栏与底栏。
//
// 这不是 MorrowShell 的换皮。MorrowShell 的右栏一次只画一个视图，视图之间
// 只能通过导航切换；这里把面板变成可拖动的标签，右栏和底栏都能接收，布局
// 与尺寸写 localStorage。左栏会话与中列对话保留固定轨道：它们承载路由和
// 输入焦点，跟着标签跑会把「现在在看哪个会话」变成布局状态。
//
// 面板内容全部复用已有组件；宿主只负责 chrome（标签、拖拽、尺寸、预设、
// 面板菜单）。面板自己的标题栏在宿主里隐藏，避免一个面板两条标题。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, DragEvent as ReactDragEvent, JSX } from 'react';
import { MorrowTitlebar } from './MorrowTitlebar';
import { HostConvHeader } from './HostConvHeader';
import { HostTaskBar } from './HostTaskBar';
import { BoardActivity, BoardContext, BoardDiff, BoardPlan, BoardTeam } from './HostBoardPanels';
import { MorrowSidebar } from './MorrowSidebar';
import { hostWorkspaceNavProps } from './hostWorkspaceProps';
import { MorrowPalette } from './MorrowPalette';
import { MorrowConversation } from '../conversation/MorrowConversation';
import { MorrowSubagentChat } from '../conversation/MorrowSubagentChat';
import type { SubagentRow } from '../../api/collaboration/subagents';
import { MorrowComposer } from '../conversation/MorrowComposer';
import type { ProviderCatalog } from '../../api/providers/models';
import type { ModelSwitchReply, ProviderEffortReply } from '../../api/providers/providers';
import { AgentClient, captureToken } from '../../api/core/client';
import type { DesktopPanelApi } from '../../components/dock/DesktopPanel';
import { PlanStrip } from '../../components/goals/PlanPanel';
import type { MorrowShellModel } from '../shared/types';
import type { WorkbenchOpenRequest } from '../../components/ide/Workbench';
import { compactSession, downloadSessionLog, searchPaths } from '../../api/workspace/workbench';
import {
  HOST_PANEL_IDS,
  HOST_PANELS,
  HOST_SIZE_LIMITS,
  applyHostPreset,
  applyHostSavedLayout,
  autoTileHostFloats,
  clampHostFloatRect,
  closeHostPanel,
  defaultHostLayout,
  deleteHostSavedLayout,
  enterHostCanvasMode,
  exitHostCanvasMode,
  exportHostLayout,
  focusHostFloat,
  importHostLayout,
  minimizeHostFloat,
  moveHostFloat,
  moveHostFloatSnapped,
  moveHostPanel,
  openHostPanel,
  placeHostFloatInSlot,
  placementOfPanel,
  renameHostSavedLayout,
  restoreHostFloat,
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
  type HostPanelId,
  type HostPlacement,
  type HostPreset,
} from './morrowHostLayout';
import { LayoutStudio } from './LayoutStudio';
import {
  DockTabs,
  HostPanelMenu,
  PanelBoundary,
  hostPanelDomId,
  hostTabId,
  panelGlyph,
  panelLabel,
  renderHostPanelContent,
  shortPresentName,
  showLeftResize,
} from './hostShellView';
import { useHostLayoutState } from './hostLayoutState';
import { useHostViewportState } from './hostViewportState';
import { useWorkspaceHostApi } from './hostWorkspaceApi';
import { useHostDockResize, useHostFloatInteractions } from './hostResize';
import type { ApprovalDecision, PendingApproval } from '../../api/core/types';
import { ApprovalDialog } from '../../components/session/approvals/ApprovalDialog';
import { RetryTurnBanner } from '../../components/session/RetryTurnBanner';
import { ErrorBanner } from '../../components/ui/ErrorBanner';
import type { FailedTurn } from '../../state/session/retryTurn';
import { t as ui } from '../../i18n';
import './morrow-host.css';
import './morrow-host-shell.css';
import './morrow-board.css';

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


const DRAG_MIME = 'application/x-agent-host-panel';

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
  const { layout, layoutRef, commitLayout } = useHostLayoutState(model);
  const { compact, viewport, viewportRef } = useHostViewportState();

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

  const workspaceNav = hostWorkspaceNavProps({
    onNewSession,
    onNewSessionIn,
    workspaces,
    workspaceTitles,
    removedWorkspaces,
    workspace,
    onPickWorkspace,
    onRemoveWorkspace,
    onRenameWorkspace,
    sidebarGroupBy,
    onSidebarGroupBy,
    sidebarArchived,
    onSidebarArchived,
    pins,
    onTogglePin,
    workspacePicking,
    workspaceError,
  });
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
  const [visited, setVisited] = useState<ReadonlySet<HostPanelId>>(() => {
    const initial = new Set<HostPanelId>();
    if (layout.activeRight !== null) initial.add(layout.activeRight);
    if (layout.activeBottom !== null) initial.add(layout.activeBottom);
    return initial;
  });
  const searchRef = useRef<HTMLInputElement | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const sheetRef = useRef<HTMLElement | null>(null);
  const { resizeHint, beginResize, resizeKey, resetSize } = useHostDockResize(layout, commitLayout, bodyRef);
  const { beginFloatDrag, beginFloatResize } = useHostFloatInteractions(layoutRef, commitLayout);
  useWorkspaceHostApi({ layoutRef, commitLayout, viewportRef, compact, setMobilePanel });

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


  // Closing the panel sheet also leaves the position sub-page; reopening starts
  // from the panel list instead of a stale "panel position" screen.
  useEffect(() => {
    if (!menuOpen) setPositionTarget(null);
  }, [menuOpen]);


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
    (id: HostPanelId, guardDemo = false, board = false): JSX.Element => renderHostPanelContent(id, model, close, {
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
  // The board layout and the workbench layout mount the same conversation and
  // composer; each adds its own surround (deliveries/dock vs plan strip/dock).
  const conversationCore = (
    <>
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
    </>
  );
  const composer = (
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
  );
  const palette = (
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
  );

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
                  {...workspaceNav}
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
                  {conversationCore}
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
                    <div className="app-dock">{composer}</div>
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
            <HostPanelMenu
              panels={filteredPanels}
              isOpen={(panel) => boardPanel === panel.id}
              describe={(_, opened) => (
                opened ? ui('morrow.board.shell.menu.opened') : ui('morrow.board.shell.menu.openDrawer')
              )}
              layoutStudio={layoutStudio}
              menuQuery={menuQuery}
              onMenuQueryChange={setMenuQuery}
              onClose={() => setMenuOpen(false)}
              onOpenPanel={open}
              onOpenPosition={(id) => setPositionTarget(id)}
              footerActions={(
                <>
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
                </>
              )}
            />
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

          {palette}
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
              {...workspaceNav}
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
              <HostPanelMenu
                panels={filteredPanels}
                isOpen={(panel) => placementOfPanel(layout, panel.id) !== 'closed'}
                describe={(panel, opened) => {
                  const placement = placementOfPanel(layout, panel.id);
                  return (opened ? ui('morrow.host.opened') : ui('morrow.host.closed'))
                    + (placement === 'right' ? ' · ' + ui('morrow.host.right') : '')
                    + (placement === 'bottom' ? ' · ' + ui('morrow.host.bottom') : '')
                    + (placement === 'float' ? ' · ' + ui('morrow.host.float') : '');
                }}
                layoutStudio={layoutStudio}
                menuQuery={menuQuery}
                onMenuQueryChange={setMenuQuery}
                onClose={() => setMenuOpen(false)}
                onOpenPanel={open}
                onOpenPosition={(id) => setPositionTarget(id)}
                footerActions={(
                  <>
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
                  </>
                )}
              />
            ) : null}

            <div className="mo-host-conversation">
              {conversationCore}
              {model.planDetail !== null && model.planDetail !== undefined ? (
                <div className="mo-host-planstrip">
                  <PlanStrip plan={model.planDetail} onOpen={() => open('plan')} />
                </div>
              ) : null}
              <div className="app-dock">{composer}</div>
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

        {palette}
        <div className="mo-host-grain" aria-hidden="true" />
      </div>
    </div>
  );
}

