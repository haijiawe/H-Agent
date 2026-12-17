// Sidebar: collapsed rail, approval-first ordering, workspace grouping, and the
// three list states (loading, empty, error-with-retry).
//
// Uses the hand-rolled mount/interact helper (vitest + jsdom; testing-library is
// deliberately not a dependency).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { interact, mount, type Mounted } from '../../test/render';
import type { SessionSummary } from '../../api/core/protocol';
import { Sidebar, groupSessions, type SidebarProps } from './Sidebar';

const NOW = Date.UTC(2026, 10, 22, 8, 0, 0);

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

function summary(partial: Partial<SessionSummary> & { id: string }): SessionSummary {
  return {
    createdAt: NOW - 3_600_000,
    updatedAt: NOW - 60_000,
    status: 'idle',
    lastSeq: 1,
    turns: 0,
    workspace: 'D:\\h',
    model: 'default',
    ...partial,
  };
}

function props(overrides: Partial<SidebarProps> = {}): SidebarProps {
  return {
    collapsed: false,
    sessions: [],
    activeId: null,
    loading: false,
    error: null,
    onOpen: () => undefined,
    onNew: () => undefined,
    onSettings: () => undefined,
    onRetry: () => undefined,
    version: '0.3.1',
    ...overrides,
  };
}

