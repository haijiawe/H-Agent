// 工作区/侧栏导航 props 的单一构造函数。
//
// HostPage 把同一组工作区状态交给 HostShell，HostShell 再交给桌面侧栏与窄屏
// 抽屉两处 MorrowSidebar。条件展开（exactOptionalPropertyTypes）只在这里写一遍，
// 三个调用点用 `{...workspaceNavProps(...)}` 复用，避免某处漏传一个回调。
import type { SidebarArchived, SidebarGroupBy } from '../../state/preferences/preferences';

export interface HostWorkspaceNav {
  onNewSession: () => void;
  /** Start the next conversation inside one folder, without a global chip. */
  onNewSessionIn?: (workspace: string) => void;
  workspaces?: string[];
  workspaceTitles?: Readonly<Record<string, string>>;
  removedWorkspaces?: readonly string[];
  workspace?: string;
  onPickWorkspace?: () => Promise<string | null>;
  onRemoveWorkspace?: (path: string) => void;
  onRenameWorkspace?: (path: string, title: string) => void;
  sidebarGroupBy?: SidebarGroupBy;
  onSidebarGroupBy?: (mode: SidebarGroupBy) => void;
  sidebarArchived?: SidebarArchived;
  onSidebarArchived?: (mode: SidebarArchived) => void;
  pins?: ReadonlySet<string>;
  onTogglePin?: (id: string) => void;
  workspacePicking?: boolean;
  workspaceError?: string | null;
}

/** Normalise defaults and omit absent optional props for exact optional typing. */
export function hostWorkspaceNavProps(nav: HostWorkspaceNav): HostWorkspaceNav {
  return {
    onNewSession: nav.onNewSession,
    ...(nav.onNewSessionIn === undefined ? {} : { onNewSessionIn: nav.onNewSessionIn }),
    workspaces: nav.workspaces ?? [],
    ...(nav.workspaceTitles === undefined ? {} : { workspaceTitles: nav.workspaceTitles }),
    ...(nav.removedWorkspaces === undefined ? {} : { removedWorkspaces: nav.removedWorkspaces }),
    workspace: nav.workspace ?? '',
    ...(nav.onPickWorkspace === undefined ? {} : { onPickWorkspace: nav.onPickWorkspace }),
    ...(nav.onRemoveWorkspace === undefined ? {} : { onRemoveWorkspace: nav.onRemoveWorkspace }),
    ...(nav.onRenameWorkspace === undefined ? {} : { onRenameWorkspace: nav.onRenameWorkspace }),
    ...(nav.sidebarGroupBy === undefined ? {} : { sidebarGroupBy: nav.sidebarGroupBy }),
    ...(nav.onSidebarGroupBy === undefined ? {} : { onSidebarGroupBy: nav.onSidebarGroupBy }),
    ...(nav.sidebarArchived === undefined ? {} : { sidebarArchived: nav.sidebarArchived }),
    ...(nav.onSidebarArchived === undefined ? {} : { onSidebarArchived: nav.onSidebarArchived }),
    ...(nav.pins === undefined ? {} : { pins: nav.pins }),
    ...(nav.onTogglePin === undefined ? {} : { onTogglePin: nav.onTogglePin }),
    workspacePicking: nav.workspacePicking ?? false,
    workspaceError: nav.workspaceError ?? null,
  };
}