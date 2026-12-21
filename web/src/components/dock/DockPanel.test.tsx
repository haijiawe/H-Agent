import { afterEach, describe, expect, it, vi } from 'vitest';
import { useState } from 'react';
import type { ReactNode } from 'react';
import { interact, mount, type Mounted } from '../../test/render';
import { DockPanel, type DockTab } from './DockPanel';
import { pluginRuntime } from '../../plugins/runtime';
import type { AgentClient } from '../../api/core/client';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

interface HarnessProps {
  tabs: readonly DockTab[];
  initialActive: DockTab;
  files?: ReactNode;
  terminal?: ReactNode;
  manuscript?: ReactNode;
  plan?: ReactNode;
  presents?: ReactNode;
  details?: ReactNode;
  browser?: ReactNode;
  desktop?: ReactNode;
  planSummary?: ReactNode;
  onClose?: () => void;
  onActiveChange?: (next: DockTab) => void;
  onFullscreenChange?: (next: boolean) => void;
  overlay?: boolean;
}

// A controlled harness: it owns active/fullscreen like the real host, so clicks
// and keys actually move the panel instead of testing a frozen prop.
function Harness(props: HarnessProps) {
  const [active, setActive] = useState<DockTab>(props.initialActive);
  const [fullscreen, setFullscreen] = useState(false);
  return (
    <DockPanel
      sessionId="s1"
      tabs={props.tabs}
      active={active}
      onActiveChange={(next) => {
        props.onActiveChange?.(next);
        setActive(next);
      }}
      fullscreen={fullscreen}
      onFullscreenChange={(next) => {
        props.onFullscreenChange?.(next);
        setFullscreen(next);
      }}
      overlay={props.overlay}
      onClose={props.onClose ?? (() => undefined)}
      files={props.files ?? <div>文件页</div>}
      terminal={props.terminal}
      manuscript={props.manuscript}
      plan={props.plan}
      presents={props.presents}
      details={props.details}
      browser={props.browser}
      desktop={props.desktop}
      planSummary={props.planSummary}
    />
  );
}