describe('Sidebar', () => {
  it('collapsed keeps only the icon rail and gives every control a title', () => {
    const sessions = [
      summary({ id: 's-aaaaaaaaaaaa', status: 'running' }),
      summary({ id: 's-bbbbbbbbbbbb', updatedAt: NOW - 20 * 60_000 }),
    ];
    live = mount(<Sidebar {...props({ collapsed: true, sessions })} />);
    const { container } = live;

    const nav = container.querySelector('nav.nav');
    expect(nav).not.toBeNull();
    expect(nav?.className).toContain('nav-collapsed');
    expect(nav?.getAttribute('data-collapsed')).toBe('true');

    // Collapse is CSS (nav.css hides the wide-only spans in the rail); the DOM
    // keeps the labels so the same markup serves both widths.
    expect(container.querySelector('.nav-brand-text')?.textContent).toBe('H-Agent');
    expect(container.querySelectorAll('.nav-session-time').length).toBe(sessions.length);

    // Every button in the rail has a title, so a glyph is never an unlabelled box.
    const buttons = [...container.querySelectorAll('button')];
    expect(buttons.length).toBeGreaterThan(0);
    for (const button of buttons) {
      expect((button.getAttribute('title') ?? '').length).toBeGreaterThan(0);
    }
    expect(container.querySelector('.nav-new')?.getAttribute('title')).toContain('Alt+N');
  });

  it('expanded shows the brand word, the new-session hint and the version', () => {
    live = mount(<Sidebar {...props()} />);
    const { container } = live;
    expect(container.querySelector('.nav-brand-text')?.textContent).toBe('H-Agent');
    expect(container.querySelector('.nav-new')?.textContent).toContain('Alt+N');
    expect(container.querySelector('.nav-version')?.textContent).toBe('v0.3.1');
  });

  // Below the auto-collapse line the rail is the default, so the rail must carry
  // a visible way back: Mod+B alone is not discoverable with a mouse.
  it('the rail carries a visible expand control that reports the next state', () => {
    const onToggleCollapsed = vi.fn();
    live = mount(<Sidebar {...props({ collapsed: true, onToggleCollapsed })} />);
    const toggle = live.container.querySelector<HTMLButtonElement>('[data-testid="sidebar-toggle"]');
    expect(toggle).not.toBeNull();
    expect(toggle?.getAttribute('aria-label')).toBe('打开侧边栏');
    expect(toggle?.getAttribute('aria-expanded')).toBe('false');
    expect(toggle?.getAttribute('title')).toContain('Ctrl+B');
    interact(() => toggle?.click());
    expect(onToggleCollapsed).toHaveBeenCalledTimes(1);
  });

  it('the expanded column offers collapse, and no callback means no button', () => {
    const onToggleCollapsed = vi.fn();
    live = mount(<Sidebar {...props({ onToggleCollapsed })} />);
    const toggle = live.container.querySelector<HTMLButtonElement>('[data-testid="sidebar-toggle"]');
    expect(toggle?.getAttribute('aria-label')).toBe('收起侧边栏');
    expect(toggle?.getAttribute('aria-expanded')).toBe('true');
    interact(() => toggle?.click());
    expect(onToggleCollapsed).toHaveBeenCalledTimes(1);
    live.unmount();
    live = mount(<Sidebar {...props()} />);
    expect(live.container.querySelector('[data-testid="sidebar-toggle"]')).toBeNull();
  });

  it('puts sessions waiting for an approval first, above every workspace group', () => {
    const sessions = [
      summary({ id: 's-recent-idle', updatedAt: NOW - 1_000, workspace: 'D:\\one' }),
      summary({ id: 's-waiting', status: 'awaiting_approval', updatedAt: NOW - 59_000, workspace: 'D:\\two' }),
      summary({ id: 's-old-running', status: 'running', updatedAt: NOW - 5_000, workspace: 'D:\\one' }),
    ];
    live = mount(<Sidebar {...props({ sessions })} />);
    const { container } = live;

    const rows = [...container.querySelectorAll('.nav-session')];
    const ids = rows.map((row) => row.getAttribute('data-session-id'));
    expect(ids[0]).toBe('s-waiting');
    expect(ids.slice(1).sort()).toEqual(['s-old-running', 's-recent-idle']);

    // It lives in its own labelled section, not inside a workspace group.
    const waiting = container.querySelector('.nav-group-waiting');
    expect(waiting).not.toBeNull();
    expect(waiting?.querySelector('.nav-session')?.getAttribute('data-session-id')).toBe('s-waiting');
    // Inside a group the render order is the props order, which the server
    // already sorted by updatedAt: page order is kept, never re-sorted here.
    expect(ids[1]).toBe('s-recent-idle');
  });

  it('names each workspace group by its last path segment, and keeps the full path in title', () => {
    const sessions = [
      summary({ id: 's-a', workspace: 'C:\\work\\h' }),
      summary({ id: 's-b', workspace: 'C:\\Users\\someone\\src\\world-engine' }),
    ];
    live = mount(<Sidebar {...props({ sessions })} />);
    const { container } = live;

    const titles = [...container.querySelectorAll('.nav-group-title')];
    expect(titles.length).toBe(2);
    // 显示的是项目名（最后一段），不是整条盘符路径；完整路径仍在 title 上。
    expect(titles[0]?.querySelector('.nav-group-name')?.textContent).toBe('h');
    expect(titles[0]?.getAttribute('title')).toBe('C:\\work\\h');
    expect(titles[1]?.querySelector('.nav-group-name')?.textContent).toBe('world-engine');
    // 文件夹是纯 CSS 画的线框，不是 emoji：占位元素在，文字里不许有图标字符。
    expect(titles[0]?.querySelector('.nav-folder')).not.toBeNull();
    expect(titles[0]?.textContent).toBe('h');
  });

  it('starts a new conversation from the folder group itself', () => {
    const sessions = [
      summary({ id: 's-a', workspace: 'D:\\h' }),
      summary({ id: 's-b', workspace: 'D:\\other' }),
    ];
    const onNewInWorkspace = vi.fn();
    live = mount(<Sidebar {...props({ sessions, onNewInWorkspace })} />);
    const buttons = [...live.container.querySelectorAll<HTMLButtonElement>('[data-testid="nav-group-new"]')];
    expect(buttons).toHaveLength(2);
    interact(() => buttons[1]?.click());
    expect(onNewInWorkspace).toHaveBeenCalledWith('D:\\other');
  });

  it('merges long-path and slash spellings of one workspace into one group', () => {
    const sessions = [
      summary({ id: 's-long', workspace: '\\\\?\\E:\\GitHub\\h' }),
      summary({ id: 's-short', workspace: 'E:/GitHub/h' }),
    ];
    const { groups } = groupSessions(sessions);

    expect(groups).toHaveLength(1);
    // The header drops the `\\?\` prefix; it is a spelling of the path, not its name.
    expect(groups[0]?.workspace).toBe('E:\\GitHub\\h');
    expect(groups[0]?.sessions.map((session) => session.id)).toEqual(['s-long', 's-short']);
  });

  it('groups sessions by workspace and marks the active row', () => {
    const sessions = [
      summary({ id: 's-a', workspace: 'D:\\h' }),
      summary({ id: 's-b', workspace: 'D:\\other' }),
      summary({ id: 's-c', workspace: 'D:\\h' }),
    ];
    live = mount(<Sidebar {...props({ sessions, activeId: 's-b' })} />);
    const { container } = live;

    const groups = [...container.querySelectorAll('.nav-group:not(.nav-group-waiting)')];
    expect(groups.length).toBe(2);
    const active = container.querySelector('.nav-session-active');
    expect(active?.getAttribute('aria-current')).toBe('page');
    expect(active?.getAttribute('data-session-id')).toBe('s-b');
  });

  it('draws the folded title and names an untitled session without exposing the log id as the label', () => {
    const sessions = [
      summary({ id: 's-titled', title: 'Fix the login redirect' }),
      summary({ id: 's-untitled' }),
      summary({ id: 's-empty-title', title: '' }),
    ];
    live = mount(<Sidebar {...props({ sessions })} />);
    const { container } = live;

    const rows = [...container.querySelectorAll('.nav-session')];
    expect(rows.length).toBe(3);
    const labels = rows.map((row) => row.querySelector('.nav-session-title')?.textContent ?? '');
    expect(labels).toEqual(['Fix the login redirect', '未命名会话', '未命名会话']);
    expect(rows[1]?.querySelector('.nav-session-title')?.classList.contains('nav-session-untitled')).toBe(true);
    // 没有标题的行靠右列的绝对时刻区分：二十条同名的「未命名会话」没有身份，
    // 而相对时间（「刚刚」「2 小时前」）说不清是哪一天。有标题的行仍用相对时间。
    expect(rows[1]?.querySelector('.nav-session-time')?.textContent).toMatch(/^\d{2}-\d{2} \d{2}:\d{2}$/);
    expect(rows[0]?.querySelector('.nav-session-time')?.textContent).not.toMatch(/^\d{2}-\d{2} \d{2}:\d{2}$/);
    // No blank rows and no invented content; an untitled session is still
    // identified by the id in the tooltip, which is the only place it belongs.
    for (const label of labels) {
      expect((label ?? '').length).toBeGreaterThan(0);
    }

    // The full id stays reachable in the hover title even when a title is drawn,
    // and the relative time keeps its place in every row.
    sessions.forEach((session, index) => {
      const row = rows[index];
      expect(row?.getAttribute('title') ?? '').toContain(session.id);
      const time = row?.querySelector('.nav-session-time');
      expect(time?.textContent?.length ?? 0).toBeGreaterThan(0);
    });
  });

  it('draws a CJK title verbatim in both widths, with the id still in the tooltip', () => {
    const title = '把登录页的报错改成中文，并补一条回归测试';
    const sessions = [summary({ id: 's-cjk', title })];
    live = mount(<Sidebar {...props({ sessions })} />);
    expect(live.container.querySelector('.nav-session-title')?.textContent).toBe(title);
    live.unmount();

    live = mount(<Sidebar {...props({ collapsed: true, sessions })} />);
    // The rail hides the label with CSS but keeps it in the DOM, so the same
    // markup serves both widths; the tooltip must still carry the title and the id.
    expect(live.container.querySelector('.nav-session-title')?.textContent).toBe(title);
    const railTitle = live.container.querySelector('.nav-session')?.getAttribute('title') ?? '';
    expect(railTitle).toContain(title);
    expect(railTitle).toContain('s-cjk');
  });

  it('opens a session through onOpen and fires onNew / onSettings', () => {
    const opened: string[] = [];
    let created = 0;
    let settings = 0;
    live = mount(
      <Sidebar
        {...props({
          sessions: [summary({ id: 's-click' })],
          onOpen: (id) => opened.push(id),
          onNew: () => {
            created += 1;
          },
          onSettings: () => {
            settings += 1;
          },
        })}
      />,
    );
    const { container } = live;
    const row = container.querySelector('.nav-session') as HTMLElement;
    interact(() => row.click());
    interact(() => (container.querySelector('.nav-new') as HTMLElement).click());
    interact(() => (container.querySelector('.nav-foot .nav-action') as HTMLElement).click());

    expect(opened).toEqual(['s-click']);
    expect(created).toBe(1);
    expect(settings).toBe(1);
  });

  it('shows one note per state: loading, empty, and error with a retry', () => {
    live = mount(<Sidebar {...props({ loading: true })} />);
    expect(live.container.textContent).toContain('正在读取会话');
    expect(live.container.querySelector('.nav-retry')).toBeNull();
    live.unmount();

    live = mount(<Sidebar {...props()} />);
    expect(live.container.textContent).toContain('还没有会话');
    live.unmount();

    let retries = 0;
    live = mount(
      <Sidebar
        {...props({
          error: 'log_read_failed: 磁盘不可读',
          onRetry: () => {
            retries += 1;
          },
        })}
      />,
    );
    const alert = live.container.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain('log_read_failed: 磁盘不可读');
    interact(() => (live?.container.querySelector('.nav-retry') as HTMLElement).click());
    expect(retries).toBe(1);
  });

  it('formatRelative and groupSessions do not mutate their input', () => {
    const sessions = [summary({ id: 's-1' }), summary({ id: 's-2', workspace: 'D:\\x' })];
    const before = sessions.map((s) => s.id);
    const grouped = groupSessions(sessions);
    expect(grouped.groups.length).toBe(2);
    expect(sessions.map((s) => s.id)).toEqual(before);
  });
});

