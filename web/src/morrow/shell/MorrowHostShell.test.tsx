// 宿主与旧会话页共用同一条失败回合收尾条。这个测试只钉住宿主这一侧的接线：
// 不重新测 SessionStore 的状态机（那在 SessionView.test.tsx 里），只确认
// retryPrompt 会出现在对话列、三个按钮真的把动作交回调用方。
import { describe, expect, it, vi } from 'vitest';
import { MorrowHostShell } from './MorrowHostShell';
import { DEMO_PRIMARY_ID, demoModel } from '../shared/demo';
import { writeBrowserUrl } from '../../state/workspace/browser';
import { interact, mount } from '../../test/render';

function mountHost(retryPrompt: Parameters<typeof MorrowHostShell>[0]['retryPrompt']) {
  return mount(
    <MorrowHostShell
      model={demoModel(DEMO_PRIMARY_ID)}
      onNewSession={() => {}}
      onOpenSession={() => {}}
      onOpenSettings={() => {}}
      onLeave={() => {}}
      onSend={() => Promise.resolve(true)}
      onStop={() => Promise.resolve(true)}
      retryPrompt={retryPrompt}
      onRenameSession={() => {}}
      onArchiveSession={() => {}}
      onDeleteSession={() => {}}
    />,
  );
}

describe('MorrowHostShell retry prompt', () => {
  it('renders the failed turn and wires continue / retry / abandon', () => {
    const onContinue = vi.fn();
    const onRetry = vi.fn();
    const onAbandon = vi.fn();
    const view = mountHost({
      target: { turn: 2, reason: 'error' },
      busy: null,
      onContinue,
      onRetry,
      onAbandon,
    });

    expect(view.container.querySelector('[data-testid="host-retry-turn"]')).not.toBeNull();
    expect(view.container.textContent).toContain('第 2 轮没有完成');
    const button = (label: string) =>
      Array.from(view.container.querySelectorAll<HTMLButtonElement>('button')).find(
        (node) => node.textContent === label,
      );
    interact(() => button('继续这一轮')?.click());
    interact(() => button('重试上一轮')?.click());
    interact(() => button('放弃这一轮')?.click());
    expect(onContinue).toHaveBeenCalledTimes(1);
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(onAbandon).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('disables the actions while a retry is in flight', () => {
    const view = mountHost({
      target: { turn: 3, reason: 'cancelled' },
      busy: 'retry',
      onContinue: () => {},
      onRetry: () => {},
      onAbandon: () => {},
    });
    const retry = Array.from(view.container.querySelectorAll<HTMLButtonElement>('button')).find(
      (node) => node.textContent === '重试中…',
    );
    expect(retry?.disabled).toBe(true);
    view.unmount();
  });

  it('shows an action failure without pretending it was a turn failure', () => {
    const view = mount(
      <MorrowHostShell
        model={demoModel(DEMO_PRIMARY_ID)}
        onNewSession={() => {}}
        onOpenSession={() => {}}
        onOpenSettings={() => {}}
        onLeave={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        actionError="retry failed: network down"
        onDismissActionError={() => {}}
        onRenameSession={() => {}}
        onArchiveSession={() => {}}
        onDeleteSession={() => {}}
      />,
    );
    expect(view.container.querySelector('[data-testid="host-action-error"]')).not.toBeNull();
    expect(view.container.textContent).toContain('retry failed: network down');
    expect(view.container.querySelector('[data-testid="host-retry-turn"]')).toBeNull();
    view.unmount();
  });

  it('offers the General, Coding, Focus and Review view presets', () => {
    const view = mountHost(null);
    const labels = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-host-preset'))
      .map((node) => node.textContent);
    expect(labels).toEqual(['通用', '编程', '专注', '审阅']);
    expect(view.container.textContent).not.toContain('交付清单');
    view.unmount();
  });

  it('moves a panel between right, bottom, float and closed from the position picker', () => {
    const view = mountHost(null);
    const opener = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>('.mo-host-action.mo-host-desktop-only'),
    ).find((node) => (node.textContent ?? '').startsWith('面板'));
    if (opener === undefined) throw new Error('missing panel opener');
    interact(() => opener.click());
    const positionButton = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="panel-position-open"][data-panel="run"]',
    );
    if (positionButton === null) throw new Error('missing run position button');
    interact(() => positionButton.click());
    expect(view.container.querySelector('[data-testid="panel-position-picker"]')).not.toBeNull();
    expect(
      view.container.querySelector('[data-testid="panel-position-skeleton"]')?.getAttribute('data-placement'),
    ).toBe('right');

    const api = () => (window as Window & { workspaceHost?: import('./morrowHostLayout').WorkspaceHostApi }).workspaceHost;
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="panel-place-bottom"]')?.click());
    expect(api()?.getState().bottom).toContain('run');
    expect(api()?.getState().right).not.toContain('run');
    expect(
      view.container.querySelector('[data-testid="panel-position-skeleton"]')?.getAttribute('data-placement'),
    ).toBe('bottom');

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="panel-place-float"]')?.click());
    expect(api()?.getState().floating).toBe('run');
    expect(view.container.querySelector('.mo-host-floating')?.getAttribute('data-panel')).toBe('run');

    const dockRight = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>('.mo-host-floating-actions button'),
    ).find((node) => node.textContent === '停靠右栏');
    if (dockRight === undefined) throw new Error('missing dock-right button');
    interact(() => dockRight.click());
    expect(api()?.getState().floating).toBeNull();
    expect(api()?.getState().right).toContain('run');

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="panel-place-closed"]')?.click());
    expect(api()?.getState().right).not.toContain('run');
    expect(api()?.getState().floating).toBeNull();

    const back = view.container.querySelector<HTMLButtonElement>('[data-testid="panel-position-back"]');
    if (back === null) throw new Error('missing position back button');
    interact(() => back.click());
    expect(view.container.querySelector('.mo-host-menu-search')).not.toBeNull();
    const reopen = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="panel-position-open"][data-panel="run"]',
    );
    if (reopen === null) throw new Error('missing run position button after back');
    interact(() => reopen.click());
    const review = view.container.querySelector<HTMLButtonElement>('[data-testid="panel-layout-review"]');
    if (review === null) throw new Error('missing review layout button');
    interact(() => review.click());
    expect(api()?.getState().preset).toBe('review');
    expect(api()?.getState().activeRight).toBe('git');
    expect(view.container.querySelector('.mo-host-menu')).toBeNull();
    view.unmount();
  });

  it('exposes the infrastructure panels and opens run details from the menu', () => {
    const view = mountHost(null);
    const opener = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>('.mo-host-action.mo-host-desktop-only'),
    ).find((node) => (node.textContent ?? '').startsWith('面板'));
    if (opener === undefined) throw new Error('missing panel opener');
    interact(() => opener.click());
    const labels = Array.from(
      view.container.querySelectorAll<HTMLElement>('.mo-host-menu-label'),
    ).map((node) => node.textContent);
    expect(labels).toEqual([
      '文件工作台',
      '运行',
      '计划',
      '手稿',
      '目标与定时',
      '轨迹',
      '后台任务',
      '改动',
      '浏览器预览',
      '桌面投屏',
      '终端',
    ]);
    const run = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-host-menu-row'))
      .find((node) => (node.textContent ?? '').includes('运行'));
    if (run === undefined) throw new Error('missing run panel');
    interact(() => run.click());
    expect(view.container.querySelector('[data-panel="run"]')).not.toBeNull();
    const active = view.container.querySelector('.mo-host-tab.is-active');
    expect(active?.textContent).toContain('详情');
    view.unmount();
  });

  it('opens the command palette with Ctrl K and switches base panels there', () => {
    const view = mountHost(null);
    interact(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'k',
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      }));
    });
    const palette = view.container.querySelector<HTMLElement>('.mo-palette');
    expect(palette).not.toBeNull();
    const labels = Array.from(palette?.querySelectorAll<HTMLElement>('.mo-palette-label') ?? [])
      .map((node) => node.textContent);
    expect(labels).toContain('文件工作台');
    const run = Array.from(palette?.querySelectorAll<HTMLButtonElement>('.mo-palette-row') ?? [])
      .find((node) => (node.textContent ?? '').includes('运行'));
    if (run === undefined) throw new Error('missing run palette row');
    interact(() => run.click());
    expect(view.container.querySelector('[data-panel="run"]')).not.toBeNull();
    expect(view.container.querySelector('.mo-palette')).toBeNull();
    view.unmount();
  });

  it('keeps keyboard focus in the mobile sheet and closes it with Escape', () => {
    const media = {
      matches: true,
      addEventListener: () => {},
      removeEventListener: () => {},
    };
    const original = window.matchMedia;
    window.matchMedia = (() => media) as unknown as typeof window.matchMedia;
    const view = mountHost(null);
    try {
      const opener = view.container.querySelector<HTMLButtonElement>('.mo-host-desktop-only');
      if (opener === null) throw new Error('missing panel opener');
      interact(() => opener.focus());
      interact(() => {
        (window as Window & { workspaceHost?: { openPanel: (id: string) => void } }).workspaceHost?.openPanel('files');
      });
      const sheet = view.container.querySelector<HTMLElement>('.mo-host-sheet');
      expect(sheet).not.toBeNull();
      expect(document.activeElement?.classList.contains('mo-host-sheet-close')).toBe(true);
      interact(() => {
        document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      });
      expect(view.container.querySelector('.mo-host-sheet')).toBeNull();
      expect(document.activeElement).toBe(opener);
    } finally {
      view.unmount();
      window.matchMedia = original;
    }
  });

  it('closes the active panel from its own tab button', () => {
    const view = mountHost(null);
    const coding = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-host-preset')).find(
      (node) => node.textContent === '编程',
    );
    interact(() => coding?.click());
    expect(view.container.querySelector('[data-panel="files"]')).not.toBeNull();
    const active = view.container.querySelector<HTMLElement>('.mo-host-tab.is-active');
    const close = active?.querySelector<HTMLButtonElement>('.mo-host-tab-close');
    expect(close?.getAttribute('aria-label')).toBe('关闭');
    interact(() => close?.click());
    expect(view.container.querySelector('[data-panel="files"]')).toBeNull();
    view.unmount();
  });

  it('moves between panel tabs with the arrow keys', () => {
    const view = mountHost(null);
    const coding = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-host-preset')).find(
      (node) => node.textContent === '编程',
    );
    interact(() => coding?.click());
    const active = view.container.querySelector<HTMLElement>('.mo-host-tab.is-active');
    const tab = active?.querySelector<HTMLButtonElement>('.mo-host-tab-main');
    interact(() => {
      tab?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    });
    const next = view.container.querySelector('.mo-host-tab.is-active');
    expect(next?.textContent).toContain('改动');
    view.unmount();
  });

  it('shows the live width and the matching cursor while the right rail is dragged', () => {
    const view = mountHost(null);
    const coding = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-host-preset')).find(
      (node) => node.textContent === '编程',
    );
    interact(() => coding?.click());
    const body = view.container.querySelector<HTMLElement>('.mo-host-body');
    if (body === null) throw new Error('missing host body');
    body.getBoundingClientRect = () => ({
      width: 1200,
      height: 900,
      top: 0,
      left: 0,
      right: 1200,
      bottom: 900,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    });
    const grip = view.container.querySelector<HTMLElement>('.mo-host-resize-left');
    if (grip === null) throw new Error('missing right grip');
    interact(() => {
      grip.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 800, clientY: 400 }));
    });
    expect(document.body.classList.contains('mo-host-resizing-col')).toBe(true);
    interact(() => {
      window.dispatchEvent(new MouseEvent('pointermove', { clientX: 760, clientY: 400 }));
    });
    expect(view.container.querySelector('.mo-host-size-hint')?.textContent).toContain('460 px');
    interact(() => {
      window.dispatchEvent(new MouseEvent('pointerup', { clientX: 760, clientY: 400 }));
    });
    expect(view.container.querySelector('.mo-host-size-hint')).toBeNull();
    expect(document.body.classList.contains('mo-host-resizing')).toBe(false);
    expect(document.body.classList.contains('mo-host-resizing-col')).toBe(false);
    view.unmount();
  });

  it('resizes the right rail with the keyboard and restores it on double-click', () => {
    window.localStorage.clear();
    const view = mountHost(null);
    const coding = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-host-preset')).find(
      (node) => node.textContent === '编程',
    );
    interact(() => coding?.click());
    const body = view.container.querySelector<HTMLElement>('.mo-host-body');
    if (body === null) throw new Error('missing host body');
    body.getBoundingClientRect = () => ({
      width: 1200,
      height: 900,
      top: 0,
      left: 0,
      right: 1200,
      bottom: 900,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    });
    const grip = view.container.querySelector<HTMLElement>('.mo-host-resize-left');
    if (grip === null) throw new Error('missing right grip');
    expect(grip.getAttribute('aria-valuenow')).toBe('420');
    expect(grip.tabIndex).toBe(0);

    interact(() => {
      grip.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }));
    });
    expect(grip.getAttribute('aria-valuenow')).toBe('436');

    interact(() => {
      grip.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    });
    expect(grip.getAttribute('aria-valuenow')).toBe('420');
    view.unmount();
    window.localStorage.clear();
  });

  it('opens the browser preview from the panel menu', () => {
    window.localStorage.clear();
    const view = mountHost(null);
    const menu = Array.from(view.container.querySelectorAll<HTMLButtonElement>('button')).find(
      (node) => node.textContent?.trim().startsWith('面板') && node.classList.contains('mo-host-desktop-only'),
    );
    interact(() => menu?.click());
    const preview = Array.from(view.container.querySelectorAll<HTMLButtonElement>('button')).find(
      (node) => node.textContent?.includes('浏览器预览'),
    );
    interact(() => preview?.click());
    expect(view.container.querySelector('[data-testid="browser-panel"]')).not.toBeNull();
    expect(view.container.textContent).toContain('127.0.0.1:5173');
    view.unmount();
    window.localStorage.clear();
  });

  it('opens the preview first for a Coding session that already has an address', () => {
    window.localStorage.clear();
    writeBrowserUrl(DEMO_PRIMARY_ID, 'http://127.0.0.1:5173/');
    const view = mount(
      <MorrowHostShell
        model={{ ...demoModel(DEMO_PRIMARY_ID), workbench: 'coding' }}
        onNewSession={() => {}}
        onOpenSession={() => {}}
        onOpenSettings={() => {}}
        onLeave={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        onRenameSession={() => {}}
        onArchiveSession={() => {}}
        onDeleteSession={() => {}}
      />,
    );
    const active = view.container.querySelector('.mo-host-tab.is-active');
    expect(active?.textContent).toContain('浏览器');
    expect(view.container.querySelector('[data-testid="browser-panel"]')).not.toBeNull();
    view.unmount();
    window.localStorage.clear();
  });

  it('opens the manuscript tab and toggles right-rail fullscreen', () => {
    window.localStorage.clear();
    const view = mountHost(null);
    const tabs = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-host-tab-main'));
    const manuscriptTab = tabs.find((node) => node.textContent?.includes('手稿'));
    expect(manuscriptTab).toBeDefined();
    interact(() => manuscriptTab?.click());
    expect(view.container.querySelector('[data-panel="manuscript"]')).not.toBeNull();
    expect(view.container.textContent).toContain('复制 Markdown');

    const toggle = view.container.querySelector<HTMLButtonElement>('button[aria-label="全屏"]');
    expect(toggle).not.toBeNull();
    interact(() => toggle?.click());
    expect(view.container.querySelector('.mo-host-root')?.classList.contains('is-right-fullscreen')).toBe(true);
    const exit = view.container.querySelector<HTMLButtonElement>('button[aria-label="退出全屏"]');
    expect(exit).not.toBeNull();
    interact(() => exit?.click());
    expect(view.container.querySelector('.mo-host-root')?.classList.contains('is-right-fullscreen')).toBe(false);
    view.unmount();
    window.localStorage.clear();
  });

  it('moves a live Coding session to preview when the demo shell gives way', () => {
    window.localStorage.clear();
    writeBrowserUrl(DEMO_PRIMARY_ID, 'http://127.0.0.1:5173/');
    const host = (model: ReturnType<typeof demoModel>) => (
      <MorrowHostShell
        model={model}
        onNewSession={() => {}}
        onOpenSession={() => {}}
        onOpenSettings={() => {}}
        onLeave={() => {}}
        onSend={() => Promise.resolve(true)}
        onStop={() => Promise.resolve(true)}
        onRenameSession={() => {}}
        onArchiveSession={() => {}}
        onDeleteSession={() => {}}
      />
    );
    const view = mount(host(demoModel(DEMO_PRIMARY_ID)));
    view.rerender(host({ ...demoModel(DEMO_PRIMARY_ID), workbench: 'coding' }));
    const active = view.container.querySelector('.mo-host-tab.is-active');
    expect(active?.textContent).toContain('浏览器');
    expect(view.container.querySelector('[data-testid="browser-panel"]')).not.toBeNull();
    view.unmount();
    window.localStorage.clear();
  });
});