describe('DockPanel', () => {
  it('renders a tablist with every allowed tab in order and marks the active one', () => {
    live = mount(
      <Harness
        tabs={['files', 'terminal', 'manuscript']}
        initialActive="terminal"
        files={<div />}
        terminal={<div />}
        manuscript={<div />}
      />,
    );
    const container = live.container;

    expect(container.querySelector('[data-testid="dock-panel"]')).not.toBeNull();
    expect(container.querySelector('[role="tablist"]')).not.toBeNull();

    const tabs = [...container.querySelectorAll('[role="tab"]')];
    expect(tabs.map((tab) => tab.getAttribute('data-testid'))).toEqual([
      'dock-tab-files',
      'dock-tab-terminal',
      'dock-tab-manuscript',
    ]);
    const labels = tabs.map((tab) => tab.querySelector('.dock-tab-label')?.textContent);
    expect(labels).toEqual(['工作区', '终端', '手稿']);

    const activeTab = container.querySelector('[data-testid="dock-tab-terminal"]') as HTMLElement;
    expect(activeTab.getAttribute('aria-selected')).toBe('true');
    expect(activeTab.getAttribute('tabindex')).toBe('0');
    expect(activeTab.getAttribute('aria-controls')).toBe('dock-panel-terminal');
    const panel = container.querySelector('[data-testid="dock-tabpanel-terminal"]') as HTMLElement;
    expect(panel.getAttribute('role')).toBe('tabpanel');
    expect(panel.getAttribute('aria-labelledby')).toBe('dock-tab-terminal');
  });

  it('carries a plan tab next to the work area and terminal', () => {
    live = mount(
      <Harness
        tabs={['files', 'plan', 'terminal']}
        initialActive="files"
        files={<div>工作区</div>}
        plan={<div data-testid="plan-body">计划页</div>}
        terminal={<div>终端</div>}
      />,
    );
    const container = live.container;
    expect(container.querySelector('[data-testid="dock-tab-plan"] .dock-tab-label')?.textContent).toBe('计划');

    interact(() => (container.querySelector('[data-testid="dock-tab-plan"]') as HTMLElement).click());
    expect(container.querySelector('[data-testid="dock-tab-plan"]')?.getAttribute('aria-selected')).toBe('true');
    expect(container.querySelector('[data-testid="plan-body"]')).not.toBeNull();
  });

  it('carries a browser tab after the declared panels', () => {
    live = mount(
      <Harness
        tabs={['files', 'plan', 'browser', 'terminal']}
        initialActive="files"
        files={<div>工作区</div>}
        browser={<div data-testid="browser-body">浏览器页</div>}
        terminal={<div>终端</div>}
      />,
    );
    const container = live.container;
    expect(container.querySelector('[data-testid="dock-tab-browser"] .dock-tab-label')?.textContent).toBe(
      '浏览器',
    );

    interact(() => (container.querySelector('[data-testid="dock-tab-browser"]') as HTMLElement).click());
    expect(container.querySelector('[data-testid="dock-tab-browser"]')?.getAttribute('aria-selected')).toBe(
      'true',
    );
    expect(container.querySelector('[data-testid="browser-body"]')).not.toBeNull();
  });

  it('carries a read-only desktop tab after the browser', () => {
    live = mount(
      <Harness
        tabs={['files', 'browser', 'desktop']}
        initialActive="files"
        files={<div>工作区</div>}
        desktop={<div data-testid="desktop-body">桌面投屏</div>}
      />,
    );
    const container = live.container;
    expect(container.querySelector('[data-testid="dock-tab-desktop"] .dock-tab-label')?.textContent).toBe(
      '桌面',
    );
    interact(() => (container.querySelector('[data-testid="dock-tab-desktop"]') as HTMLElement).click());
    expect(container.querySelector('[data-testid="dock-tab-desktop"]')?.getAttribute('aria-selected')).toBe(
      'true',
    );
    expect(container.querySelector('[data-testid="desktop-body"]')).not.toBeNull();
  });

  it('carries a details tab for session facts next to the delivery page', () => {
    live = mount(
      <Harness
        tabs={['files', 'plan', 'presents', 'details', 'browser']}
        initialActive="files"
        files={<div>工作区</div>}
        details={<div data-testid="details-body">会话详情</div>}
      />,
    );
    const container = live.container;
    expect(container.querySelector('[data-testid="dock-tab-details"] .dock-tab-label')?.textContent).toBe(
      '详情',
    );

    interact(() => (container.querySelector('[data-testid="dock-tab-details"]') as HTMLElement).click());
    expect(container.querySelector('[data-testid="dock-tab-details"]')?.getAttribute('aria-selected')).toBe(
      'true',
    );
    expect(container.querySelector('[data-testid="details-body"]')).not.toBeNull();
  });

  it('carries a plan summary above the other tabs and yields it to the full plan page', () => {
    live = mount(
      <Harness
        tabs={['files', 'plan', 'terminal']}
        initialActive="files"
        files={<div>工作区</div>}
        terminal={<div>终端</div>}
        plan={<div data-testid="plan-body">计划页</div>}
        planSummary={<div data-testid="plan-summary">1 / 3 · 规划中</div>}
      />,
    );
    const container = live.container;
    expect(container.querySelector('[data-testid="plan-summary"]')).not.toBeNull();

    interact(() => (container.querySelector('[data-testid="dock-tab-terminal"]') as HTMLElement).click());
    expect(container.querySelector('[data-testid="plan-summary"]')).not.toBeNull();

    interact(() => (container.querySelector('[data-testid="dock-tab-plan"]') as HTMLElement).click());
    expect(container.querySelector('[data-testid="plan-summary"]')).toBeNull();
    expect(container.querySelector('[data-testid="plan-body"]')).not.toBeNull();

    interact(() => (container.querySelector('[data-testid="dock-tab-files"]') as HTMLElement).click());
    expect(container.querySelector('[data-testid="plan-summary"]')).not.toBeNull();
  });

  it('moves focus and selection with Arrow/Home/End (roving tabindex, wrapping)', () => {
    const changes: DockTab[] = [];
    live = mount(
      <Harness
        tabs={['files', 'terminal', 'manuscript']}
        initialActive="files"
        onActiveChange={(next) => changes.push(next)}
      />,
    );
    const container = live.container;
    const tablist = container.querySelector('[role="tablist"]') as HTMLElement;

    expect(container.querySelector('[data-testid="dock-tab-files"]')?.getAttribute('tabindex')).toBe('0');
    expect(container.querySelector('[data-testid="dock-tab-terminal"]')?.getAttribute('tabindex')).toBe('-1');

    interact(() => {
      tablist.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    });
    expect(changes).toEqual(['terminal']);
    expect(document.activeElement).toBe(container.querySelector('[data-testid="dock-tab-terminal"]'));

    interact(() => {
      tablist.dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true }));
    });
    expect(changes[changes.length - 1]).toBe('manuscript');

    // From the last tab, ArrowRight wraps to the first.
    interact(() => {
      tablist.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    });
    expect(changes[changes.length - 1]).toBe('files');

    // From the first tab, ArrowLeft wraps to the last.
    interact(() => {
      tablist.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }));
    });
    expect(changes[changes.length - 1]).toBe('manuscript');

    interact(() => {
      tablist.dispatchEvent(new KeyboardEvent('keydown', { key: 'Home', bubbles: true }));
    });
    expect(changes[changes.length - 1]).toBe('files');
  });

  it('keeps a visited panel mounted (hidden) when switching away and lazily skips unvisited ones', () => {
    let drafts = 0;
    function Draft() {
      drafts += 1;
      return <input data-testid="files-input" defaultValue="草稿" />;
    }

    live = mount(
      <Harness
        tabs={['files', 'terminal', 'manuscript']}
        initialActive="files"
        files={<Draft />}
        terminal={<div data-testid="terminal-body">终端</div>}
      />,
    );
    const container = live.container;

    // 未访问：终端面板还没挂载，files 挂载了一次。
    expect(container.querySelector('[data-testid="dock-tabpanel-terminal"]')).toBeNull();
    expect(drafts).toBe(1);

    interact(() => (container.querySelector('[data-testid="dock-tab-terminal"]') as HTMLElement).click());

    const filesPanel = container.querySelector('[data-testid="dock-tabpanel-files"]') as HTMLElement;
    const terminalPanel = container.querySelector('[data-testid="dock-tabpanel-terminal"]') as HTMLElement;
    // 切走不是卸载：文件面板仍在 DOM 里，只是 hidden。
    expect(filesPanel).not.toBeNull();
    expect(filesPanel.hidden).toBe(true);
    expect(terminalPanel.hidden).toBe(false);
    // 草稿还在，正是「保持挂载」的意义；而且没有重新挂载。
    expect((container.querySelector('[data-testid="files-input"]') as HTMLInputElement).value).toBe('草稿');
    expect(drafts).toBe(1);

    // 切回文件：终端也被保住了。
    interact(() => (container.querySelector('[data-testid="dock-tab-files"]') as HTMLElement).click());
    expect((container.querySelector('[data-testid="dock-tabpanel-terminal"]') as HTMLElement).hidden).toBe(true);
    expect(container.querySelector('[data-testid="terminal-body"]')).not.toBeNull();
  });

  it('says a panel is not wired yet instead of drawing blank, and the tab stays clickable', () => {
    live = mount(<Harness tabs={['files', 'terminal']} initialActive="files" />);
    const container = live.container;

    interact(() => (container.querySelector('[data-testid="dock-tab-terminal"]') as HTMLElement).click());

    const panel = container.querySelector('[data-testid="dock-tabpanel-terminal"]') as HTMLElement;
    expect(panel.textContent).toContain('这个面板还没接上');
    expect(container.querySelector('[data-testid="dock-tab-terminal"]')?.getAttribute('aria-selected')).toBe('true');
  });

  it('draws an honest line when the workbench declares no panels', () => {
    live = mount(<Harness tabs={[]} initialActive="files" />);
    expect(live.container.querySelector('[data-testid="dock-panel"]')?.textContent).toContain(
      '这个工作台没有声明可用的面板',
    );
    expect(live.container.querySelector('[role="tab"]')).toBeNull();
  });

  it('corrects an active tab the pack no longer allows without crashing', () => {
    const onActiveChange = vi.fn();
    live = mount(
      <DockPanel
        sessionId="s1"
        tabs={['files', 'terminal']}
        active="manuscript"
        onActiveChange={onActiveChange}
        fullscreen={false}
        onFullscreenChange={() => undefined}
        onClose={() => undefined}
        files={<div>文件页</div>}
      />,
    );
    const container = live.container;

    expect(onActiveChange).toHaveBeenCalledTimes(1);
    expect(onActiveChange).toHaveBeenCalledWith('files');
    // The first allowed panel is what is drawn, and it is marked selected.
    expect(container.querySelector('[data-testid="dock-tabpanel-files"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="dock-tab-files"]')?.getAttribute('aria-selected')).toBe('true');
  });

  it('reports fullscreen intent with aria-pressed and title, and closes on the close button', () => {
    const onFullscreenChange = vi.fn();
    const onClose = vi.fn();
    live = mount(
      <Harness
        tabs={['files']}
        initialActive="files"
        onFullscreenChange={onFullscreenChange}
        onClose={onClose}
      />,
    );
    const container = live.container;

    const fullscreen = container.querySelector('[data-testid="dock-fullscreen"]') as HTMLElement;
    expect(fullscreen.getAttribute('aria-pressed')).toBe('false');
    expect(fullscreen.getAttribute('title')).toBe('全屏');
    interact(() => fullscreen.click());
    expect(onFullscreenChange).toHaveBeenCalledWith(true);
    expect((container.querySelector('[data-testid="dock-fullscreen"]') as HTMLElement).getAttribute('aria-pressed')).toBe('true');
    expect((container.querySelector('[data-testid="dock-fullscreen"]') as HTMLElement).getAttribute('title')).toBe('退出全屏');

    const close = container.querySelector('[data-testid="dock-close"]') as HTMLElement;
    expect(close.getAttribute('title')).toBe('收起右栏');
    interact(() => close.click());
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('a slide-over has no fullscreen action but keeps every tab named', () => {
    live = mount(
      <Harness
        tabs={['files', 'plan', 'presents', 'terminal', 'browser']}
        initialActive="files"
        overlay
      />,
    );
    const container = live.container;
    // Fullscreen means "take the other columns' width"; a slide-over already
    // covers them, so the action would do nothing.
    expect(container.querySelector('[data-testid="dock-fullscreen"]')).toBeNull();
    const tabs = [...container.querySelectorAll('[role="tab"]')];
    expect(tabs.map((tab) => tab.getAttribute('aria-label'))).toEqual([
      '工作区',
      '计划',
      '交付',
      '终端',
      '浏览器',
    ]);
    // The label stays in the DOM for the desktop layout; the phone rule hides
    // it visually, and the accessible name above survives that.
    expect(tabs[0]?.getAttribute('title')).toBe('工作区');
  });

  it('renders plugin right-dock tabs and scopes custom titles to the matching tab id', async () => {
    const api = {
      baseUrl: 'http://127.0.0.1:1',
      callPlugin: async () => ({ output: '{}', isError: false }),
      pluginRoute: async () => new Response('{}'),
    } as unknown as AgentClient;
    await pluginRuntime.registerModule({ id: 'acme', name: 'Acme' }, api, {
      activate(ctx) {
        ctx.registerSlot('sidebar.right.pane.tab', {
          id: 'hub',
          label: '线路',
          title: '线路',
          icon: '◎',
          order: 10,
          render: () => <div data-testid="hub-pane">hub</div>,
        });
        ctx.registerSlot('sidebar.right.tab.document', {
          id: 'guide',
          label: '说明',
          icon: '▤',
          order: 30,
          render: () => <div data-testid="guide-pane">guide</div>,
        });
        ctx.registerSlot('sidebar.right.pane.title', {
          id: 'hub',
          render: (props) => <span data-testid="hub-title">{String(props.tabId)}</span>,
        });
      },
    });
    try {
      live = mount(<Harness tabs={['files']} initialActive="files" />);
      const container = live.container;
      const tabs = [...container.querySelectorAll('[role="tab"]')];
      expect(tabs.map((tab) => tab.getAttribute('data-testid'))).toEqual([
        'dock-tab-files',
        'dock-tab-plugin:acme:hub',
        'dock-tab-plugin:acme:guide',
      ]);
      expect(container.querySelector('[data-testid="hub-title"]')?.textContent).toBe('hub');
      expect(tabs[2]?.querySelector('.dock-tab-label')?.textContent).toBe('说明');
      expect(tabs[2]?.querySelector('[data-testid="hub-title"]')).toBeNull();
      const hubTab = tabs[1] as HTMLElement;
      interact(() => hubTab.click());
      expect(container.querySelector('[data-testid="hub-pane"]')?.textContent).toBe('hub');
      interact(() => (tabs[2] as HTMLElement).click());
      expect(container.querySelector('[data-testid="guide-pane"]')?.textContent).toBe('guide');
    } finally {
      await pluginRuntime.sync(api, []);
    }
  });
});