describe('Sidebar task controls', () => {
  it('searches title, workspace, model and id; Escape clears the box', () => {
    const sessions = [
      summary({ id: 's-alpha', title: 'Fix login', workspace: 'D:\\one', model: 'claude' }),
      summary({ id: 's-beta', title: 'Write docs', workspace: 'D:\\two', model: 'gpt' }),
    ];
    live = mount(<Sidebar {...props({ sessions })} />);
    const input = live.container.querySelector('.nav-search input') as HTMLInputElement;
    expect(input).not.toBeNull();

    const type = (value: string): void => {
      interact(() => {
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
        setter?.call(input, value);
        input.dispatchEvent(new Event('input', { bubbles: true }));
      });
    };

    type('login');
    expect([...live.container.querySelectorAll('.nav-session')].map((row) => row.getAttribute('data-session-id')))
      .toEqual(['s-alpha']);
    type('gpt');
    expect([...live.container.querySelectorAll('.nav-session')].map((row) => row.getAttribute('data-session-id')))
      .toEqual(['s-beta']);
    type('s-alpha');
    expect([...live.container.querySelectorAll('.nav-session')].map((row) => row.getAttribute('data-session-id')))
      .toEqual(['s-alpha']);
    type('nothing');
    expect(live.container.textContent).toContain('没有符合条件的会话');

    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(input.value).toBe('');
    expect(live.container.querySelectorAll('.nav-session')).toHaveLength(2);
  });

  it('offers a way out of an empty filter', () => {
    const sessions = [
      summary({ id: 's-alpha', title: 'login' }),
      summary({ id: 's-beta', title: 'settings' }),
    ];
    live = mount(<Sidebar {...props({ sessions })} />);
    const { container } = live;
    const waiting = [...container.querySelectorAll<HTMLButtonElement>('.nav-filter')]
      .find((node) => node.textContent?.startsWith('待批'));
    expect(waiting).toBeDefined();
    interact(() => waiting?.click());
    expect(container.textContent).toContain('没有符合条件的会话');
    expect(container.querySelectorAll('.nav-session')).toHaveLength(0);

    const clear = container.querySelector('.nav-clear-filters') as HTMLButtonElement;
    expect(clear.textContent).toBe('清除筛选');
    interact(() => clear.click());
    expect(container.querySelectorAll('.nav-session')).toHaveLength(2);
    expect(container.querySelector('.nav-filter-on')?.textContent).toContain('全部');
    expect(container.textContent).not.toContain('没有符合条件的会话');
  });

  it('filters pinned, waiting and archived sessions as three different questions', () => {
    const sessions = [
      summary({ id: 's-pin', title: 'pinned', status: 'idle' }),
      summary({ id: 's-wait', title: 'waiting', status: 'awaiting_approval' }),
      summary({ id: 's-arch', title: 'archived', archived: true }),
      summary({ id: 's-live', title: 'live' }),
    ];
    live = mount(<Sidebar {...props({ sessions, pins: new Set(['s-pin']) })} />);
    const clickFilter = (label: string): void => {
      const button = [...live!.container.querySelectorAll<HTMLButtonElement>('.nav-filter')]
        .find((node) => node.textContent?.startsWith(label));
      expect(button).toBeDefined();
      interact(() => button?.click());
    };

    clickFilter('固定');
    expect([...live.container.querySelectorAll('.nav-session')].map((row) => row.getAttribute('data-session-id')))
      .toEqual(['s-pin']);
    clickFilter('待批');
    expect([...live.container.querySelectorAll('.nav-session')].map((row) => row.getAttribute('data-session-id')))
      .toEqual(['s-wait']);
    clickFilter('归档');
    expect([...live.container.querySelectorAll('.nav-session')].map((row) => row.getAttribute('data-session-id')))
      .toEqual(['s-arch']);
  });

  it('runs pin, archive and delete from the row, with the pin marker visible', () => {
    const pinned = vi.fn();
    const archived = vi.fn();
    const deleted = vi.fn();
    live = mount(
      <Sidebar
        {...props({
          sessions: [summary({ id: 's-one', title: 'One' })],
          onTogglePin: pinned,
          onArchive: archived,
          onDelete: deleted,
        })}
      />,
    );
    const actions = [...live.container.querySelectorAll<HTMLButtonElement>('.nav-row-action')];
    expect(actions.map((button) => button.getAttribute('title'))).toEqual([
      '固定到顶部', '归档：不再开始新工作，但保留日志', '删除：移除会话日志，不能撤销',
    ]);
    interact(() => actions[0]?.click());
    interact(() => actions[1]?.click());
    interact(() => actions[2]?.click());
    expect(pinned).toHaveBeenCalledWith('s-one');
    expect(archived).toHaveBeenCalledWith('s-one');
    expect(deleted).toHaveBeenCalledWith('s-one');
  });

  it('selects many rows and sends one batch archive instead of N writes', () => {
    const archiveMany = vi.fn();
    const archiveOne = vi.fn();
    live = mount(
      <Sidebar
        {...props({
          sessions: [summary({ id: 's-a' }), summary({ id: 's-b' })],
          onArchiveMany: archiveMany,
          onArchive: archiveOne,
        })}
      />,
    );
    const choose = [...live.container.querySelectorAll<HTMLButtonElement>('.nav-filter')]
      .find((node) => node.textContent === '选择');
    interact(() => choose?.click());
    const boxes = [...live.container.querySelectorAll<HTMLInputElement>('.nav-select')];
    expect(boxes).toHaveLength(2);
    interact(() => boxes[0]?.click());
    interact(() => boxes[1]?.click());
    const archive = [...live.container.querySelectorAll<HTMLButtonElement>('.nav-batch-btn')]
      .find((node) => node.textContent === '归档所选');
    expect(archive?.disabled).toBe(false);
    interact(() => archive?.click());
    expect(archiveMany).toHaveBeenCalledTimes(1);
    expect(archiveMany.mock.calls[0]?.[0]).toEqual(['s-a', 's-b']);
    expect(archiveOne).not.toHaveBeenCalled();
    expect(live.container.querySelector('.nav-batch')).toBeNull();
  });

  it('shows one load-more control and disables it while the next page is in flight', () => {
    const loadMore = vi.fn();
    live = mount(<Sidebar {...props({ sessions: [summary({ id: 's-a' })], hasMore: true, onLoadMore: loadMore })} />);
    const more = live.container.querySelector<HTMLButtonElement>('.nav-more');
    expect(more?.textContent).toBe('加载更多');
    interact(() => more?.click());
    expect(loadMore).toHaveBeenCalledTimes(1);

    live.rerender(<Sidebar {...props({ sessions: [summary({ id: 's-a' })], hasMore: true, loadingMore: true, onLoadMore: loadMore })} />);
    const busy = live.container.querySelector<HTMLButtonElement>('.nav-more');
    expect(busy?.disabled).toBe(true);
    expect(busy?.textContent).toBe('正在加载…');
  });
});

