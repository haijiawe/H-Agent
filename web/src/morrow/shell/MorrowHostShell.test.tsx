// 宿主与旧会话页共用同一条失败回合收尾条。这个测试只钉住宿主这一侧的接线：
// 不重新测 SessionStore 的状态机（那在 SessionView.test.tsx 里），只确认
// retryPrompt 会出现在对话列、三个按钮真的把动作交回调用方。
import { describe, expect, it, vi } from 'vitest';
import { MorrowHostShell } from './MorrowHostShell';
import { DEMO_PRIMARY_ID, demoModel } from '../shared/demo';
import { writeBrowserUrl } from '../../state/workspace/browser';
import { flush, interact, mount, typeInto } from '../../test/render';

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

  it('builds a free layout with multiple floating windows, drag, resize, saved layouts and import/export', async () => {
    localStorage.clear();
    const view = mountHost(null);
    const opener = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>('.mo-host-action.mo-host-desktop-only'),
    ).find((node) => (node.textContent ?? '').startsWith('面板'));
    if (opener === undefined) throw new Error('missing panel opener');
    interact(() => opener.click());
    const studioOpen = view.container.querySelector<HTMLButtonElement>('[data-testid="layout-studio-open"]');
    if (studioOpen === null) throw new Error('missing layout studio opener');
    interact(() => studioOpen.click());
    expect(view.container.querySelector('[data-testid="panel-position-picker"]')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="layout-zone-right"]')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="layout-zone-float"]')).not.toBeNull();
    // 高级调试项默认折叠，普通用户层只保留可视化摆放与布局保存。
    expect(view.container.querySelector('[data-testid="layout-advanced-panel"]')).toBeNull();
    expect(view.container.querySelector('[data-testid="layout-export-toggle"]')).toBeNull();
    const advancedToggle = view.container.querySelector<HTMLButtonElement>('[data-testid="layout-advanced-toggle"]');
    if (advancedToggle === null) throw new Error('missing advanced toggle');
    expect(advancedToggle.getAttribute('aria-expanded')).toBe('false');
    interact(() => advancedToggle.click());
    expect(advancedToggle.getAttribute('aria-expanded')).toBe('true');
    expect(view.container.querySelector('[data-testid="layout-advanced-panel"]')).not.toBeNull();

    const api = () => (window as Window & { workspaceHost?: import('./morrowHostLayout').WorkspaceHostApi }).workspaceHost;
    const chip = (id: string) =>
      view.container.querySelector<HTMLButtonElement>(`[data-testid="layout-panel-chip"][data-panel="${id}"]`);
    const place = (placement: string) => {
      const button = view.container.querySelector<HTMLButtonElement>(`[data-testid="panel-place-${placement}"]`);
      if (button === null) throw new Error(`missing place button ${placement}`);
      interact(() => button.click());
    };
    const floatPanel = (id: string) =>
      view.container.querySelector<HTMLElement>(`[data-testid="host-floating-panel"][data-panel="${id}"]`);

    interact(() => chip('run')?.click());
    place('float');
    expect(api()?.getState().floats.map((window) => window.id)).toContain('run');
    expect(floatPanel('run')?.querySelectorAll('[data-testid^="host-float-resize-"]').length).toBe(8);
    expect(view.container.querySelector('[data-testid="layout-float-editor"]')).not.toBeNull();

    interact(() => chip('plan')?.click());
    place('float');
    expect(api()?.getState().floats).toHaveLength(2);
    const runFloat = api()?.getState().floats.find((window) => window.id === 'run');
    const planFloat = api()?.getState().floats.find((window) => window.id === 'plan');
    expect(planFloat?.z).toBeGreaterThan(runFloat?.z ?? 0);

    // 几何输入框可精确摆放并限制在视口内。
    interact(() => chip('run')?.click());
    const widthInput = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-w"]');
    const xInput = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-x"]');
    const yInput = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-y"]');
    const heightInput = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-h"]');
    if (widthInput === null || xInput === null || yInput === null || heightInput === null) {
      throw new Error('missing float geometry inputs');
    }
    typeInto(xInput, '100');
    typeInto(yInput, '90');
    typeInto(widthInput, '400');
    typeInto(heightInput, '300');
    const moved = api()?.getState().floats.find((window) => window.id === 'run');
    expect([moved?.x, moved?.y, moved?.width, moved?.height]).toEqual([100, 90, 400, 300]);

    // 拖动标题栏移动窗口。
    const runElement = floatPanel('run');
    const header = runElement?.querySelector<HTMLElement>('.mo-host-floating-head');
    if (runElement === null || header === null || header === undefined) throw new Error('missing float window');
    interact(() => {
      header.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 120, clientY: 130 }));
      window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 175, clientY: 160 }));
      window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 175, clientY: 160 }));
    });
    const dragged = api()?.getState().floats.find((window) => window.id === 'run');
    expect(dragged?.x).toBe(155);
    expect(dragged?.y).toBe(120);
    expect(dragged?.z).toBeGreaterThan(planFloat?.z ?? 0);

    // 右下角手柄缩放窗口。
    const seHandle = floatPanel('run')?.querySelector<HTMLElement>('[data-testid="host-float-resize-se"]');
    if (seHandle === null || seHandle === undefined) throw new Error('missing se resize handle');
    interact(() => {
      seHandle.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 500, clientY: 420 }));
      window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 540, clientY: 450 }));
      window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 540, clientY: 450 }));
    });
    const resized = api()?.getState().floats.find((window) => window.id === 'run');
    expect(resized?.width).toBe(440);
    expect(resized?.height).toBe(330);

    // 拖动三栏尺寸滑杆。
    const rightSize = view.container.querySelector<HTMLInputElement>('[data-testid="layout-size-right"]');
    if (rightSize === null) throw new Error('missing right size slider');
    typeInto(rightSize, '320');
    expect(api()?.getState().sizes.right).toBe(320);

    // 保存自定义布局、应用、重命名、删除。
    const nameInput = view.container.querySelector<HTMLInputElement>('[data-testid="layout-name-input"]');
    if (nameInput === null) throw new Error('missing layout name input');
    typeInto(nameInput, '我的工作区');
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-save"]')?.click());
    expect(api()?.getState().savedLayouts.map((item) => item.name)).toEqual(['我的工作区']);
    expect(view.container.querySelectorAll('.mo-saved-layout')).toHaveLength(1);

    interact(() => chip('run')?.click());
    place('closed');
    expect(api()?.getState().floats.map((window) => window.id)).toEqual(['plan']);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-saved-apply"]')?.click());
    expect(api()?.getState().floats.map((window) => window.id).sort()).toEqual(['plan', 'run']);
    expect(api()?.getState().sizes.right).toBe(320);

    const renameButton = view.container.querySelector<HTMLButtonElement>('.mo-saved-layout button[title="重命名"]');
    if (renameButton === null) throw new Error('missing saved layout rename button');
    interact(() => renameButton.click());
    const renameInput = view.container.querySelector<HTMLInputElement>('[data-testid="layout-saved-rename-input"]');
    if (renameInput === null) throw new Error('missing saved layout rename input');
    typeInto(renameInput, '改名后的布局');
    interact(() => renameInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
    expect(api()?.getState().savedLayouts[0]?.name).toBe('改名后的布局');

    // 导出文本可用于再次导入。
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-export-toggle"]')?.click());
    await flush();
    const exportText = view.container.querySelector<HTMLTextAreaElement>('[data-testid="layout-export-text"]');
    if (exportText === null) throw new Error('missing export text');
    expect(exportText.value).toContain('"kind":"h-agent-host-layout"');
    const payload = JSON.parse(exportText.value) as {
      v: number;
      kind: string;
      snapshot: { right: string[]; activeRight: string | null; floats: unknown[]; bottom: string[]; bottomOpen: boolean };
      savedLayouts: { id: string; name: string }[];
    };
    payload.snapshot.right = ['files', 'run', 'plan'];
    payload.snapshot.activeRight = 'run';
    payload.snapshot.floats = [];
    payload.snapshot.bottom = [];
    payload.snapshot.bottomOpen = false;
    payload.savedLayouts = [];
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-import-toggle"]')?.click());
    const importText = view.container.querySelector<HTMLTextAreaElement>('[data-testid="layout-import-text"]');
    if (importText === null) throw new Error('missing import textarea');
    typeInto(importText, '{bad-json');
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-import-submit"]')?.click());
    expect(view.container.querySelector('.mo-layout-notice')?.textContent).toContain('导入失败');
    expect(api()?.getState().right).not.toEqual(['files', 'run', 'plan']);
    typeInto(importText, JSON.stringify(payload));
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-import-submit"]')?.click());
    expect(api()?.getState().right).toEqual(['files', 'run', 'plan']);
    expect(api()?.getState().floats).toHaveLength(0);
    expect(api()?.getState().activeRight).toBe('run');

    const savedDelete = view.container.querySelector<HTMLButtonElement>('.mo-saved-layout button[title="删除"]');
    if (savedDelete === null) throw new Error('missing saved layout delete button');
    interact(() => savedDelete.click());
    expect(api()?.getState().savedLayouts).toHaveLength(0);
    expect(view.container.querySelectorAll('.mo-saved-layout')).toHaveLength(0);

    const resetDefault = view.container.querySelector<HTMLButtonElement>('[data-testid="layout-reset-default"]');
    if (resetDefault === null) throw new Error('missing reset default button');
    interact(() => resetDefault.click());
    expect(api()?.getState().preset).toBe('general');
    expect(view.container.querySelector('[data-testid="panel-position-picker"]')).toBeNull();
    view.unmount();
  });

  it('reorders dock panels with buttons and drags a chip into a zone', () => {
    localStorage.clear();
    const view = mountHost(null);
    const opener = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>('.mo-host-action.mo-host-desktop-only'),
    ).find((node) => (node.textContent ?? '').startsWith('面板'));
    if (opener === undefined) throw new Error('missing panel opener');
    interact(() => opener.click());
    const studioOpen = view.container.querySelector<HTMLButtonElement>('[data-testid="layout-studio-open"]');
    if (studioOpen === null) throw new Error('missing layout studio opener');
    interact(() => studioOpen.click());
    const api = () => (window as Window & { workspaceHost?: import('./morrowHostLayout').WorkspaceHostApi }).workspaceHost;
    const initialRight = [...(api()?.getState().right ?? [])];
    expect(initialRight.length).toBeGreaterThan(1);

    const planChip = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="layout-panel-chip"][data-panel="plan"][data-zone="right"]',
    );
    if (planChip === null) throw new Error('missing plan chip in right dock');
    const planIndex = initialRight.indexOf('plan');
    if (planIndex > 0) {
      interact(() => planChip.click());
      const up = view.container.querySelector<HTMLButtonElement>('[data-testid="layout-order-up"]');
      if (up === null || up.disabled) throw new Error('order up unavailable');
      interact(() => up.click());
      expect(api()?.getState().right.indexOf('plan')).toBe(planIndex - 1);
      const down = view.container.querySelector<HTMLButtonElement>('[data-testid="layout-order-down"]');
      if (down === null || down.disabled) throw new Error('order down unavailable');
      interact(() => down.click());
      expect(api()?.getState().right.indexOf('plan')).toBe(planIndex);
    }

    const runChip = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="layout-panel-chip"][data-panel="run"][data-zone="right"]',
    );
    const floatZone = view.container.querySelector<HTMLElement>('[data-testid="layout-zone-float"]');
    if (runChip === null || floatZone === null) throw new Error('missing drag source or target');
    const store = new Map<string, string>();
    const dataTransfer = {
      effectAllowed: 'move',
      dropEffect: 'move',
      setData: (type: string, value: string) => store.set(type, value),
      getData: (type: string) => store.get(type) ?? '',
    };
    interact(() => {
      const start = new Event('dragstart', { bubbles: true, cancelable: true });
      Object.defineProperty(start, 'dataTransfer', { value: dataTransfer });
      runChip.dispatchEvent(start);
    });
    interact(() => {
      const over = new Event('dragover', { bubbles: true, cancelable: true });
      Object.defineProperty(over, 'dataTransfer', { value: dataTransfer });
      floatZone.dispatchEvent(over);
    });
    expect(floatZone.classList.contains('is-drop-target')).toBe(true);
    interact(() => {
      const drop = new Event('drop', { bubbles: true, cancelable: true });
      Object.defineProperty(drop, 'dataTransfer', { value: dataTransfer });
      floatZone.dispatchEvent(drop);
    });
    expect(api()?.getState().floats.map((window) => window.id)).toContain('run');
    expect(
      view.container.querySelector('[data-testid="layout-panel-chip"][data-panel="run"][data-zone="float"]'),
    ).not.toBeNull();

    // 拖到右栏已有面板之前，自动进入右栏并排到目标前面。
    const floatChip = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="layout-panel-chip"][data-panel="run"][data-zone="float"]',
    );
    const planChipAgain = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="layout-panel-chip"][data-panel="plan"][data-zone="right"]',
    );
    if (floatChip === null || planChipAgain === null) throw new Error('missing chips for reorder drag');
    store.clear();
    interact(() => {
      const start = new Event('dragstart', { bubbles: true, cancelable: true });
      Object.defineProperty(start, 'dataTransfer', { value: dataTransfer });
      floatChip.dispatchEvent(start);
    });
    interact(() => {
      const drop = new Event('drop', { bubbles: true, cancelable: true });
      Object.defineProperty(drop, 'dataTransfer', { value: dataTransfer });
      planChipAgain.dispatchEvent(drop);
    });
    const right = api()?.getState().right ?? [];
    expect(right.indexOf('run')).toBeGreaterThanOrEqual(0);
    expect(right.indexOf('run')).toBeLessThan(right.indexOf('plan'));
    expect(api()?.getState().floats.map((window) => window.id)).not.toContain('run');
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

