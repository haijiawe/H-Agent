// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 左栏（Wave 2）：新建 34px、搜索位 32px 的槽、分组头、会话行 30px、页脚设置行 30px。
// 结构取自 Morrow 的 features/shell.tsx Sidebar，只保留 H 有数据的两组
// （项目 / 临时）——置顶、归档、文件树在 H 没有对应数据，因此不画假控件。
import { useEffect, useMemo, useRef, useState } from 'react';
import type { JSX, MouseEvent as ReactMouseEvent, RefObject } from 'react';
import { createPortal } from 'react-dom';
import { ChevronDownIcon, FolderIcon, FolderPlusIcon, PlusIcon, SearchIcon, CloseIcon, SlidersIcon } from '../shared/icons';
import type { MorrowShellModel, NavSession } from '../shared/types';
import { workspaceName } from '../../components/nav/format';
import { t as ui } from '../../i18n';
import type { SidebarArchived, SidebarGroupBy } from '../../state/preferences/preferences';

/** 参考式侧栏：每个工作区默认只摊开五条非空白会话；有运行中/待确认/当前会话时按行号抬高。 */
const SESSION_WATERMARK_BASE = 5;
/** 自动抬高上限；展开其余可以继续超过它，和参考式侧栏一致。 */
const SESSION_WATERMARK_AUTO_MAX = 50;

/**
 * A portal target inside the themed root. `document.body` sits outside
 * `.morrow-root`, so a menu mounted there inherits no `--surface` or `--text`
 * and a light theme paints a transparent menu over the sidebar text.
 */
function menuHost(): HTMLElement {
  return (
    document.querySelector<HTMLElement>('.mo-host-root')
    ?? document.querySelector<HTMLElement>('.morrow-root')
    ?? document.body
  );
}

export interface MorrowSidebarProps {
  model: MorrowShellModel;
  /** 窄屏抽屉打开时由外壳置 true；桌面三栏下没有效果。 */
  open?: boolean;
  /** 窄屏抽屉的关闭入口；不传就不画关闭按钮。 */
  onClose?: () => void;
  onNewSession: () => void;
  /** Start a conversation in a specific folder. Falls back to onNewSession. */
  onNewSessionIn?: (workspace: string) => void;
  /** Folders the app already knows, including ones without a session yet. */
  workspaces?: string[];
  /** Display titles by workspace path; absent falls back to the basename. */
  workspaceTitles?: Readonly<Record<string, string>>;
  /** Workspace registrations removed from the rail; their sessions fall to Ungrouped. */
  removedWorkspaces?: readonly string[];
  /** The folder the next new conversation will use. */
  workspace?: string;
  /** Open the platform folder chooser; resolves with the chosen path. */
  onPickWorkspace?: () => Promise<string | null>;
  /** Remove a registered folder from the rail; never deletes files or sessions. */
  onRemoveWorkspace?: (path: string) => void;
  /** Rename a workspace registration; empty title restores the basename. */
  onRenameWorkspace?: (path: string, title: string) => void;
  /** Persisted view options, owned by the shell. */
  sidebarGroupBy?: SidebarGroupBy;
  onSidebarGroupBy?: (mode: SidebarGroupBy) => void;
  sidebarArchived?: SidebarArchived;
  onSidebarArchived?: (mode: SidebarArchived) => void;
  /** Browser-local pins; pinned sessions lead their workspace section. */
  pins?: ReadonlySet<string>;
  onTogglePin?: (id: string) => void;
  workspacePicking?: boolean;
  workspaceError?: string | null;
  onOpenSession: (id: string) => void;
  onOpenSettings: () => void;
  /** 本地筛选：输入框的值与回调，由外壳持有状态。 */
  query: string;
  onQueryChange: (next: string) => void;
  searchRef: RefObject<HTMLInputElement | null>;
  /** Command palette (Ctrl K). */
  onOpenPalette: () => void;
  /**
   * Optional team / delivery / schedule shortcuts. The production host omits
   * them (General + Coding only); the standalone Morrow preview still passes
   * them, so the panel stays usable there instead of losing its navigation.
   */
  boardCount?: number;
  onOpenBoards?: () => void;
  presentCount?: number;
  onOpenPresents?: () => void;
  scheduleCount?: number;
  onOpenSchedules?: () => void;
  /**
   * 提交改名。**只在用户确认时调用**（Enter 或失焦且有改动）；
   * Escape 与空白输入都只结束编辑，不发请求——一个空名字不该写进日志。
   * 输入框由这一层持有，因为它是左栏的行内状态，不是外壳的状态。
   */
  onRename: (id: string, title: string) => void;
  /**
   * 归档一行。**不删行**：归档是「不再开始新工作」的声明，不是删除
   * （events-v1 §4.0），所以行还在，只是标成已归档、标题压暗。
   */
  onArchive: (id: string) => void;
  /**
   * 删除一行。**破坏性**，所以左栏自己先要一次二次确认：按钮点下去变成
   * 「确认删除」，再点一次才真的调这里。删除没有撤销——日志就是会话本身。
   */
  onDelete: (id: string) => void;
}

/** 分组按 sessions 里第一次出现的顺序，不重排：顺序是数据，不是样式。 */
export function groupSessions(
  sessions: readonly NavSession[],
): Array<{ label: string; items: NavSession[] }> {
  const groups: Array<{ label: string; items: NavSession[] }> = [];
  for (const session of sessions) {
    const folder = (session.workspace ?? '').trim();
    const label = folder === '' ? session.group : workspaceName(folder) || folder;
    const existing = groups.find((group) => group.label === label);
    if (existing === undefined) {
      groups.push({ label, items: [session] });
    } else {
      existing.items.push(session);
    }
  }
  return groups;
}