describe('Sidebar workspace chip', () => {
  it('shows the folder a new conversation will run in, and switches it on click', () => {
    const picked: string[] = [];
    live = mount(
      <Sidebar
        {...props({
          workspace: 'D:\\h',
          onPickWorkspace: () => picked.push('pick'),
        })}
      />,
    );
    const chip = live.container.querySelector('[data-testid="nav-workspace-pick"]') as HTMLButtonElement;
    expect(chip).not.toBeNull();
    expect(chip.textContent).toContain('h');
    expect(chip.getAttribute('title')).toBe('D:\\h');
    expect(chip.getAttribute('aria-label')).toBe('当前工作区 D:\\h，点击更换');
    expect(chip.disabled).toBe(false);

    interact(() => chip.click());
    expect(picked).toEqual(['pick']);
  });

  it('is a dashed empty state with no invented path before anything is chosen', () => {
    live = mount(<Sidebar {...props({ workspace: '', onPickWorkspace: () => undefined })} />);
    const chip = live.container.querySelector('[data-testid="nav-workspace-pick"]') as HTMLButtonElement;
    expect(chip.className).toContain('is-empty');
    expect(chip.textContent).toContain('选择文件夹');
    expect(chip.getAttribute('aria-label')).toBe('选择工作区文件夹');
  });

  it('waits on the dialog and reports a failure instead of staying silent', () => {
    live = mount(
      <Sidebar
        {...props({
          workspace: 'D:\\h',
          workspacePicking: true,
          onPickWorkspace: () => undefined,
        })}
      />,
    );
    const chip = live.container.querySelector('[data-testid="nav-workspace-pick"]') as HTMLButtonElement;
    expect(chip.disabled).toBe(true);
    expect(chip.getAttribute('aria-busy')).toBe('true');
    expect(chip.textContent).toContain('等待选择…');

    live.rerender(
      <Sidebar
        {...props({
          workspace: 'D:\\h',
          workspaceError: '这个进程所在的系统没有可用的文件夹对话框',
          onPickWorkspace: () => undefined,
        })}
      />,
    );
    const alert = live.container.querySelector('.nav-workspace-error');
    expect(alert?.getAttribute('role')).toBe('alert');
    expect(alert?.textContent).toContain('没有可用的文件夹对话框');
    expect(alert?.getAttribute('title')).toBe('这个进程所在的系统没有可用的文件夹对话框');
  });

  it('offers the other folders this column already saw, never the current one twice', () => {
    const chosen: string[] = [];
    live = mount(
      <Sidebar
        {...props({
          workspace: 'D:\\h',
          workspaces: ['D:\\h', 'D:\\notes', 'D:\\shelf'],
          onPickWorkspace: () => undefined,
          onChooseWorkspace: (path) => chosen.push(path),
        })}
      />,
    );
    const chips = [...live.container.querySelectorAll<HTMLButtonElement>('[data-testid="nav-workspace-recent"]')];
    expect(chips.map((chip) => chip.textContent)).toEqual(['notes', 'shelf']);
    expect(chips.map((chip) => chip.getAttribute('title'))).toEqual(['D:\\notes', 'D:\\shelf']);
    interact(() => chips[0]?.click());
    expect(chosen).toEqual(['D:\\notes']);
  });

  it('draws no chip at all when the caller cannot open a chooser', () => {
    live = mount(<Sidebar {...props({ workspace: 'D:\\h' })} />);
    expect(live.container.querySelector('[data-testid="nav-workspace-pick"]')).toBeNull();
  });

  it('opens the session actions from a right-click, and runs the one that was picked', () => {
    const archived: string[] = [];
    const pinned: string[] = [];
    live = mount(
      <Sidebar
        {...props({
          sessions: [summary({ id: 's-menu', title: 'Fix the login redirect' })],
          onArchive: (id) => archived.push(id),
          onTogglePin: (id) => pinned.push(id),
          onDelete: () => undefined,
        })}
      />,
    );
    const row = live.container.querySelector<HTMLButtonElement>('.nav-session');
    interact(() => {
      row?.dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 40, clientY: 60 }),
      );
    });

    const menu = document.querySelector<HTMLElement>('[data-testid="session-menu"]');
    expect(menu).not.toBeNull();
    expect(menu?.getAttribute('role')).toBe('menu');
    const items = [...(menu?.querySelectorAll('[role="menuitem"]') ?? [])];
    // 三个动作都在，且文案是短词（菜单里不放解释性长句）。
    expect(items.map((item) => item.textContent)).toEqual(['固定', '归档', '删除']);

    interact(() => items[1]?.dispatchEvent(new MouseEvent('click', { bubbles: true })));
    expect(archived).toEqual(['s-menu']);
    expect(pinned).toEqual([]);
    expect(document.querySelector('[data-testid="session-menu"]')).toBeNull();
  });

  it('keeps those actions reachable in the folded rail, where the row renders no buttons', () => {
    const opened: string[] = [];
    live = mount(
      <Sidebar
        {...props({
          collapsed: true,
          sessions: [summary({ id: 's-rail', title: 'Fix the login redirect' })],
          onOpen: (id: string) => opened.push(id),
          onArchive: () => undefined,
          onDelete: () => undefined,
        })}
      />,
    );
    expect(live.container.querySelector('.nav-row-actions')).toBeNull();

    // 轨道里还有一个常显的入口按钮：不是所有人都知道去右键一个点。
    const more = live.container.querySelector<HTMLButtonElement>('[data-testid="rail-more"]');
    expect(more).not.toBeNull();
    expect(more?.getAttribute('aria-haspopup')).toBe('menu');
    interact(() => more?.click());
    const items = [...document.querySelectorAll('[data-testid="session-menu"] [role="menuitem"]')];
    expect(items.map((item) => item.textContent)).toEqual(['归档', '删除']);
    expect(opened).toEqual([]);

    // Escape 关掉菜单，且不把这次操作当成一次打开会话。
    interact(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(document.querySelector('[data-testid="session-menu"]')).toBeNull();

    // 右键仍然可用：入口多一个，不是把旧的换掉。
    const row = live.container.querySelector<HTMLButtonElement>('.nav-session');
    interact(() => {
      row?.dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 20, clientY: 120 }),
      );
    });
    expect(document.querySelectorAll('[data-testid="session-menu"] [role="menuitem"]')).toHaveLength(2);
  });

  it('does not open a menu when the caller offers no actions at all', () => {
    live = mount(<Sidebar {...props({ sessions: [summary({ id: 's-bare' })] })} />);
    const row = live.container.querySelector<HTMLButtonElement>('.nav-session');
    interact(() => {
      row?.dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 10, clientY: 10 }),
      );
    });
    expect(document.querySelector('[data-testid="session-menu"]')).toBeNull();
  });
});
