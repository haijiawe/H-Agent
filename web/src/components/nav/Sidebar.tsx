// Left navigation column: brand, new-session action, task controls, sessions
// grouped by workspace, a pinned settings control and the version.
//
// Shape borrowed from @deepseek-ai/dsh-client-ui-sidebar 0.2.2-rc.5
// (src/client/SidebarRoot.tsx, MIT, Copyright (c) 2025 DeepSeek): a column that
// collapses to a 56px icon rail where each wide-only control becomes one icon
// with the same label as its tooltip, and a foot-pinned settings row. Only the
// geometry is borrowed — the plugin runtime, panel registry and brand assets
// (fonts, whale mark, DSH name/badge) are not.
//
// This component is presentation only: every fact arrives as a prop and every
// action leaves as a callback. It fetches nothing, so a test can drive every
// state without a server. Search, filter, pinning and selection are view state;
// the App owns the session list and the archive/delete writes.
import { useEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { createPortal } from 'react-dom';
import type { SessionSummary } from '../../api/core/protocol';
import { StatusAwaitingApproval } from '../../api/core/protocol';
import { formatRelative, formatStamp, shortWorkspace, workspaceName } from './format';
import '../../styles/shell/nav.css';
import { t as ui } from '../../i18n';
import { PluginSlot } from '../../plugins/runtime';

export type SidebarFilter = 'all' | 'waiting' | 'pinned' | 'archived';

export interface SidebarProps {
  collapsed: boolean;
  sessions: SessionSummary[];
  activeId: string | null;
  loading: boolean;
  error: string | null;
  onOpen: (id: string) => void;
  onNew: () => void;
  /** Start the next conversation in one folder, not in the global chip. */
  onNewInWorkspace?: (workspace: string) => void;
  onSettings: () => void;
  onRetry: () => void;
  version: string;
  /**
   * Collapse/expand the column. Optional so a caller that owns the flag some
   * other way can omit it, but the App passes it: below the auto-collapse line
   * the rail is the default, and without a visible button a mouse-only reader
   * could never get the navigation back (Mod+B is not discoverable).
   */
  onToggleCollapsed?: () => void;
  /** Pinned session ids. Optional: a caller without persistent pins shows none. */
  pins?: ReadonlySet<string>;
  onTogglePin?: (id: string) => void;
  /** Archive one session. The row stays in the list; the archive flag moves. */
  onArchive?: (id: string) => void;
  /** Delete the session log. The App confirms before calling this. */
  onDelete?: (id: string) => void;
  /** One write for a batch, so a selection does not fire N independent reloads. */
  onArchiveMany?: (ids: string[]) => void;
  hasMore?: boolean;
  loadingMore?: boolean;
  onLoadMore?: () => void;
  /**
   * The folder the next conversation runs in. The column lists conversations
   * grouped by folder, so the folder a new one will use belongs here, above the
   * list — not inside the new-session form.
   */
  workspace?: string;
  /** Opens the platform folder chooser. Absent means this column shows no chip. */
  onPickWorkspace?: () => void;
  /** True while a native dialog is on screen; the chip is not clickable then. */
  workspacePicking?: boolean;
  /** Why the chooser failed, shown under the chip and never swallowed. */
  workspaceError?: string | null;
  /** Folders this workspace has seen, offered as one-click chips. */
  workspaces?: string[];
  onChooseWorkspace?: (path: string) => void;
}

interface Group {
  workspace: string;
  sessions: SessionSummary[];
}

/** Whether a session is archived. Absent means live, which is the old wire. */
function archivedOf(session: SessionSummary): boolean {
  return session.archived === true;
}

/**
 * A workspace's grouping identity.
 *
 * Windows hands out the same directory in more than one spelling: `\\?\E:\x`
 * is the long-path form of `E:\x`, and `/` and `\` are interchangeable. Grouping
 * on the raw string splits one project into two identical headers. The key
 * normalizes those spellings; the header still carries a human-readable path.
 */
function workspaceKey(workspace: string): string {
  let path = workspace.trim();
  if (path.startsWith('\\\\?\\UNC\\')) path = `\\\\${path.slice(8)}`;
  else if (path.startsWith('\\\\?\\')) path = path.slice(4);
  path = path.replace(/[\\/]+/g, '/').replace(/\/$/, '');
  // Drive-letter paths are case-insensitive on Windows; POSIX paths are not.
  return /^[A-Za-z]:\//.test(path) ? path.toLowerCase() : path;
}

/** The path shown in the group's tooltip, without the long-path prefix. */
function workspaceTitle(workspace: string): string {
  const path = workspace.trim();
  if (path.startsWith('\\\\?\\UNC\\')) return `\\\\${path.slice(8)}`;
  if (path.startsWith('\\\\?\\')) return path.slice(4);
  return path;
}

/**
 * groupSessions splits the list per workspace (most recently touched workspace
 * first) and lifts every session that waits for an approval to the very top.
 *
 * "Top" means the top of the whole column, not of its group: an approval is the
 * one thing in this column that blocks on the person reading it, and a group
 * header can be scrolled off-screen. The order inside each bucket is preserved
 * (the server already sorts by updatedAt), so paging stays stable. Pinned rows
 * move to the front of whichever bucket they belong to.
 */
export function groupSessions(
  sessions: SessionSummary[],
  pins: ReadonlySet<string> = new Set(),
): { waiting: SessionSummary[]; groups: Group[] } {
  const byPin = (left: SessionSummary, right: SessionSummary): number =>
    Number(pins.has(right.id)) - Number(pins.has(left.id));
  const waiting = sessions.filter((session) => session.status === StatusAwaitingApproval).sort(byPin);
  const rest = sessions.filter((session) => session.status !== StatusAwaitingApproval);
  const byWorkspace = new Map<string, Group>();
  for (const session of rest) {
    const key = workspaceKey(session.workspace);
    const group = byWorkspace.get(key);
    if (group === undefined) {
      byWorkspace.set(key, { workspace: workspaceTitle(session.workspace), sessions: [session] });
    } else {
      group.sessions.push(session);
    }
  }
  for (const group of byWorkspace.values()) group.sessions.sort(byPin);
  const groups = [...byWorkspace.values()];
  return { waiting, groups };
}

/** The status dot's tone: a waiting row is the only one allowed to shout. */
function statusTone(status: string): 'wait' | 'busy' | 'good' | 'muted' {
  if (status === StatusAwaitingApproval) return 'wait';
  if (status === 'running') return 'busy';
  if (status === 'idle') return 'good';
  // ended / aborted / anything a newer server adds: the dot still means
  // "not live", and an unknown status is never rendered as an error.
  return 'muted';
}

function statusWord(status: string): string {
  if (status === StatusAwaitingApproval) return ui('dyn.1d4631e011');
  if (status === 'running') return ui('status.running');
  if (status === 'idle') return ui('status.idle');
  if (status === 'ended') return ui('status.ended');
  if (status === 'aborted') return ui('status.aborted');
  return status;
}

function searchable(session: SessionSummary): string {
  return [session.title ?? '', session.workspace, session.model ?? '', session.id].join('\n').toLowerCase();
}

/** One line of the session context menu. */
interface SessionMenuItem {
  label: string;
  danger?: boolean;
  onSelect: () => void;
}

/** Where a context menu was asked for, in viewport coordinates. */
interface SessionMenuState {
  label: string;
  x: number;
  y: number;
  items: SessionMenuItem[];
}

const MENU_WIDTH = 168;
const MENU_ROW = 32;

/**
 * The session menu the row actions could not offer on a phone.
 *
 * Below the auto-collapse line the column is a 56px rail: the pin/archive/delete
 * buttons are not even rendered there (`!collapsed &&` in the row), and a touch
 * screen has no hover to reveal them anyway. A right-click (or a long press)
 * on the row is the one gesture that works in both states, so it carries the
 * same three actions. Placement is clamped to the viewport: on a phone the row
 * sits near the bottom edge and a naive `top: y` would open the menu off-screen.
 */
function SessionMenu({ state, onClose }: { state: SessionMenuState; onClose: () => void }): ReactElement {
  const ref = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const node = ref.current;
    node?.querySelector('button')?.focus();
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') {
        event.preventDefault();
        onClose();
      }
    };
    const onPointer = (event: Event): void => {
      if (node !== null && event.target instanceof Node && !node.contains(event.target)) onClose();
    };
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('pointerdown', onPointer, true);
    window.addEventListener('resize', onClose);
    document.addEventListener('scroll', onClose, true);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('pointerdown', onPointer, true);
      window.removeEventListener('resize', onClose);
      document.removeEventListener('scroll', onClose, true);
    };
  }, [onClose]);

  const height = state.items.length * MENU_ROW + 12;
  const left = Math.max(8, Math.min(state.x, window.innerWidth - MENU_WIDTH - 8));
  const top = Math.max(8, Math.min(state.y, window.innerHeight - height - 8));
  return createPortal(
    <div
      ref={ref}
      className="nav-session-menu"
      role="menu"
      aria-label={state.label}
      data-testid="session-menu"
      style={{ left, top, width: MENU_WIDTH }}
    >
      {state.items.map((item) => (
        <button
          key={item.label}
          type="button"
          role="menuitem"
          className={`nav-session-menu-item${item.danger === true ? ' nav-session-menu-item-danger' : ''}`}
          onClick={() => {
            item.onSelect();
            onClose();
          }}
        >
          {item.label}
        </button>
      ))}
    </div>,
    document.body,
  );
}