export function MorrowSidebar({
  model,
  open = false,
  onClose,
  onNewSession,
  onNewSessionIn,
  workspaces = [],
  workspaceTitles = {},
  removedWorkspaces = [],
  workspace = '',
  onPickWorkspace,
  onRemoveWorkspace,
  onRenameWorkspace,
  sidebarGroupBy = 'workspace',
  onSidebarGroupBy,
  sidebarArchived = 'hide',
  onSidebarArchived,
  pins = new Set<string>(),
  onTogglePin,
  workspacePicking = false,
  workspaceError = null,
  onOpenSession,
  onOpenSettings,
  query,
  onQueryChange,
  searchRef,
  onOpenPalette,
  boardCount = 0,
  onOpenBoards,
  presentCount = 0,
  onOpenPresents,
  scheduleCount = 0,
  onOpenSchedules,
  onRename,
  onArchive,
  onDelete,
}: MorrowSidebarProps): JSX.Element {
  // 文件夹优先：左栏按参考式工作区树组织，每个工作区下面直接挂自己的会话。
  // 没有 workspace 的旧数据（demo）仍退回按时间分组，预览页不会突然空掉。
  // 归档筛选与空白会话过滤在分组之前完成：数量、水位线和搜索看到的是同一份集合。
  const visibleSessions = useMemo(() => {
    return model.sessions.filter((session) => {
      if (session.blank === true && session.id !== model.activeSessionId) return false;
      if (sidebarArchived === 'only') return session.archived === true;
      if (sidebarArchived === 'hide') return session.archived !== true;
      return true;
    });
  }, [model.sessions, model.activeSessionId, sidebarArchived]);
  const folders = useMemo(() => {
    const seen = new Map<string, { path: string; label: string; count: number; sessions: NavSession[] }>();
    const add = (path: string): { path: string; label: string; count: number; sessions: NavSession[] } => {
      const existing = seen.get(path);
      if (existing !== undefined) return existing;
      const titled = (workspaceTitles[path] ?? '').trim();
      const folder = {
        path,
        label: titled !== '' ? titled : path === '' ? ui('morrow.sidebar.unfiled') : workspaceName(path) || path,
        count: 0,
        sessions: [] as NavSession[],
      };
      seen.set(path, folder);
      return folder;
    };
    for (const path of workspaces) add(path);
    const rank = (session: NavSession): number => {
      if (session.blank === true && session.id === model.activeSessionId) return 0;
      return pins.has(session.id) ? 1 : 2;
    };
    const ordered = [...visibleSessions].sort((a, b) => rank(a) - rank(b));
    const removed = new Set(removedWorkspaces);
    for (const session of ordered) {
      const raw = (session.workspace ?? '').trim();
      // 移除登记只摘掉工作区分组：会话还在，但落到「未分组」，就像参考式侧栏的
      // Ungrouped 收纳桶。它的 cwd 仍是原路径，复制路径与打开会话都不变。
      const folder = add(raw !== '' && removed.has(raw) ? '' : raw);
      folder.sessions.push(session);
      folder.count += 1;
    }
    return [...seen.values()];
  }, [model.sessions, visibleSessions, workspaces, workspaceTitles, pins, removedWorkspaces]);
  const hasFolders = folders.some((folder) => folder.path !== '');
  // 宿主一定会传 onPickWorkspace；即使还没有注册工作区，也要显示「工作区」
  // 这一层和「打开文件夹」，而不是把会话先摊成时间分组。
  const useWorkspaceTree = onPickWorkspace !== undefined || hasFolders;
  const [selectedWorkspace, setSelectedWorkspace] = useState(() => workspace);
  const activeSession = model.sessions.find((session) => session.id === model.activeSessionId);
  const [collapsedFolders, setCollapsedFolders] = useState<ReadonlySet<string>>(() => new Set());
  /** 每个工作区手动抬高的行数；折叠该组或收起时归零。 */
  const [watermarks, setWatermarks] = useState<Readonly<Record<string, number>>>({});
  useEffect(() => {
    const folder = (activeSession?.workspace ?? '').trim();
    if (folder === '') return;
    setSelectedWorkspace(folder);
    // 从命令面板 / 深链打开另一个工作区的会话时，那一组必须可见。
    setCollapsedFolders((previous) => {
      if (!previous.has(folder)) return previous;
      const next = new Set(previous);
      next.delete(folder);
      return next;
    });
  }, [activeSession?.id, activeSession?.workspace]);
  const activeFolder =
    selectedWorkspace !== '' && folders.some((folder) => folder.path === selectedWorkspace)
      ? selectedWorkspace
      : folders.find((folder) => folder.path === workspace && folder.path !== '')?.path
        ?? folders.find((folder) => folder.path !== '')?.path
        ?? '';
  const treeFolders = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return folders
      .map((folder) => {
        const folderHit =
          needle !== ''
          && (folder.path.toLowerCase().includes(needle) || folder.label.toLowerCase().includes(needle));
        const sessions =
          needle === '' || folderHit
            ? folder.sessions
            : folder.sessions.filter((session) => (session.blank !== true && session.title.toLowerCase().includes(needle)));
        // 参考式侧栏的水位线：默认只露出前 5 条；运行中、待确认、当前会话和手动展开
        // 都能把它抬高。搜索是“把结果摊开”，不受水位线限制。
        let required = 0;
        let index = 0;
        for (const session of sessions) {
          if (session.blank === true) continue;
          index += 1;
          if (
            index <= SESSION_WATERMARK_AUTO_MAX
            && (session.running === true || session.attention === true || session.id === model.activeSessionId)
          ) {
            required = index;
          }
        }
        const limit = Math.max(
          SESSION_WATERMARK_BASE,
          required,
          watermarks[folder.path] ?? 0,
        );
        const shown = needle !== '' || folderHit ? sessions : sessions.slice(0, limit);
        return {
          ...folder,
          folderHit,
          sessions: shown,
          total: sessions.length,
          hiddenCount: Math.max(0, sessions.length - shown.length),
          canCollapse: needle === '' && (watermarks[folder.path] ?? 0) > 0,
          expandedCount: shown.filter((session) => session.blank !== true).length,
        };
      })
      .filter((folder) => needle === '' || folder.folderHit || folder.sessions.length > 0);
  }, [folders, query, watermarks, model.activeSessionId]);
  const searching = query.trim() !== '';
  // 新登记的空工作区被排在长会话列表后面时，选中它要把那一组滚进视野；
  // 否则「打开文件夹」看起来像没反应。
  useEffect(() => {
    if (searching || activeFolder === '') return;
    const group = [...document.querySelectorAll<HTMLElement>('.morrow-root .sb-workspace-group')]
      .find((node) => node.dataset['workspace'] === activeFolder);
    group?.scrollIntoView?.({ block: 'nearest' });
  }, [activeFolder, collapsedFolders, searching, treeFolders]);
  const fallbackSessions = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return needle === '' ? visibleSessions : visibleSessions.filter((session) => session.title.toLowerCase().includes(needle));
  }, [visibleSessions, query]);
  const groups = groupSessions(fallbackSessions);

  const createHere = (): void => {
    if (activeFolder !== '' && onNewSessionIn !== undefined) onNewSessionIn(activeFolder);
    else onNewSession();
  };

  const chooseFolder = async (): Promise<void> => {
    if (onPickWorkspace === undefined || workspacePicking) return;
    const picked = await onPickWorkspace();
    if (picked !== null && picked !== '') setSelectedWorkspace(picked);
  };

  const toggleFolder = (path: string): void => {
    setSelectedWorkspace(path);
    setCollapsedFolders((previous) => {
      const next = new Set(previous);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
        // 参考式侧栏：折叠一个工作区会重置它自己的水位线，再展开回到前五条。
        setWatermarks((marks) => {
          if (marks[path] === undefined) return marks;
          const after = { ...marks };
          delete after[path];
          return after;
        });
      }
      return next;
    });
  };

  const showMore = (path: string, total: number, hidden: number): void => {
    setWatermarks((marks) => {
      const current = marks[path] ?? SESSION_WATERMARK_BASE;
      const next = hidden <= SESSION_WATERMARK_BASE ? total : Math.min(total, current + SESSION_WATERMARK_BASE);
      return { ...marks, [path]: next };
    });
  };

  const showLess = (path: string): void => {
    setWatermarks((marks) => {
      if (marks[path] === undefined) return marks;
      const after = { ...marks };
      delete after[path];
      return after;
    });
  };

  // 删除的二次确认：哪一行在等第二次点击。null 表示没有。
  const [confirmingId, setConfirmingId] = useState<string | null>(null);
  // 就地改名：哪一行在编辑、编辑中的草稿。null 表示没有行在编辑。
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const inputRef = useRef<HTMLInputElement | null>(null);
  const [sessionMenu, setSessionMenu] = useState<{
    session: NavSession;
    x: number;
    y: number;
  } | null>(null);
  const [menuCopied, setMenuCopied] = useState(false);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const [viewMenu, setViewMenu] = useState<{ x: number; y: number } | null>(null);
  const viewMenuRef = useRef<HTMLDivElement | null>(null);
  const [workspaceMenu, setWorkspaceMenu] = useState<{
    path: string;
    label: string;
    x: number;
    y: number;
  } | null>(null);
  const workspaceMenuRef = useRef<HTMLDivElement | null>(null);
  const [workspaceDialog, setWorkspaceDialog] = useState<{
    kind: 'rename' | 'remove';
    path: string;
    label: string;
    draft: string;
  } | null>(null);

  useEffect(() => {
    if (editingId === null) return undefined;
    // 进入编辑就聚焦并全选：双击改名的人想要的是「直接打字」。
    const timer = window.setTimeout(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    }, 0);
    return () => {
      window.clearTimeout(timer);
    };
  }, [editingId]);

  // 右键菜单是会话行的第二入口，不是新的导航层：点外面、按 Escape、
  // 滚动或窗口尺寸变化都立刻收起，菜单本身不持有任何会话状态。
  useEffect(() => {
    if (sessionMenu === null) return undefined;
    const onPointerDown = (event: PointerEvent): void => {
      if (menuRef.current?.contains(event.target as Node) === true) return;
      setSessionMenu(null);
    };
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') setSessionMenu(null);
    };
    const close = (): void => setSessionMenu(null);
    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('keydown', onKey);
    window.addEventListener('resize', close);
    window.addEventListener('scroll', close, true);
    return () => {
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('resize', close);
      window.removeEventListener('scroll', close, true);
    };
  }, [sessionMenu]);

  useEffect(() => {
    if (viewMenu === null && workspaceMenu === null) return undefined;
    const onPointerDown = (event: PointerEvent): void => {
      const target = event.target as Node;
      if (viewMenuRef.current?.contains(target) === true) return;
      if (workspaceMenuRef.current?.contains(target) === true) return;
      setViewMenu(null);
      setWorkspaceMenu(null);
    };
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') {
        setViewMenu(null);
        setWorkspaceMenu(null);
      }
    };
    const close = (): void => {
      setViewMenu(null);
      setWorkspaceMenu(null);
    };
    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('keydown', onKey);
    window.addEventListener('resize', close);
    window.addEventListener('scroll', close, true);
    return () => {
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('resize', close);
      window.removeEventListener('scroll', close, true);
    };
  }, [viewMenu, workspaceMenu]);

  const openSessionMenu = (event: ReactMouseEvent, session: NavSession): void => {
    event.preventDefault();
    event.stopPropagation();
    setConfirmingId(null);
    setMenuCopied(false);
    const width = 228;
    const left = Math.max(8, Math.min(event.clientX, window.innerWidth - width - 8));
    const top = Math.max(8, Math.min(event.clientY, window.innerHeight - 220));
    setSessionMenu({ session, x: left, y: top });
  };

  const openViewMenu = (event: ReactMouseEvent<HTMLButtonElement>): void => {
    event.preventDefault();
    event.stopPropagation();
    const rect = event.currentTarget.getBoundingClientRect();
    setViewMenu({ x: Math.max(8, rect.right - 236), y: rect.bottom + 6 });
    setWorkspaceMenu(null);
  };

  const openWorkspaceMenuAt = (x: number, y: number, path: string, label: string): void => {
    const width = 228;
    const left = Math.max(8, Math.min(x, window.innerWidth - width - 8));
    const top = Math.max(8, Math.min(y, window.innerHeight - 260));
    setWorkspaceMenu({ path, label, x: left, y: top });
    setViewMenu(null);
  };

  const openWorkspaceMenu = (
    event: ReactMouseEvent,
    path: string,
    label: string,
  ): void => {
    event.preventDefault();
    event.stopPropagation();
    openWorkspaceMenuAt(event.clientX, event.clientY, path, label);
  };

  const beginWorkspaceDialog = (
    kind: 'rename' | 'remove',
    path: string,
    label: string,
  ): void => {
    setWorkspaceMenu(null);
    setWorkspaceDialog({ kind, path, label, draft: label });
  };

  const commitWorkspaceDialog = (): void => {
    if (workspaceDialog === null) return;
    if (workspaceDialog.kind === 'rename') {
      onRenameWorkspace?.(workspaceDialog.path, workspaceDialog.draft.trim());
    } else {
      onRemoveWorkspace?.(workspaceDialog.path);
    }
    setWorkspaceDialog(null);
  };

  const copyWorkspace = async (path: string): Promise<void> => {
    if (path === '') {
      setSessionMenu(null);
      return;
    }
    try {
      await navigator.clipboard.writeText(path);
      setMenuCopied(true);
      window.setTimeout(() => {
        setSessionMenu(null);
        setMenuCopied(false);
      }, 700);
    } catch {
      // Clipboard permission is not a session failure. Close the menu without
      // pretending the path was copied.
      setSessionMenu(null);
    }
  };

  const beginRename = (id: string, current: string): void => {
    setEditingId(id);
    setDraft(current);
  };

  const commitRename = (id: string, current: string): void => {
    const next = draft.trim();
    setEditingId(null);
    // 没改、或者改成了空白：都不发请求。空白标题会被服务端 422 拒绝，
    // 与其让它跑一趟再弹错，不如在这里就结束。
    if (next === '' || next === current) return;
    onRename(id, next);
  };
  const countHint = (count: number, one: string, many: string, none: string): string =>
    count === 0 ? ui(none) : ui(count === 1 ? one : many, { v1: String(count) });
  // 分组名是外壳给的显示值（今天/昨天/更早），不是用户标题；换语言时只翻标签，
  // 分组本身仍按原始字符串归并，避免同一组在切换语言后被拆成两段。
  const groupLabel = (label: string): string => {
    if (label === '今天') return ui('morrow.sidebar.group.today');
    if (label === '昨天') return ui('morrow.sidebar.group.yesterday');
    if (label === '更早') return ui('morrow.sidebar.group.earlier');
    if (label === '项目') return ui('morrow.sidebar.group.projects');
    if (label === '临时') return ui('morrow.sidebar.group.scratch');
    return label;
  };
  // demo fixture 存的是写死的显示串，真实会话走 adapter 的 relativeTime。
  // 这里只翻外壳能识别的几种相对时间，日期和轮次原样保留。
  const metaLabel = (meta: string, compact = false): string => {
    if (compact) {
      // 树节点沿参考式侧栏的密度：今天的行只留时分，日期留给 hover 标题。
      const clock = /^\d{2}-\d{2}\s+(\d{2}:\d{2})$/.exec(meta);
      if (clock?.[1] !== undefined) return clock[1];
    }
    if (meta === '昨天') return ui('morrow.relative.yesterday');
    if (meta === '周一') return ui('morrow.relative.monday');
    const hours = /^(\d+) 小时前$/.exec(meta);
    if (hours?.[1] !== undefined) return ui('morrow.relative.hours', { v1: hours[1] });
    const minutes = /^(\d+) 分钟前$/.exec(meta);
    if (minutes?.[1] !== undefined) return ui('morrow.relative.minutes', { v1: minutes[1] });
    return meta;
  };

  /**
   * 会话行只画一次：工作区树和 demo 的时间分组共用同一套行内改名、
   * 归档与删除确认，避免两套行在以后改动时分叉。
   */
  const renderSession = (session: NavSession, compact = false): JSX.Element => {
    const title = session.blank === true ? ui('morrow.sidebar.newSession') : session.title;
    const originalTitle = session.untitled === true ? '' : session.title;
    return (
    <li
      key={session.id}
      data-session-id={session.id}
      onContextMenu={(event) => {
        openSessionMenu(event, session);
      }}
      className={[
        'sb-session',
        session.id === model.activeSessionId ? 'is-active' : '',
        session.archived === true ? 'is-archived' : '',
      ]
        .filter(Boolean)
        .join(' ')}
    >
      {editingId === session.id ? (
        <input
          ref={inputRef}
          className="sb-session-input"
          value={draft}
          aria-label={ui('morrow.sidebar.renameAria', { v1: title })}
          maxLength={80}
          onChange={(event) => {
            setDraft(event.target.value);
          }}
          onBlur={() => {
            commitRename(session.id, originalTitle);
          }}
          onKeyDown={(event) => {
            if (event.key === 'Enter') {
              event.preventDefault();
              commitRename(session.id, originalTitle);
            } else if (event.key === 'Escape') {
              event.preventDefault();
              // Escape 只结束编辑：不发请求，名字保持原样。
              setEditingId(null);
            }
          }}
        />
      ) : (
        <button
          type="button"
          className="sb-session-main"
          aria-current={session.id === model.activeSessionId ? 'true' : undefined}
          title={title + ui('morrow.sidebar.renameHint')}
          onClick={() => {
            onOpenSession(session.id);
          }}
          onDoubleClick={() => {
            // 占位词不是用户起的名字：重命名从空串开始。
            beginRename(session.id, originalTitle);
          }}
        >
          <span className="sb-session-title mo-truncate">{title}</span>
          {session.attention === true ? (
            <span className="sb-session-flag is-attention" aria-label={ui('morrow.sidebar.attention')} />
          ) : session.running === true ? (
            <span className="sb-session-flag is-running" aria-label={ui('morrow.sidebar.running')} />
          ) : null}
          {session.meta !== undefined ? (
            <span className="sb-session-time mo-mono" title={compact ? session.meta : undefined}>
              {metaLabel(session.meta, compact)}
            </span>
          ) : null}
        </button>
      )}
      {session.archived === true ? (
        // 已归档：给一个不可点的标记，而不是再画一个能点的按钮
        // ——那个按钮点了也不会有任何变化。
        <span className="sb-session-archived mo-mono" title={ui('morrow.sidebar.archivedTitle')}>
          {ui('morrow.sidebar.archived')}
        </span>
      ) : (
        <button
          type="button"
          className="sb-session-archive"
          title={ui('morrow.sidebar.archiveTitle')}
          aria-label={ui('morrow.sidebar.archiveAria', { v1: title })}
          onClick={() => {
            onArchive(session.id);
          }}
        >
          {ui('morrow.sidebar.archive')}
        </button>
      )}
      {confirmingId === session.id ? (
        <>
          <button
            type="button"
            className="sb-session-delete is-confirming"
            title={ui('morrow.sidebar.deleteConfirmTitle')}
            onClick={() => {
              setConfirmingId(null);
              onDelete(session.id);
            }}
          >
            {ui('morrow.sidebar.deleteConfirm')}
          </button>
          <button
            type="button"
            className="sb-session-delete is-cancel"
            title={ui('morrow.sidebar.cancel')}
            onClick={() => {
              setConfirmingId(null);
            }}
          >
            {ui('morrow.sidebar.cancel')}
          </button>
        </>
      ) : (
        <button
          type="button"
          className="sb-session-delete"
          title={ui('morrow.sidebar.deleteTitle')}
          aria-label={ui('morrow.sidebar.deleteAria', { v1: title })}
          onClick={() => {
            setConfirmingId(session.id);
          }}
        >
          {ui('morrow.sidebar.delete')}
        </button>
      )}
    </li>
    );
  };

  // Narrow once for the portal: React callbacks run after render, so reading
  // `sessionMenu.session` inside them would lose the null check.
  const menuSession = sessionMenu?.session ?? null;
  const menuX = sessionMenu?.x ?? 0;
  const menuY = sessionMenu?.y ?? 0;
  return (
    <aside id="morrow-sidebar" className={['sidebar', open ? 'is-open' : ''].filter(Boolean).join(' ')} aria-label={ui('morrow.sidebar.aria')}>
      {onClose === undefined ? null : (
        <button
          type="button"
          className="sb-mobile-close"
          onClick={onClose}
          title={ui('morrow.sidebar.close')}
          aria-label={ui('morrow.sidebar.close')}
        >
          <CloseIcon size={15} />
        </button>
      )}
      <div className="sb-head">
        <span className="sb-head-title">{ui('morrow.sidebar.sessions')}</span>
        <button
          type="button"
          className="sb-new"
          onClick={createHere}
          title={activeFolder === '' ? ui('morrow.sidebar.new') : ui('morrow.sidebar.newHere')}
        >
          <PlusIcon />
          <span className="sb-new-label">{ui('morrow.sidebar.new')}</span>
        </button>
      </div>

      {/* Morrow 这里是「搜索或运行命令」按钮。H 一度并排画了两个控件：一个开
          命令面板的按钮、一个只筛标题的输入框。同一行、同一视觉、两件事，所以合成一个：
          左边图标按钮开面板（发现路径），中间输入框筛标题，右侧仍是 Ctrl K 的提示。
          Ctrl K 本身由外壳的 keydown 管，不依赖这里的焦点。 */}
      <div className="sb-search">
        <button
          type="button"
          className="sb-palette-trigger"
          onClick={onOpenPalette}
          title={ui('morrow.sidebar.palette')}
          aria-label={ui('morrow.sidebar.paletteAria')}
        >
          <SearchIcon />
        </button>
        <input
          ref={searchRef}
          className="sb-search-input"
          type="search"
          value={query}
          placeholder={ui('morrow.sidebar.searchPlaceholder')}
          aria-label={ui('morrow.sidebar.searchAria')}
          onChange={(event) => onQueryChange(event.target.value)}
        />
        <span className="sb-search-kbd mo-mono" aria-hidden="true">
          Ctrl K
        </span>
      </div>

      {hasFolders || onPickWorkspace !== undefined ? (
        <section className={['sb-workspaces', useWorkspaceTree ? 'is-tree' : ''].filter(Boolean).join(' ')} aria-label={ui('morrow.sidebar.workspaces')}>
          <div className="sb-workspaces-head">
            <span>{ui(sidebarGroupBy === 'flat' ? 'morrow.sidebar.sessions' : 'morrow.sidebar.workspaces')}</span>
            <div className="sb-workspaces-tools">
              <button
                type="button"
                className="sb-workspace-icon"
                aria-label={ui('morrow.sidebar.viewOptions')}
                title={ui('morrow.sidebar.viewOptions')}
                aria-haspopup="menu"
                onClick={openViewMenu}
              >
                <SlidersIcon size={13} />
              </button>              {onPickWorkspace === undefined ? null : (
                <button
                  type="button"
                  className="sb-workspace-icon sb-workspace-add"
                  onClick={() => void chooseFolder()}
                  disabled={workspacePicking}
                  title={workspacePicking ? ui('morrow.sidebar.workspacePicking') : ui('morrow.sidebar.openFolder')}
                  aria-label={ui('morrow.sidebar.openFolder')}
                >
                  <FolderPlusIcon size={14} />
                </button>
              )}
            </div>
          </div>
          {useWorkspaceTree ? (
            sidebarGroupBy === 'flat' ? (
              <div className="sb-workspace-tree is-flat">
                {visibleSessions.length === 0 ? (
                  <div className="sb-workspace-empty">
                    <p className="sb-workspace-empty-title">
                      {searching ? ui('morrow.sidebar.noMatches') : ui('morrow.sidebar.noWorkspace')}
                    </p>
                  </div>
                ) : (
                  <ul className="sb-session-list sb-workspace-sessions is-flat">
                    {[...visibleSessions]
                      .sort((a, b) => Number(pins.has(b.id)) - Number(pins.has(a.id)))
                      .filter((session) => !searching || session.title.toLowerCase().includes(query.trim().toLowerCase()))
                      .map((session) => renderSession(session, true))}
                  </ul>
                )}
              </div>
            ) : (
            <div className="sb-workspace-tree">
              {treeFolders.length === 0 ? (
                <div className="sb-workspace-empty">
                  <p className="sb-workspace-empty-title">
                    {searching ? ui('morrow.sidebar.noMatches') : ui('morrow.sidebar.noWorkspace')}
                  </p>
                  {searching || onPickWorkspace === undefined ? null : (
                    <button
                      type="button"
                      className="sb-empty-action"
                      onClick={() => void chooseFolder()}
                      disabled={workspacePicking}
                    >
                      <FolderIcon />
                      {workspacePicking ? ui('morrow.sidebar.workspacePicking') : ui('morrow.sidebar.openFolder')}
                    </button>
                  )}
                </div>
              ) : (
                treeFolders.map((folder) => {
                  const current = folder.path === activeFolder;
                  const expanded = searching || !collapsedFolders.has(folder.path);
                  return (
                    <section
                      key={folder.path === '' ? ':unfiled' : folder.path}
                      className={['sb-workspace-group', folder.count === 0 ? 'is-empty' : ''].filter(Boolean).join(' ')}
                      data-workspace={folder.path}
                    >
                      <div
                        className={['sb-workspace', current ? 'is-active' : ''].filter(Boolean).join(' ')}
                        onContextMenu={(event) => {
                          if (folder.path === '') return;
                          openWorkspaceMenu(event, folder.path, folder.label);
                        }}
                      >
                        <button
                          type="button"
                          className="sb-workspace-main"
                          title={folder.path === '' ? folder.label : folder.path}
                          aria-current={current ? 'true' : undefined}
                          aria-expanded={expanded}
                          onClick={() => toggleFolder(folder.path)}
                        >
                          <span className={['sb-workspace-caret', expanded ? 'is-open' : ''].filter(Boolean).join(' ')} aria-hidden="true">
                            <ChevronDownIcon />
                          </span>
                          <FolderIcon />
                          <span className="sb-workspace-text">
                            <span className="sb-workspace-name mo-truncate">{folder.label}</span>
                            <span className="sb-workspace-count">
                              {ui(folder.count === 1 ? 'morrow.sidebar.sessionCount.one' : 'morrow.sidebar.sessionCount.many', { v1: String(folder.count) })}
                            </span>
                          </span>
                        </button>
                        {folder.path !== '' && onNewSessionIn !== undefined ? (
                          <button
                            type="button"
                            className="sb-workspace-new"
                            title={ui('morrow.sidebar.newHere')}
                            aria-label={ui('morrow.sidebar.newInAria', { v1: folder.label })}
                            onClick={() => onNewSessionIn(folder.path)}
                          >
                            <PlusIcon />
                          </button>
                        ) : null}
                        {folder.path !== '' ? (
                          <button
                            type="button"
                            className="sb-workspace-more"
                            title={ui('morrow.sidebar.workspaceActions')}
                            aria-label={ui('morrow.sidebar.workspaceActionsAria', { v1: folder.label })}
                            aria-haspopup="menu"
                            onClick={(event) => {
                              const rect = event.currentTarget.getBoundingClientRect();
                              openWorkspaceMenuAt(rect.right - 8, rect.bottom + 4, folder.path, folder.label);
                            }}
                          >
                            ⋯
                          </button>
                        ) : null}
                        {folder.path !== '' && folder.count === 0 && onRemoveWorkspace !== undefined ? (
                          <button
                            type="button"
                            className="sb-workspace-remove"
                            title={ui('morrow.sidebar.removeWorkspace')}
                            aria-label={ui('morrow.sidebar.removeWorkspaceAria', { v1: folder.label })}
                            onClick={() => beginWorkspaceDialog('remove', folder.path, folder.label)}
                          >
                            <CloseIcon size={11} />
                          </button>
                        ) : null}
                      </div>
                      {expanded ? (
                        folder.sessions.length === 0 ? (
                          <p className="sb-workspace-empty-row">{ui('morrow.sidebar.emptyFolder')}</p>
                        ) : (
                          <>
                            <ul className="sb-session-list sb-workspace-sessions">
                              {folder.sessions.map((session) => renderSession(session, true))}
                            </ul>
                            {folder.hiddenCount > 0 ? (
                              <button
                                type="button"
                                className="sb-workspace-more-row"
                                onClick={() => showMore(folder.path, folder.total, folder.hiddenCount)}
                              >
                                {ui('morrow.sidebar.showMore', { v1: String(folder.hiddenCount) })}
                              </button>
                            ) : null}
                            {folder.canCollapse ? (
                              <button
                                type="button"
                                className="sb-workspace-more-row is-collapse"
                                onClick={() => showLess(folder.path)}
                              >
                                {ui('morrow.sidebar.showLess')}
                              </button>
                            ) : null}
                          </>
                        )
                      ) : null}
                    </section>
                  );
                })
              )}
            </div>
            )
          ) : null}
          {workspaceError === null || workspaceError === '' ? null : (
            <p className="sb-workspace-error" role="alert">{workspaceError}</p>
          )}
        </section>
      ) : null}

      {onOpenBoards === undefined ? null : (
        <button
          type="button"
          className="sb-projects"
          onClick={onOpenBoards}
          title={ui('morrow.sidebar.teamsTitle')}
        >
          <FolderIcon />
          <span className="sb-projects-label">{ui('morrow.sidebar.teams')}</span>
          <span className="sb-projects-hint mo-mono" aria-hidden="true">
            {countHint(boardCount, 'morrow.sidebar.teams.one', 'morrow.sidebar.teams.many', 'morrow.sidebar.teams.none')}
          </span>
        </button>
      )}

      {onOpenPresents === undefined ? null : (
        <button
          type="button"
          className="sb-projects"
          onClick={onOpenPresents}
          title={ui('morrow.sidebar.presentsTitle')}
        >
          <FolderIcon />
          <span className="sb-projects-label">{ui('morrow.sidebar.presents')}</span>
          <span className="sb-projects-hint mo-mono" aria-hidden="true">
            {countHint(presentCount, 'morrow.sidebar.presents.one', 'morrow.sidebar.presents.many', 'morrow.sidebar.presents.none')}
          </span>
        </button>
      )}

      {onOpenSchedules === undefined ? null : (
        <button
          type="button"
          className="sb-projects"
          onClick={onOpenSchedules}
          title={ui('morrow.sidebar.schedulesTitle')}
        >
          <FolderIcon />
          <span className="sb-projects-label">{ui('morrow.sidebar.schedules')}</span>
          <span className="sb-projects-hint mo-mono" aria-hidden="true">
            {countHint(scheduleCount, 'morrow.sidebar.schedules.one', 'morrow.sidebar.schedules.many', 'morrow.sidebar.schedules.none')}
          </span>
        </button>
      )}

      {useWorkspaceTree ? null : (
      <nav className="sb-nav" aria-label={ui('morrow.sidebar.nav')}>
        {groups.length === 0 ? (
          <div className="sb-empty">
            <p className="sb-empty-title">
              {hasFolders ? ui('morrow.sidebar.emptyFolder') : ui('morrow.sidebar.emptyTitle')}
            </p>
            <p className="sb-empty-hint">
              {hasFolders ? ui('morrow.sidebar.emptyFolderHint') : ui('morrow.sidebar.emptyHint')}
            </p>
            {hasFolders && activeFolder !== '' && onNewSessionIn !== undefined ? (
              <button
                type="button"
                className="sb-empty-action"
                onClick={() => onNewSessionIn(activeFolder)}
              >
                <PlusIcon />
                {ui('morrow.sidebar.newHere')}
              </button>
            ) : null}
          </div>
        ) : (
          groups.map((group) => (
            <section key={group.label} className="sb-group" aria-label={ui('morrow.sidebar.groupAria', { v1: groupLabel(group.label) })}>
              <h2 className="sb-group-head">
                {groupLabel(group.label)}
              </h2>
              <ul className="sb-session-list">
                {group.items.map((session) => (
                  <li
                    key={session.id}
                    data-session-id={session.id}
                    onContextMenu={(event) => {
                      openSessionMenu(event, session);
                    }}
                    className={[
                      'sb-session',
                      session.id === model.activeSessionId ? 'is-active' : '',
                      session.archived === true ? 'is-archived' : '',
                    ]
                      .filter(Boolean)
                      .join(' ')}
                  >
                    {editingId === session.id ? (
                      <input
                        ref={inputRef}
                        className="sb-session-input"
                        value={draft}
                        aria-label={ui('morrow.sidebar.renameAria', { v1: session.title })}
                        maxLength={80}
                        onChange={(event) => {
                          setDraft(event.target.value);
                        }}
                        onBlur={() => {
                          commitRename(session.id, session.title);
                        }}
                        onKeyDown={(event) => {
                          if (event.key === 'Enter') {
                            event.preventDefault();
                            commitRename(session.id, session.title);
                          } else if (event.key === 'Escape') {
                            event.preventDefault();
                            // Escape 只结束编辑：不发请求，名字保持原样。
                            setEditingId(null);
                          }
                        }}
                      />
                    ) : (
                    <button
                      type="button"
                      className="sb-session-main"
                      aria-current={session.id === model.activeSessionId ? 'true' : undefined}
                      title={session.title + ui('morrow.sidebar.renameHint')}
                      onClick={() => {
                        onOpenSession(session.id);
                      }}
                      onDoubleClick={() => {
                        // 占位词不是用户起的名字：重命名从空串开始。
                        beginRename(session.id, session.untitled === true ? '' : session.title);
                      }}
                    >
                      <span className="sb-session-title mo-truncate">{session.title}</span>
                      {session.attention === true ? (
                        <span className="sb-session-flag is-attention" aria-label={ui('morrow.sidebar.attention')} />
                      ) : session.running === true ? (
                        <span className="sb-session-flag is-running" aria-label={ui('morrow.sidebar.running')} />
                      ) : null}
                      {session.meta !== undefined ? (
                        <span className="sb-session-time mo-mono">{metaLabel(session.meta)}</span>
                      ) : null}
                    </button>
                    )}
                    {session.archived === true ? (
                      // 已归档：给一个不可点的标记，而不是再画一个能点的按钮
                      // ——那个按钮点了也不会有任何变化。
                      <span className="sb-session-archived mo-mono" title={ui('morrow.sidebar.archivedTitle')}>
                        {ui('morrow.sidebar.archived')}
                      </span>
                    ) : (
                      <button
                        type="button"
                        className="sb-session-archive"
                        title={ui('morrow.sidebar.archiveTitle')}
                        aria-label={ui('morrow.sidebar.archiveAria', { v1: session.title })}
                        onClick={() => {
                          onArchive(session.id);
                        }}
                      >
                        {ui('morrow.sidebar.archive')}
                      </button>
                    )}
                    {confirmingId === session.id ? (
                      <>
                        <button
                          type="button"
                          className="sb-session-delete is-confirming"
                          title={ui('morrow.sidebar.deleteConfirmTitle')}
                          onClick={() => {
                            setConfirmingId(null);
                            onDelete(session.id);
                          }}
                        >
                          {ui('morrow.sidebar.deleteConfirm')}
                        </button>
                        <button
                          type="button"
                          className="sb-session-delete is-cancel"
                          title={ui('morrow.sidebar.cancel')}
                          onClick={() => {
                            setConfirmingId(null);
                          }}
                        >
                          {ui('morrow.sidebar.cancel')}
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        className="sb-session-delete"
                        title={ui('morrow.sidebar.deleteTitle')}
                        aria-label={ui('morrow.sidebar.deleteAria', { v1: session.title })}
                        onClick={() => {
                          setConfirmingId(session.id);
                        }}
                      >
                        {ui('morrow.sidebar.delete')}
                      </button>
                    )}
                  </li>
                ))}
              </ul>
            </section>
          ))
        )}
      </nav>
      )}

      <footer className="sb-foot">
        <button type="button" className="sb-foot-row" onClick={onOpenSettings} title={ui('morrow.sidebar.settings')}>
          <span className="sb-foot-icon" aria-hidden="true">
            <svg width="15" height="15" viewBox="0 0 18 18" fill="none">
              <circle cx="5" cy="4.8" r="1.7" stroke="currentColor" strokeWidth="1.4" />
              <circle cx="13" cy="4.8" r="1.7" stroke="currentColor" strokeWidth="1.4" />
              <circle cx="9" cy="13.4" r="1.7" stroke="currentColor" strokeWidth="1.4" />
              <path d="M5 6.5v1.2c0 1.4 1.1 2.5 2.5 2.5h3M13 6.5v1.2c0 1.4-1.1 2.5-2.5 2.5H9" stroke="currentColor" strokeWidth="1.4" />
            </svg>
          </span>
          <span className="sb-foot-info">
            <b>{workspaceName(workspace ?? model.workspace ?? '') || ui('morrow.sidebar.settings')}</b>
            <span>{model.status === 'live' ? '已连接 · 实时同步' : ui('morrow.sidebar.disconnected')}</span>
          </span>
          <span className={['sb-conn-dot', model.status === 'live' ? 'is-on' : 'is-off'].join(' ')} aria-hidden="true" />
        </button>
      </footer>
      {menuSession === null
        ? null
        : createPortal(
            <div
              ref={menuRef}
              className="sb-ctx"
              role="menu"
              aria-label={ui('morrow.sidebar.menu.aria', { v1: menuSession.title })}
              style={{ left: menuX, top: menuY }}
              onPointerDown={(event) => {
                event.stopPropagation();
              }}
              onContextMenu={(event) => {
                event.preventDefault();
              }}
            >
              {onTogglePin === undefined ? null : (
                <button
                  type="button"
                  role="menuitem"
                  className="sb-ctx-item"
                  onClick={() => {
                    setSessionMenu(null);
                    onTogglePin(menuSession.id);
                  }}
                >
                  {pins.has(menuSession.id) ? ui('morrow.sidebar.menu.unpin') : ui('morrow.sidebar.menu.pin')}
                </button>
              )}
              <button
                type="button"
                role="menuitem"
                autoFocus
                className="sb-ctx-item"
                onClick={() => {
                  setSessionMenu(null);
                  onOpenSession(menuSession.id);
                }}
              >
                {ui('morrow.sidebar.menu.open')}
              </button>
              <button
                type="button"
                role="menuitem"
                className="sb-ctx-item"
                onClick={() => {
                  setSessionMenu(null);
                  beginRename(menuSession.id, menuSession.untitled === true ? '' : menuSession.title);
                }}
              >
                {ui('morrow.sidebar.menu.rename')}
              </button>
              {menuSession.archived === true ? (
                <button type="button" role="menuitem" className="sb-ctx-item" disabled>
                  {ui('morrow.sidebar.archived')}
                </button>
              ) : (
                <button
                  type="button"
                  role="menuitem"
                  className="sb-ctx-item"
                  onClick={() => {
                    setSessionMenu(null);
                    onArchive(menuSession.id);
                  }}
                >
                  {ui('morrow.sidebar.menu.archive')}
                </button>
              )}
              {(menuSession.workspace ?? '').trim() === '' ? null : (
                <button
                  type="button"
                  role="menuitem"
                  className="sb-ctx-item"
                  onClick={() => {
                    void copyWorkspace(menuSession.workspace ?? '');
                  }}
                >
                  {menuCopied ? ui('morrow.host.copied') : ui('morrow.sidebar.menu.copyPath')}
                </button>
              )}
              <button
                type="button"
                role="menuitem"
                className="sb-ctx-item"
                onClick={() => {
                  setSessionMenu(null);
                  void navigator.clipboard.writeText(menuSession.id).catch(() => undefined);
                }}
              >
                {ui('morrow.sidebar.menu.copyId')}
              </button>
              <span className="sb-ctx-rule" aria-hidden="true" />
              <button
                type="button"
                role="menuitem"
                className="sb-ctx-item is-danger"
                onClick={() => {
                  setSessionMenu(null);
                  setConfirmingId(menuSession.id);
                }}
              >
                {ui('morrow.sidebar.menu.delete')}
              </button>
            </div>,
            menuHost(),
          )}
      {viewMenu === null
        ? null
        : createPortal(
            <div
              ref={viewMenuRef}
              className="sb-ctx sb-view-menu"
              role="menu"
              aria-label={ui('morrow.sidebar.viewOptions')}
              style={{ left: viewMenu.x, top: viewMenu.y }}
              onPointerDown={(event) => {
                event.stopPropagation();
              }}
            >
              <span className="sb-ctx-label">{ui('morrow.sidebar.groupBy')}</span>
              <button
                type="button"
                role="menuitemradio"
                aria-checked={sidebarGroupBy === 'workspace'}
                className={['sb-ctx-item', sidebarGroupBy === 'workspace' ? 'is-checked' : ''].filter(Boolean).join(' ')}
                onClick={() => {
                  onSidebarGroupBy?.('workspace');
                  setViewMenu(null);
                }}
              >
                {ui('morrow.sidebar.groupBy.workspace')}
              </button>
              <button
                type="button"
                role="menuitemradio"
                aria-checked={sidebarGroupBy === 'flat'}
                className={['sb-ctx-item', sidebarGroupBy === 'flat' ? 'is-checked' : ''].filter(Boolean).join(' ')}
                onClick={() => {
                  onSidebarGroupBy?.('flat');
                  setViewMenu(null);
                }}
              >
                {ui('morrow.sidebar.groupBy.flat')}
              </button>
              <span className="sb-ctx-rule" aria-hidden="true" />
              <span className="sb-ctx-label">{ui('morrow.sidebar.archiveFilter')}</span>
              {([
                ['hide', 'morrow.sidebar.archiveFilter.hide'],
                ['show', 'morrow.sidebar.archiveFilter.show'],
                ['only', 'morrow.sidebar.archiveFilter.only'],
              ] as const).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  role="menuitemradio"
                  aria-checked={sidebarArchived === mode}
                  className={['sb-ctx-item', sidebarArchived === mode ? 'is-checked' : ''].filter(Boolean).join(' ')}
                  onClick={() => {
                    onSidebarArchived?.(mode);
                    setViewMenu(null);
                  }}
                >
                  {ui(label)}
                </button>
              ))}
            </div>,
            menuHost(),
          )}
      {workspaceMenu === null
        ? null
        : createPortal(
            <div
              ref={workspaceMenuRef}
              className="sb-ctx"
              role="menu"
              aria-label={ui('morrow.sidebar.workspaceActionsAria', { v1: workspaceMenu.label })}
              style={{ left: workspaceMenu.x, top: workspaceMenu.y }}
              onPointerDown={(event) => {
                event.stopPropagation();
              }}
              onContextMenu={(event) => {
                event.preventDefault();
              }}
            >
              {workspaceMenu.path === '' || onNewSessionIn === undefined ? null : (
                <button
                  type="button"
                  role="menuitem"
                  className="sb-ctx-item"
                  onClick={() => {
                    const path = workspaceMenu.path;
                    setWorkspaceMenu(null);
                    onNewSessionIn(path);
                  }}
                >
                  {ui('morrow.sidebar.newHere')}
                </button>
              )}
              <button
                type="button"
                role="menuitem"
                className="sb-ctx-item"
                onClick={() => beginWorkspaceDialog('rename', workspaceMenu.path, workspaceMenu.label)}
              >
                {ui('morrow.sidebar.menu.renameWorkspace')}
              </button>
              <button
                type="button"
                role="menuitem"
                className="sb-ctx-item"
                onClick={() => {
                  const path = workspaceMenu.path;
                  setWorkspaceMenu(null);
                  void navigator.clipboard.writeText(path).catch(() => undefined);
                }}
              >
                {ui('morrow.sidebar.menu.copyPath')}
              </button>
              <span className="sb-ctx-rule" aria-hidden="true" />
              <button
                type="button"
                role="menuitem"
                className="sb-ctx-item is-danger"
                onClick={() => beginWorkspaceDialog('remove', workspaceMenu.path, workspaceMenu.label)}
              >
                {ui('morrow.sidebar.menu.removeWorkspace')}
              </button>
            </div>,
            menuHost(),
          )}
      {workspaceDialog === null
        ? null
        : createPortal(
            <div
              className="sb-dialog-backdrop"
              role="presentation"
              onPointerDown={(event) => {
                if (event.target === event.currentTarget) setWorkspaceDialog(null);
              }}
            >
              <div
                className="sb-dialog"
                role="dialog"
                aria-modal="true"
                aria-label={ui(
                  workspaceDialog.kind === 'rename'
                    ? 'morrow.sidebar.dialog.renameWorkspace'
                    : 'morrow.sidebar.dialog.removeWorkspace',
                )}
                onKeyDown={(event) => {
                  if (event.key === 'Escape') setWorkspaceDialog(null);
                  if (event.key === 'Enter' && workspaceDialog.kind === 'rename') {
                    event.preventDefault();
                    commitWorkspaceDialog();
                  }
                }}
              >
                <h2 className="sb-dialog-title">
                  {ui(
                    workspaceDialog.kind === 'rename'
                      ? 'morrow.sidebar.dialog.renameWorkspace'
                      : 'morrow.sidebar.dialog.removeWorkspace',
                  )}
                </h2>
                {workspaceDialog.kind === 'rename' ? (
                  <label className="sb-dialog-field">
                    <span>{ui('morrow.sidebar.dialog.workspaceName')}</span>
                    <input
                      autoFocus
                      value={workspaceDialog.draft}
                      maxLength={80}
                      onChange={(event) => {
                        setWorkspaceDialog((current) =>
                          current === null ? current : { ...current, draft: event.target.value },
                        );
                      }}
                    />
                  </label>
                ) : (
                  <p className="sb-dialog-body">{ui('morrow.sidebar.dialog.removeWorkspaceBody', { v1: workspaceDialog.label })}</p>
                )}
                <div className="sb-dialog-actions">
                  <button type="button" className="sb-dialog-button" onClick={() => setWorkspaceDialog(null)}>
                    {ui('morrow.sidebar.cancel')}
                  </button>
                  <button
                    type="button"
                    className={['sb-dialog-button', workspaceDialog.kind === 'remove' ? 'is-danger' : 'is-primary'].join(' ')}
                    onClick={commitWorkspaceDialog}
                  >
                    {ui(workspaceDialog.kind === 'rename' ? 'morrow.sidebar.dialog.save' : 'morrow.sidebar.dialog.remove')}
                  </button>
                </div>
              </div>
            </div>,
            menuHost(),
          )}
    </aside>
  );
}