describe('MorrowHostShell free canvas', () => {
  type HostApi = import('./morrowHostLayout').WorkspaceHostApi;
  const api = () =>
    (window as Window & { workspaceHost?: HostApi }).workspaceHost;

  const panelOpener = (container: HTMLElement): HTMLButtonElement => {
    const opener = Array.from(
      container.querySelectorAll<HTMLButtonElement>('.mo-host-action.mo-host-desktop-only'),
    ).find((node) => (node.textContent ?? '').startsWith('面板'));
    if (opener === undefined) throw new Error('missing panel opener');
    return opener;
  };

  it('toggles an unrestricted canvas from the header with every panel as a window', () => {
    window.localStorage.clear();
    const view = mountHost(null);
    const toggle = () => view.container.querySelector<HTMLButtonElement>('[data-testid="host-canvas-toggle"]');
    expect(toggle()?.textContent).toContain('自由画布');
    expect(toggle()?.getAttribute('aria-pressed')).toBe('false');
    expect(view.container.querySelector('.mo-host-right')).not.toBeNull();
    expect(view.container.querySelectorAll('[data-testid="host-floating-panel"]')).toHaveLength(0);

    interact(() => toggle()?.click());
    expect(api()?.getState().mode).toBe('canvas');
    expect(api()?.getState().right).toEqual([]);
    expect(api()?.getState().bottom).toEqual([]);
    expect(toggle()?.textContent).toContain('退出自由画布');
    expect(toggle()?.getAttribute('aria-pressed')).toBe('true');
    expect(view.container.querySelector('.mo-host-root')?.classList.contains('is-canvas')).toBe(true);
    expect(view.container.querySelector('.mo-host-right')).toBeNull();
    expect(view.container.querySelector('.mo-host-bottom')).toBeNull();
    expect(view.container.querySelectorAll('[data-testid="host-floating-panel"]')).toHaveLength(
      api()?.getState().floats.length ?? 0,
    );
    expect(view.container.querySelector('[data-testid="host-canvas-bar"]')).not.toBeNull();

    // The floating canvas bar stays above the windows: auto-tile, studio, exit.
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="host-canvas-autotile"]')?.click());
    expect(api()?.getState().floats.some((window) => window.maximized === true || window.minimized === true)).toBe(false);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="host-canvas-studio"]')?.click());
    expect(view.container.querySelector('[data-testid="layout-canvas"]')).not.toBeNull();
    interact(() => view.container.querySelector<HTMLButtonElement>('.mo-host-menu-scrim')?.click());
    expect(view.container.querySelector('[data-testid="host-canvas-bar"]')).not.toBeNull();
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="host-canvas-exit"]')?.click());
    expect(api()?.getState().mode).toBe('dock');
    expect(view.container.querySelector('[data-testid="host-canvas-bar"]')).toBeNull();
    expect(view.container.querySelector('.mo-host-right')).not.toBeNull();

    // Entering again, the right-rail shortcut leaves canvas mode.
    interact(() => toggle()?.click());
    const rightToggle = view.container.querySelector<HTMLButtonElement>('.mo-host-right-toggle');
    interact(() => rightToggle?.click());
    expect(api()?.getState().mode).toBe('dock');
    expect(view.container.querySelector('.mo-host-right')).not.toBeNull();
    expect(view.container.querySelectorAll('[data-testid="host-floating-panel"]')).toHaveLength(0);

    interact(() => toggle()?.click());
    expect(api()?.getState().mode).toBe('canvas');
    interact(() => toggle()?.click());
    expect(api()?.getState().mode).toBe('dock');
    expect(api()?.getState().floats).toEqual([]);
    expect(toggle()?.textContent).toContain('自由画布');
    view.unmount();
    window.localStorage.clear();
  });

  it('drag-snaps, maximizes, locks, restacks, minimizes and closes canvas windows', () => {
    window.localStorage.clear();
    const view = mountHost(null);
    const toggle = () => view.container.querySelector<HTMLButtonElement>('[data-testid="host-canvas-toggle"]');
    interact(() => toggle()?.click());
    const floatPanel = (id: string) =>
      view.container.querySelector<HTMLElement>(`[data-testid="host-floating-panel"][data-panel="${id}"]`);
    const runWindow = (id = 'run') => api()?.getState().floats.find((window) => window.id === id);

    // Grid snapping: drag by an off-grid delta rounds into 10px cells.
    interact(() => api()?.setSnap(10, false));
    const base = runWindow();
    const runHeader = floatPanel('run')?.querySelector<HTMLElement>('.mo-host-floating-head');
    if (base === undefined || runHeader === null || runHeader === undefined) {
      throw new Error('missing run canvas window');
    }
    const expectedX = Math.max(0, Math.min(
      Math.round((base.x + 37) / 10) * 10,
      window.innerWidth - base.width,
    ));
    const expectedY = Math.max(0, Math.min(
      Math.round((base.y + 23) / 10) * 10,
      window.innerHeight - base.height,
    ));
    interact(() => {
      runHeader.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 200, clientY: 200 }));
      window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 237, clientY: 223 }));
      window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 237, clientY: 223 }));
    });
    expect(runWindow()?.x).toBe(expectedX);
    expect(runWindow()?.y).toBe(expectedY);

    // Maximize fills the viewport, hides resize grips and restores the windowed rect.
    const maximizedX = runWindow()?.x;
    interact(() => floatPanel('run')?.querySelector<HTMLButtonElement>('[data-testid="host-float-maximize"]')?.click());
    expect(runWindow()?.maximized).toBe(true);
    const maximizedPanel = floatPanel('run');
    expect(maximizedPanel?.getAttribute('data-maximized')).toBe('true');
    expect(maximizedPanel?.classList.contains('is-maximized')).toBe(true);
    expect(maximizedPanel?.style.left).toBe('8px');
    expect(maximizedPanel?.style.top).toBe('8px');
    expect(maximizedPanel?.querySelectorAll('[data-testid^="host-float-resize-"]')).toHaveLength(0);
    interact(() => floatPanel('run')?.querySelector<HTMLButtonElement>('[data-testid="host-float-maximize"]')?.click());
    expect(runWindow()?.maximized).toBe(false);
    expect(runWindow()?.x).toBe(maximizedX);
    expect(floatPanel('run')?.querySelectorAll('[data-testid^="host-float-resize-"]')).toHaveLength(8);

    // Double-clicking the title bar toggles maximize as well.
    const headerForDoubleClick = floatPanel('run')?.querySelector<HTMLElement>('.mo-host-floating-head');
    interact(() => headerForDoubleClick?.dispatchEvent(new MouseEvent('dblclick', { bubbles: true })));
    expect(runWindow()?.maximized).toBe(true);
    interact(() => floatPanel('run')?.querySelector<HTMLElement>('.mo-host-floating-head')?.dispatchEvent(
      new MouseEvent('dblclick', { bubbles: true }),
    ));
    expect(runWindow()?.maximized).toBe(false);

    // Locking freezes geometry, hides grips and ignores header drags.
    interact(() => floatPanel('run')?.querySelector<HTMLButtonElement>('[data-testid="host-float-lock"]')?.click());
    expect(runWindow()?.locked).toBe(true);
    expect(floatPanel('run')?.getAttribute('data-locked')).toBe('true');
    expect(floatPanel('run')?.querySelectorAll('[data-testid^="host-float-resize-"]')).toHaveLength(0);
    const lockedRect = { x: runWindow()?.x, y: runWindow()?.y };
    const lockedHeader = floatPanel('run')?.querySelector<HTMLElement>('.mo-host-floating-head');
    interact(() => {
      lockedHeader?.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 100, clientY: 100 }));
      window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 180, clientY: 160 }));
      window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 180, clientY: 160 }));
    });
    expect({ x: runWindow()?.x, y: runWindow()?.y }).toEqual(lockedRect);
    interact(() => floatPanel('run')?.querySelector<HTMLButtonElement>('[data-testid="host-float-lock"]')?.click());
    expect(runWindow()?.locked).toBe(false);
    expect(floatPanel('run')?.querySelectorAll('[data-testid^="host-float-resize-"]')).toHaveLength(8);

    // Stacking buttons send the window to the back and back to the front.
    interact(() => floatPanel('run')?.querySelector<HTMLButtonElement>('[data-testid="host-float-back"]')?.click());
    expect(runWindow()?.z).toBe(1);
    interact(() => floatPanel('run')?.querySelector<HTMLButtonElement>('[data-testid="host-float-front"]')?.click());
    expect(runWindow()?.z).toBe(Math.max(...(api()?.getState().floats.map((window) => window.z) ?? [0])));

    // Minimizing hides the window and leaves a restore chip in the tray.
    interact(() => floatPanel('run')?.querySelector<HTMLButtonElement>('[data-testid="host-float-minimize"]')?.click());
    expect(runWindow()?.minimized).toBe(true);
    expect(floatPanel('run')).toBeNull();
    expect(view.container.querySelector('[data-testid="host-canvas-tray"]')).not.toBeNull();
    const restore = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="host-canvas-restore"][data-panel="run"]',
    );
    interact(() => restore?.click());
    expect(runWindow()?.minimized).toBe(false);
    expect(floatPanel('run')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="host-canvas-tray"]')).toBeNull();

    // Closing a canvas window keeps canvas mode; reopening yields a window, not a dock tab.
    interact(() => floatPanel('run')?.querySelector<HTMLButtonElement>('[data-testid="host-float-close"]')?.click());
    expect(api()?.getState().mode).toBe('canvas');
    expect(floatPanel('run')).toBeNull();
    interact(() => api()?.openPanel('run'));
    expect(floatPanel('run')).not.toBeNull();
    expect(api()?.getState().right).toEqual([]);
    expect(api()?.getState().bottom).toEqual([]);
    view.unmount();
    window.localStorage.clear();
  });

  it('drives the visual canvas editor: palette, drag scaling, slots, flags, snap and saved canvas', async () => {
    window.localStorage.clear();
    const view = mountHost(null);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="host-canvas-toggle"]')?.click());
    interact(() => panelOpener(view.container).click());
    const studioOpen = view.container.querySelector<HTMLButtonElement>('[data-testid="layout-studio-open"]');
    interact(() => studioOpen?.click());
    expect(view.container.querySelector('[data-testid="layout-canvas"]')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="layout-zone-right"]')).toBeNull();
    expect(view.container.querySelector('[data-testid="layout-mode-dock"]')?.getAttribute('aria-pressed')).toBe('false');
    expect(view.container.querySelector('[data-testid="layout-enter-canvas"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(view.container.querySelectorAll('[data-testid="layout-canvas-window"]')).toHaveLength(
      api()?.getState().floats.length ?? 0,
    );
    expect(view.container.querySelectorAll('[data-testid="layout-canvas-item"]')).toHaveLength(
      api()?.getState().floats.length ?? 0,
    );

    const selectRun = () => {
      const item = view.container.querySelector<HTMLButtonElement>(
        '[data-testid="layout-canvas-item"][data-panel="run"]',
      );
      if (item === null) throw new Error('missing run canvas item');
      interact(() => item.click());
    };
    selectRun();
    expect(view.container.querySelector('[data-testid="layout-float-editor"]')).toBeNull();

    // Quick left half places the selected window in the left half of the viewport.
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-slot-left"]')?.click());
    const width = window.innerWidth;
    const height = window.innerHeight;
    const halfWidth = Math.floor((width - 20 - 10) / 2);
    expect(api()?.getState().floats.find((window) => window.id === 'run')).toMatchObject({
      x: 10,
      y: 10,
      width: halfWidth,
      height: height - 20,
    });

    // 高级调试项默认折叠；展开后才能改吸附、锁定与坐标。
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-advanced-toggle"]')?.click());
    expect(view.container.querySelector('[data-testid="layout-float-editor"]')).not.toBeNull();
    // Snap settings are editable from the canvas inspector.
    const snapEdges = view.container.querySelector<HTMLInputElement>('[data-testid="layout-snap-edges"]');
    const gridSize = view.container.querySelector<HTMLInputElement>('[data-testid="layout-grid-size"]');
    if (snapEdges === null || gridSize === null) throw new Error('missing snap settings');
    expect(snapEdges.checked).toBe(true);
    interact(() => snapEdges.click());
    expect(api()?.getState().snapEdges).toBe(false);
    typeInto(gridSize, '20');
    expect(api()?.getState().gridSize).toBe(20);
    interact(() => api()?.setSnap(0, false));

    // Dragging a canvas thumbnail moves the real window; the thumbnail scale maps to viewport px.
    const stage = view.container.querySelector<HTMLElement>('[data-testid="layout-canvas"]');
    const canvasWindow = () =>
      view.container.querySelector<HTMLElement>('[data-testid="layout-canvas-window"][data-panel="run"]');
    if (stage === null) throw new Error('missing canvas stage');
    // Shrink the window through the inspector first so it has room to move vertically.
    const boxW = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-w"]');
    const boxH = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-h"]');
    const boxX = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-x"]');
    const boxY = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-y"]');
    if (boxW === null || boxH === null || boxX === null || boxY === null) {
      throw new Error('missing canvas geometry inputs');
    }
    typeInto(boxW, '400');
    typeInto(boxH, '300');
    typeInto(boxX, '100');
    typeInto(boxY, '100');
    const base = api()?.getState().floats.find((window) => window.id === 'run');
    if (base === undefined) throw new Error('missing run float');
    expect([base.x, base.y, base.width, base.height]).toEqual([100, 100, 400, 300]);
    interact(() => {
      canvasWindow()?.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 100, clientY: 100 }));
      window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 130, clientY: 125 }));
      window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 130, clientY: 125 }));
    });
    expect(api()?.getState().floats.find((window) => window.id === 'run')).toMatchObject({
      x: base.x + 30,
      y: base.y + 25,
    });
    stage.getBoundingClientRect = () => ({
      width: width / 2,
      height: height / 2,
      top: 0,
      left: 0,
      right: width / 2,
      bottom: height / 2,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    });
    const scaledBase = api()?.getState().floats.find((window) => window.id === 'run');
    if (scaledBase === undefined) throw new Error('missing run float before scaled drag');
    interact(() => {
      canvasWindow()?.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 100, clientY: 100 }));
      window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 115, clientY: 110 }));
      window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 115, clientY: 110 }));
    });
    expect(api()?.getState().floats.find((window) => window.id === 'run')).toMatchObject({
      x: scaledBase.x + 30,
      y: scaledBase.y + 20,
    });

    // Window flags in the inspector stay in sync with the canvas.
    selectRun();
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-minimize"]')?.click());
    expect(api()?.getState().floats.find((window) => window.id === 'run')?.minimized).toBe(true);
    expect(canvasWindow()).toBeNull();
    expect(
      view.container.querySelector('[data-testid="layout-canvas-item"][data-panel="run"]')?.classList.contains('is-minimized'),
    ).toBe(true);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-restore"]')?.click());
    expect(api()?.getState().floats.find((window) => window.id === 'run')?.minimized).toBe(false);
    expect(canvasWindow()).not.toBeNull();

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-maximize"]')?.click());
    expect(api()?.getState().floats.find((window) => window.id === 'run')?.maximized).toBe(true);
    expect(canvasWindow()?.getAttribute('data-maximized')).toBe('true');
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-maximize"]')?.click());
    expect(api()?.getState().floats.find((window) => window.id === 'run')?.maximized).toBe(false);

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-lock"]')?.click());
    expect(api()?.getState().floats.find((window) => window.id === 'run')?.locked).toBe(true);
    const lockedX = view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-x"]');
    expect(lockedX?.disabled).toBe(true);
    const lockedBase = api()?.getState().floats.find((window) => window.id === 'run');
    interact(() => {
      canvasWindow()?.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientX: 100, clientY: 100 }));
      window.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientX: 160, clientY: 140 }));
      window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true, clientX: 160, clientY: 140 }));
    });
    expect(api()?.getState().floats.find((window) => window.id === 'run')).toMatchObject({
      x: lockedBase?.x,
      y: lockedBase?.y,
    });
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-lock"]')?.click());
    expect(view.container.querySelector<HTMLInputElement>('[data-testid="layout-float-x"]')?.disabled).toBe(false);

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-back"]')?.click());
    expect(api()?.getState().floats.find((window) => window.id === 'run')?.z).toBe(1);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-front"]')?.click());
    expect(api()?.getState().floats.at(-1)?.id).toBe('run');

    // Closing and re-adding through the palette keeps the panel as a canvas window.
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-close-window"]')?.click());
    expect(api()?.getState().floats.some((window) => window.id === 'run')).toBe(false);
    const addRun = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="layout-add-panel"][data-panel="run"]',
    );
    expect(addRun).not.toBeNull();
    interact(() => addRun?.click());
    expect(api()?.getState().floats.some((window) => window.id === 'run')).toBe(true);
    expect(api()?.getState().mode).toBe('canvas');

    // Auto-tile resets maximize/minimize while preserving the user's windows.
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-float-maximize"]')?.click());
    expect(api()?.getState().floats.find((window) => window.id === 'run')?.maximized).toBe(true);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-auto-tile"]')?.click());
    expect(api()?.getState().floats.every((window) => window.maximized !== true && window.minimized !== true)).toBe(true);

    // Saved layouts remember canvas mode and render a canvas skeleton thumbnail.
    const nameInput = view.container.querySelector<HTMLInputElement>('[data-testid="layout-name-input"]');
    if (nameInput === null) throw new Error('missing layout name input');
    typeInto(nameInput, '自由画布方案');
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-save"]')?.click());
    const saved = api()?.getState().savedLayouts.at(-1);
    expect(saved?.snapshot.mode).toBe('canvas');
    expect(saved?.snapshot.floats.length).toBeGreaterThan(0);
    expect(
      view.container.querySelector('.mo-saved-layout [data-testid="panel-position-skeleton"]')?.getAttribute('data-mode'),
    ).toBe('canvas');

    // Leaving canvas returns to dock editing; applying the saved canvas restores free windows.
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-exit-canvas"]')?.click());
    expect(api()?.getState().mode).toBe('dock');
    expect(view.container.querySelector('[data-testid="layout-zone-right"]')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="layout-canvas"]')).toBeNull();
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="layout-saved-apply"]')?.click());
    expect(api()?.getState().mode).toBe('canvas');
    expect(view.container.querySelector('[data-testid="layout-canvas"]')).not.toBeNull();
    expect(view.container.querySelectorAll('[data-testid="layout-canvas-window"]').length).toBeGreaterThan(0);
    await flush();
    view.unmount();
    window.localStorage.clear();
  });
});