export function Sidebar(props: SidebarProps) {
  const { collapsed, sessions, activeId, loading, error, version } = props;
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<SidebarFilter>('all');
  const [selecting, setSelecting] = useState(false);
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [menu, setMenu] = useState<SessionMenuState | null>(null);
  // 长按只对触屏有意义：同一个 ref 记着计时器，并标记「这次已经开过菜单」。
  const press = useRef<{ timer: number; fired: boolean } | null>(null);
  const pins = props.pins ?? new Set<string>();
  const needle = query.trim().toLowerCase();

  const visible = useMemo(() => {
    const matched = needle === '' ? sessions : sessions.filter((session) => searchable(session).includes(needle));
    if (filter === 'archived') return matched.filter(archivedOf);
    const live = matched.filter((session) => !archivedOf(session));
    if (filter === 'waiting') return live.filter((session) => session.status === StatusAwaitingApproval);
    if (filter === 'pinned') return live.filter((session) => pins.has(session.id));
    return live;
  }, [sessions, needle, filter, pins]);

  const { waiting, groups } = useMemo(() => groupSessions(visible, pins), [visible, pins]);
  const empty = sessions.length === 0;
  const filteredEmpty = !empty && visible.length === 0;
  const archivedCount = sessions.filter(archivedOf).length;

  const toggleSelected = (id: string): void => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const toggleAllVisible = (): void => {
    setSelected((current) => {
      const all = visible.every((session) => current.has(session.id));
      if (all) {
        const next = new Set(current);
        for (const session of visible) next.delete(session.id);
        return next;
      }
      return new Set([...current, ...visible.map((session) => session.id)]);
    });
  };

  const archiveSelected = (): void => {
    const ids = [...selected];
    if (ids.length === 0) return;
    if (props.onArchiveMany !== undefined) props.onArchiveMany(ids);
    else for (const id of ids) props.onArchive?.(id);
    setSelected(new Set());
    setSelecting(false);
  };

  const renderRow = (session: SessionSummary): ReactElement => {
    const active = session.id === activeId;
    const pinned = pins.has(session.id);
    const archived = archivedOf(session);
    // 标题缺席时标题位写「未命名会话」，不把日志 id 抬到标题位置。二十条同名
    // 的「未命名会话」等于没有名字，所以右列从相对时间换成绝对时刻（12-10 17:52）：
    // 只报一次时间，且能分清是哪一天；有标题的行仍用相对时间。
    const hasTitle = (session.title ?? '').trim() !== '';
    const stamp = hasTitle ? '' : formatStamp(session.updatedAt);
    const label = hasTitle ? (session.title ?? '') : ui('dyn.16abc19987');
    // 右列给未命名的行让位：相对时间解决不了「哪一条」，绝对时刻才行。
    const when = hasTitle
      ? formatRelative(session.updatedAt)
      : stamp === ''
        ? formatRelative(session.updatedAt)
        : stamp;
    // 折叠成 56px 的图标轨道后，行里只剩状态点；标题本身也被 CSS 隐掉。此时
    // tooltip 若只给日志 id，十个会话看起来就是十个点。宽轨里标题会被省略号
    // 截断，同样需要完整标题。两种形态都把 label 放在第一行。
    const title = collapsed
      ? `${label}\n${when} · ${statusWord(session.status)}\n${session.id}`
      : `${label}\n${session.workspace === '' ? '' : shortWorkspace(session.workspace) + '\n'}${session.id}`;
    // 折叠轨道里这三个按钮根本不渲染（见下面 `!collapsed &&`），而触屏没有
    // hover 去揭晓它们。同一个菜单在两种形态都开，入口是右键或长按。
    const menuItems: SessionMenuItem[] = [];
    if (props.onTogglePin !== undefined) {
      menuItems.push({
        label: pinned ? ui('取消固定') : ui('固定'),
        onSelect: () => props.onTogglePin?.(session.id),
      });
    }
    if (props.onArchive !== undefined && !archived) {
      menuItems.push({ label: ui('归档'), onSelect: () => props.onArchive?.(session.id) });
    }
    if (props.onDelete !== undefined) {
      menuItems.push({ label: ui('删除'), danger: true, onSelect: () => props.onDelete?.(session.id) });
    }
    const openMenu = (x: number, y: number): void => {
      if (menuItems.length === 0) return;
      setMenu({ label, x, y, items: menuItems });
    };
    const cancelPress = (): void => {
      const pending = press.current;
      if (pending === null) return;
      window.clearTimeout(pending.timer);
      if (!pending.fired) press.current = null;
    };
    return (
      <li className={`nav-session-row${pinned ? ' nav-session-row-pinned' : ''}`} key={session.id}>
        {selecting && (
          <input
            type="checkbox"
            className="nav-select"
            aria-label={ui('选择会话 {title}', { title: label })}
            checked={selected.has(session.id)}
            onChange={() => toggleSelected(session.id)}
          />
        )}
        <button
          type="button"
          className={`nav-session${active ? ' nav-session-active' : ''}`}
          data-session-id={session.id}
          aria-current={active ? 'page' : undefined}
          title={title}
          onClick={() => {
            // 长按已经开过菜单：手指抬起时浏览器还会补一次 click，别让它顺带打开会话。
            const pending = press.current;
            if (pending !== null && pending.fired) {
              press.current = null;
              return;
            }
            props.onOpen(session.id);
          }}
          onContextMenu={(event) => {
            if (menuItems.length === 0) return;
            event.preventDefault();
            openMenu(event.clientX, event.clientY);
          }}
          onPointerDown={(event) => {
            if (event.pointerType !== 'touch' || menuItems.length === 0) return;
            const { clientX, clientY } = event;
            const timer = window.setTimeout(() => {
              const pending = press.current;
              if (pending !== null) pending.fired = true;
              openMenu(clientX, clientY);
            }, 480);
            press.current = { timer, fired: false };
          }}
          onPointerUp={cancelPress}
          onPointerCancel={cancelPress}
          onPointerLeave={cancelPress}
        >
          <span className={`nav-dot nav-dot-${statusTone(session.status)}`} aria-hidden="true" />
          <span className={`nav-session-title${hasTitle ? '' : ' nav-session-untitled'}`}>{label}</span>
          {pinned && (
            <span className="nav-pin" aria-label={ui('已固定')} title={ui('已固定')}>
              ★
            </span>
          )}
          {archived && <span className="nav-archived">{ui('已归档')}</span>}
          <span className="nav-session-time">{when}</span>
          {collapsed && <span className="nav-sr">{statusWord(session.status)}</span>}
        </button>
        {collapsed && menuItems.length > 0 && (
          // 轨道只有 56px，行里连标题都没有；右键与长按之外再给一个常显的入口，
          // 否则十行会话在屏幕上就是十个点，没人会想到去右键。
          <button
            type="button"
            className="nav-rail-more"
            data-testid="rail-more"
            aria-haspopup="menu"
            aria-label={`${ui('会话操作')}：${label}`}
            title={ui('会话操作')}
            onClick={(event) => {
              event.stopPropagation();
              const rect = event.currentTarget.getBoundingClientRect();
              openMenu(rect.right + 4, rect.bottom + 4);
            }}
          >
            ⋯
          </button>
        )}
        {!collapsed && (
          <span className="nav-row-actions">
            {props.onTogglePin !== undefined && (
              <button
                type="button"
                className={`nav-row-action${pinned ? ' nav-row-action-on' : ''}`}
                aria-label={pinned ? ui('取消固定 {title}', { title: label }) : ui('固定 {title}', { title: label })}
                title={pinned ? ui('取消固定') : ui('固定到顶部')}
                onClick={() => props.onTogglePin?.(session.id)}
              >
                ★
              </button>
            )}
            {props.onArchive !== undefined && !archived && (
              <button
                type="button"
                className="nav-row-action"
                aria-label={ui('归档 {title}', { title: label })}
                title={ui('归档：不再开始新工作，但保留日志')}
                onClick={() => props.onArchive?.(session.id)}
              >
                ⌄
              </button>
            )}
            {props.onDelete !== undefined && (
              <button
                type="button"
                className="nav-row-action nav-row-action-danger"
                aria-label={ui('删除 {title}', { title: label })}
                title={ui('删除：移除会话日志，不能撤销')}
                onClick={() => props.onDelete?.(session.id)}
              >
                ×
              </button>
            )}
          </span>
        )}
      </li>
    );
  };

  return (
    <nav
      className={`nav${collapsed ? ' nav-collapsed' : ''}`}
      aria-label={ui('ui.3c21a680d8')}
      data-collapsed={collapsed ? 'true' : 'false'}
    >
      <div className="nav-brand" title="H-Agent">
        <span className="nav-brand-mark" aria-hidden="true">
          ae
        </span>
        <span className="nav-brand-lockup">
          <span className="nav-brand-text">H-Agent</span>
          <span className="nav-brand-sub">operator console</span>
        </span>
        {props.onToggleCollapsed !== undefined && (
          <button
            type="button"
            className="nav-toggle"
            data-testid="sidebar-toggle"
            aria-label={collapsed ? ui('ui.ef97660135') : ui('dyn.364ffce5a1')}
            aria-expanded={!collapsed}
            title={collapsed ? ui('ui.589a159954') : ui('dyn.405d8088bb')}
            onClick={props.onToggleCollapsed}
          >
            <span aria-hidden="true">{collapsed ? '»' : '«'}</span>
          </button>
        )}
      </div>

      <PluginSlot
        name="sidebar.top"
        props={{ collapsed, openSettings: props.onSettings }}
      />

      <div className="nav-actions">
        <button type="button" className="nav-action nav-new" title={ui('ui.b144069960')} onClick={props.onNew}>
          <span className="nav-glyph" aria-hidden="true">
            +
          </span>
          <span className="nav-action-text">{ui('ui.db44360cd0')}</span>
          <span className="nav-action-hint" aria-hidden="true">
            Alt+N
          </span>
        </button>
      </div>

      {props.onPickWorkspace !== undefined && (
        <div className="nav-workspace-block" data-testid="nav-workspace">
          <button
            type="button"
            className={`nav-workspace-switch${props.workspace === undefined || props.workspace === '' ? ' is-empty' : ''}`}
            data-testid="nav-workspace-pick"
            title={
              props.workspacePicking === true
                ? ui('正在等待系统文件夹对话框')
                : props.workspace === undefined || props.workspace === ''
                  ? ui('选择一个文件夹作为工作区')
                  : props.workspace
            }
            aria-label={
              props.workspace === undefined || props.workspace === ''
                ? ui('选择工作区文件夹')
                : ui('当前工作区 {v1}，点击更换', { v1: props.workspace })
            }
            aria-busy={props.workspacePicking === true || undefined}
            disabled={props.workspacePicking === true}
            onClick={props.onPickWorkspace}
          >
            <span className="nav-folder" aria-hidden="true" />
            <span className="nav-workspace-name">
              {props.workspacePicking === true
                ? ui('等待选择…')
                : props.workspace === undefined || props.workspace === ''
                  ? ui('选择文件夹')
                  : workspaceName(props.workspace) || props.workspace}
            </span>
            <span className="nav-workspace-chevron" aria-hidden="true">⌄</span>
          </button>
          {props.workspaceError !== undefined && props.workspaceError !== null && (
            <p className="nav-workspace-error" role="alert" title={props.workspaceError}>
              {props.workspaceError}
            </p>
          )}
          {/*
            The other folders this column already ran in. The current one is
            skipped: a chip that only repeats the chip above it is noise.
          */}
          {(props.workspaces ?? []).filter((path) => path !== props.workspace).length > 0 && (
            <div className="nav-workspace-recent" aria-label={ui('最近使用')}>
              {(props.workspaces ?? [])
                .filter((path) => path !== props.workspace)
                .slice(0, 3)
                .map((path) => (
                  <button
                    key={path}
                    type="button"
                    className="nav-workspace-recent-chip mono"
                    title={path}
                    aria-label={path}
                    data-testid="nav-workspace-recent"
                    onClick={() => props.onChooseWorkspace?.(path)}
                  >
                    {workspaceName(path) || path}
                  </button>
                ))}
            </div>
          )}
        </div>
      )}

      {!collapsed && (
        <div className="nav-taskbar">
          <label className="nav-search">
            <span className="nav-search-glyph" aria-hidden="true">
              ⌕
            </span>
            <input
              type="search"
              value={query}
              placeholder={ui('搜索标题、项目、模型或 id')}
              aria-label={ui('搜索会话')}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Escape' && query !== '') {
                  event.stopPropagation();
                  setQuery('');
                }
              }}
            />
          </label>
          <div className="nav-filters" role="group" aria-label={ui('筛选会话')}>
            {(
              [
                ['all', ui('全部')],
                ['waiting', ui('待批')],
                ['pinned', ui('固定')],
                ['archived', ui('归档')],
              ] as const
            ).map(([key, label]) => (
              <button
                key={key}
                type="button"
                className={`nav-filter${filter === key ? ' nav-filter-on' : ''}`}
                aria-pressed={filter === key}
                onClick={() => setFilter(key)}
              >
                {label}
                {key === 'waiting' && waiting.length > 0 ? <span className="nav-filter-count">{String(waiting.length)}</span> : null}
                {key === 'archived' && archivedCount > 0 ? <span className="nav-filter-count">{String(archivedCount)}</span> : null}
              </button>
            ))}
            <button
              type="button"
              className={`nav-filter nav-filter-select${selecting ? ' nav-filter-on' : ''}`}
              aria-pressed={selecting}
              title={ui('批量归档')}
              onClick={() => {
                setSelecting((current) => !current);
                setSelected(new Set());
              }}
            >
              {selecting ? ui('取消') : ui('选择')}
            </button>
          </div>
          {selecting && (
            <div className="nav-batch" role="group" aria-label={ui('批量操作')}>
              <button type="button" className="nav-batch-btn" onClick={toggleAllVisible}>
                {visible.length > 0 && visible.every((session) => selected.has(session.id)) ? ui('取消全选') : ui('全选')}
              </button>
              <span className="nav-batch-count">{ui('已选 {count} 个', { count: String(selected.size) })}</span>
              <button
                type="button"
                className="nav-batch-btn nav-batch-primary"
                disabled={selected.size === 0}
                onClick={archiveSelected}
              >
                {ui('归档所选')}
              </button>
            </div>
          )}
        </div>
      )}

      <div className="nav-scroll">
        {loading && <p className="nav-note" role="status">{ui('ui.7831691938')}</p>}

        {error !== null && (
          <div className="nav-error" role="alert">
            <p className="nav-note">{ui('ui.3cb84813b3')}</p>
            <p className="nav-error-detail">{error}</p>
            <button type="button" className="nav-retry" onClick={props.onRetry}>{ui('ui.e2d53a6d3a')}</button>
          </div>
        )}

        {/* Loading and error each own the column: a retry button above a stale
            list would have the reader guess which list they are looking at. */}
        {!loading && error === null && empty && <p className="nav-note">{ui('ui.64b2e8ca5d')}</p>}

        {!loading && error === null && filteredEmpty && (
          <div className="nav-empty-filter">
            <p className="nav-note">{ui('没有符合条件的会话')}</p>
            <button
              type="button"
              className="nav-retry nav-clear-filters"
              onClick={() => {
                setQuery('');
                setFilter('all');
              }}
            >
              {ui('清除筛选')}
            </button>
          </div>
        )}

        {!loading && error === null && waiting.length > 0 && (
          <section className="nav-group nav-group-waiting" aria-label={ui('ui.db94267569')}>
            <h2 className="nav-group-title">{ui('ui.db94267569')}<span className="nav-count">{String(waiting.length)}</span>
            </h2>
            <ul className="nav-list">{waiting.map(renderRow)}</ul>
          </section>
        )}

        {!loading &&
          error === null &&
          groups.map((group) => (
            <section className="nav-group" key={group.workspace} aria-label={group.workspace}>
              <h2 className="nav-group-title" title={group.workspace}>
                {/* 文件夹是个纯 CSS 画的线框图标：emoji 在深色底上是彩色的，
                    和这一列的线条图标不是一套。 */}
                <span className="nav-folder" aria-hidden="true" />
                <span className="nav-group-name">{workspaceName(group.workspace) || ui('dyn.2a5a3f2383')}</span>
                {!collapsed && props.onNewInWorkspace !== undefined && group.workspace !== '' && (
                  <button
                    type="button"
                    className="nav-group-new"
                    data-testid="nav-group-new"
                    title={ui('在这个文件夹新建对话')}
                    aria-label={ui('在 {v1} 新建对话', {
                      v1: workspaceName(group.workspace) || group.workspace,
                    })}
                    onClick={() => props.onNewInWorkspace?.(group.workspace)}
                  >
                    +
                  </button>
                )}
              </h2>
              <ul className="nav-list">{group.sessions.map(renderRow)}</ul>
            </section>
          ))}

        {!loading && error === null && props.hasMore === true && (
          <button
            type="button"
            className="nav-more"
            disabled={props.loadingMore === true}
            onClick={props.onLoadMore}
          >
            {props.loadingMore === true ? ui('正在加载…') : ui('加载更多')}
          </button>
        )}
      </div>

      <PluginSlot
        name="sidebar.footer"
        props={{ collapsed, openSettings: props.onSettings }}
      />

      <div className="nav-foot">
        <button type="button" className="nav-action" title={ui('ui.7debf9cb03')} onClick={props.onSettings}>
          <span className="nav-glyph" aria-hidden="true">
            ⚙
          </span>
          <span className="nav-action-text">{ui('ui.7debf9cb03')}</span>
        </button>
        <span className="nav-version" title={ui('dyn.372fd13547', { v1: version })}>
          {version === '' ? '—' : `v${version.replace(/^v/, '')}`}
        </span>
      </div>
      {menu !== null && <SessionMenu state={menu} onClose={() => setMenu(null)} />}
    </nav>
  );
}
