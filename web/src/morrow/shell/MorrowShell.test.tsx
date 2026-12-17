// Morrow 预览壳的结构测试：几何在 CSS 里，jsdom 没有布局，所以这里只钉住
// 「哪些东西渲染了、哪些入口缺席」这些能静态断言的事实。
import { describe, expect, it, vi } from 'vitest';
import { MorrowShell } from './MorrowShell';
import { MorrowTitlebar } from './MorrowTitlebar';
import { DEMO_PRIMARY_ID, demoModel } from '../shared/demo';
import { interact, mount } from '../../test/render';

describe('MorrowShell', () => {
  it('renders the three-column shell from the model', () => {
    const model = demoModel(DEMO_PRIMARY_ID);
    const view = mount(
      <MorrowShell
        model={model}
        onNewSession={() => {}}
        onOpenSession={() => {}}
        onOpenSettings={() => {}}
        onLeave={() => {}}
        onToggleCanvas={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        canvasOpen={model.canvas !== null}
        draft=""
        onDraftChange={() => {}}
        onRenameSession={() => undefined}
        onArchiveSession={() => undefined}
        onDeleteSession={() => undefined}
      />,
    );
    expect(view.container.querySelector('.morrow-root')).not.toBeNull();
    expect(view.container.querySelector('.titlebar')).not.toBeNull();
    expect(view.container.querySelector('.sidebar')).not.toBeNull();
    expect(view.container.querySelector('.app-main')).not.toBeNull();
    expect(view.container.querySelector('.mo-canvas-track')).not.toBeNull();
    // 左栏分组顺序取自模型，不重排。
    const heads = Array.from(view.container.querySelectorAll('.sb-group-head')).map(
      (node) => node.textContent,
    );
    expect(heads).toEqual(['项目', '临时']);
    view.unmount();
  });

  it('does not draw a canvas track when the canvas is collapsed', () => {
    const model = demoModel('demo-composer');
    const view = mount(
      <MorrowShell
        model={model}
        onNewSession={() => {}}
        onOpenSession={() => {}}
        onOpenSettings={() => {}}
        onLeave={() => {}}
        onToggleCanvas={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        canvasOpen={model.canvas !== null}
        draft=""
        onDraftChange={() => {}}
        onRenameSession={() => undefined}
        onArchiveSession={() => undefined}
        onDeleteSession={() => undefined}
      />,
    );
    expect(view.container.querySelector('.mo-canvas-track')).toBeNull();
    // 计划条与输入区同宽，并在同一列里：它们是底部 dock 的一部分。
    expect(view.container.querySelector('.app-dock .composer-shell')).not.toBeNull();
    view.unmount();
  });

  it('dismisses an overlay panel from the canvas scrim', () => {
    const model = demoModel(DEMO_PRIMARY_ID);
    const view = mount(
      <MorrowShell
        model={model}
        onNewSession={() => {}}
        onOpenSession={() => {}}
        onOpenSettings={() => {}}
        onLeave={() => {}}
        onToggleCanvas={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        canvasOpen={model.canvas !== null}
        draft=""
        onDraftChange={() => {}}
        onRenameSession={() => undefined}
        onArchiveSession={() => undefined}
        onDeleteSession={() => undefined}
      />,
    );
    const projects = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>('.mo-preview-nav .mo-link'),
    ).find((node) => node.textContent === '项目');
    if (projects === undefined) throw new Error('missing projects entry');
    interact(() => projects.click());
    expect(view.container.querySelector('.mo-proj-note')).not.toBeNull();
    const scrim = view.container.querySelector<HTMLButtonElement>('.mo-canvas-scrim');
    if (scrim === null) throw new Error('missing canvas scrim');
    // 点遮罩回到画布，而不是直接收起整个右栏：面板是画布上面的一层。
    interact(() => scrim.click());
    expect(view.container.querySelector('.mo-proj-note')).toBeNull();
    view.unmount();
  });

  it('reports the entry points it actually wires', () => {
    const model = demoModel(DEMO_PRIMARY_ID);
    const onOpenSession = vi.fn();
    const onOpenSettings = vi.fn();
    const onLeave = vi.fn();
    const view = mount(
      <MorrowShell
        model={model}
        onNewSession={() => {}}
        onOpenSession={onOpenSession}
        onOpenSettings={onOpenSettings}
        onLeave={onLeave}
        onToggleCanvas={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        canvasOpen={model.canvas !== null}
        draft=""
        onDraftChange={() => {}}
        onRenameSession={() => undefined}
        onArchiveSession={() => undefined}
        onDeleteSession={() => undefined}
      />,
    );
    const rows = view.container.querySelectorAll<HTMLButtonElement>('.sb-session-main');
    expect(rows.length).toBe(model.sessions.length);
    interact(() => rows[1]?.click());
    expect(onOpenSession).toHaveBeenCalledTimes(1);

    const settings = view.container.querySelector<HTMLButtonElement>('.sb-foot-row');
    if (settings === null) throw new Error('missing settings row');
    interact(() => settings.click());
    expect(onOpenSettings).toHaveBeenCalledTimes(1);

    const leave = view.container.querySelector<HTMLButtonElement>('.mo-preview-bar .mo-link');
    if (leave === null) throw new Error('missing leave link');
    interact(() => leave.click());
    expect(onLeave).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('merges the two search controls into one row', () => {
    const model = demoModel(DEMO_PRIMARY_ID);
    const view = mount(
      <MorrowShell
        model={model}
        onNewSession={() => {}}
        onOpenSession={() => {}}
        onOpenSettings={() => {}}
        onLeave={() => {}}
        onToggleCanvas={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        canvasOpen={model.canvas !== null}
        draft=""
        onDraftChange={() => {}}
        onRenameSession={() => undefined}
        onArchiveSession={() => undefined}
        onDeleteSession={() => undefined}
      />,
    );
    // 左栏只有一个搜索控件：图标按钮（开面板）+ 输入框（筛标题）+ Ctrl K。
    const searchRows = view.container.querySelectorAll('.sb-search');
    expect(searchRows.length).toBe(1);
    const row = searchRows[0];
    if (row === undefined) throw new Error('missing search row');
    expect(row.querySelectorAll('input').length).toBe(1);
    expect(row.querySelectorAll('button').length).toBe(1);
    expect(row.querySelector('.sb-palette-trigger')).not.toBeNull();
    expect(row.querySelector('.sb-search-kbd')?.textContent).toBe('Ctrl K');
    // 打字只筛标题：没有一个标题能匹配时列表就是空的，不发请求。
    const input = row.querySelector<HTMLInputElement>('input');
    if (input === null) throw new Error('missing search input');
    expect(view.container.querySelectorAll('.sb-session-main').length).toBeGreaterThan(0);
    interact(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(
        input,
        'zzz-no-such-title',
      );
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(view.container.querySelectorAll('.sb-session-main').length).toBe(0);
    // 图标按钮保留「打开命令面板」的发现路径。
    interact(() => row.querySelector<HTMLButtonElement>('.sb-palette-trigger')?.click());
    expect(view.container.querySelectorAll('.mo-palette-scrim').length).toBe(1);
    view.unmount();
  });

  it('keeps session navigation reachable in the narrow drawer', () => {
    const model = demoModel(DEMO_PRIMARY_ID);
    const onOpenSession = vi.fn();
    const view = mount(
      <MorrowShell
        model={model}
        onNewSession={() => {}}
        onOpenSession={onOpenSession}
        onOpenSettings={() => {}}
        onLeave={() => {}}
        onToggleCanvas={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        canvasOpen={model.canvas !== null}
        draft=""
        onDraftChange={() => {}}
        onRenameSession={() => undefined}
        onArchiveSession={() => undefined}
        onDeleteSession={() => undefined}
      />,
    );
    const menu = view.container.querySelector<HTMLButtonElement>('.tb-menu');
    const sidebar = view.container.querySelector<HTMLElement>('.sidebar');
    if (menu === null || sidebar === null) throw new Error('missing drawer controls');
    expect(view.container.querySelector('.mo-sidebar-scrim')).toBeNull();
    expect(sidebar.classList.contains('is-open')).toBe(false);
    expect(menu.getAttribute('aria-expanded')).toBe('false');

    interact(() => menu.click());
    expect(view.container.querySelector('.mo-sidebar-scrim')).not.toBeNull();
    expect(sidebar.classList.contains('is-open')).toBe(true);
    expect(menu.getAttribute('aria-expanded')).toBe('true');

    // 选一个会话就关掉抽屉：抽屉是通道，不是第二个页面。
    const row = view.container.querySelector<HTMLButtonElement>('.sb-session-main');
    if (row === null) throw new Error('missing session row');
    interact(() => row.click());
    expect(onOpenSession).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector('.mo-sidebar-scrim')).toBeNull();
    expect(sidebar.classList.contains('is-open')).toBe(false);

    // 关闭键与 Escape 都能退出。
    interact(() => menu.click());
    const close = view.container.querySelector<HTMLButtonElement>('.sb-mobile-close');
    if (close === null) throw new Error('missing drawer close');
    interact(() => close.click());
    expect(sidebar.classList.contains('is-open')).toBe(false);

    interact(() => menu.click());
    interact(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    });
    expect(sidebar.classList.contains('is-open')).toBe(false);
    view.unmount();
  });
});

// 标题栏的结构断言：只钉「渲染了什么」，几何在 CSS 里量不到（jsdom 没有布局）。
describe('MorrowTitlebar', () => {
  it('draws the workspace glyph and the readable status word', () => {
    const model = demoModel(DEMO_PRIMARY_ID);
    const view = mount(<MorrowTitlebar model={model} onLeave={() => {}} />);
    // 文件夹图标是 Morrow 工作区 chip 的第一段，图形本身 aria-hidden。
    expect(view.container.querySelector('.tb-workspace .tb-workspace-icon svg')).not.toBeNull();
    // 状态不只靠颜色：role=status + 可读状态名，与 STATUS_LABEL 同一份文案。
    const status = view.container.querySelector('.tb-status');
    expect(status?.getAttribute('role')).toBe('status');
    expect(status?.getAttribute('aria-label')).toBe('状态：已连接');
    expect(status?.textContent).toContain('已连接');
    // 有活动会话时中列是标题，不是品牌字。
    expect(view.container.querySelector('.tb-center .tb-title')).not.toBeNull();
    expect(view.container.querySelector('.tb-brand')).toBeNull();
    // The product still names itself in the right cluster; the raw model id
    // lives in the tooltip, not as the app's visible name.
    expect(view.container.querySelector('.tb-product')?.textContent).toBe('H-Agent');
    expect(view.container.querySelector('.tb-product')?.getAttribute('title')).toBe(model.composer.model);
    view.unmount();
  });

  it('falls back to the brand word when there is no active session', () => {
    const model = { ...demoModel(DEMO_PRIMARY_ID), activeSessionId: null };
    const view = mount(<MorrowTitlebar model={model} onLeave={() => {}} />);
    const brand = view.container.querySelector('.tb-brand');
    expect(brand?.textContent).toBe('H-Agent');
    // 品牌字是静态文本：既不是链接也不是按钮。
    expect(brand?.tagName).toBe('SPAN');
    expect(view.container.querySelector('.tb-center .tb-title')).toBeNull();
    view.unmount();
  });

  it('has no window controls and no dead toggles', () => {
    // 刻意不画的东西。`.tb-goal` 不在这张名单里：它后来接了 GET /goal，
    // 是日志里真有的数据，不是假控件（见 MorrowTitlebar.test.tsx）。
    const view = mount(<MorrowTitlebar model={demoModel(DEMO_PRIMARY_ID)} onLeave={() => {}} />);
    for (const selector of ['.tb-window', '.tb-win-btn', '.tb-browser-toggle', '.tb-terminal-toggle', '.tb-create']) {
      expect(view.container.querySelector(selector)).toBeNull();
    }
    // 整个标题栏只有工作区一个按钮，其余都是文本。
    expect(view.container.querySelectorAll('.titlebar button').length).toBe(1);
    view.unmount();
  });
});