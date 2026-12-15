import { describe, expect, it } from 'vitest';
import { CapabilityPanel } from './CapabilityPanel';
import type { CapabilityReport } from '../../../api/control/capabilities';
import { interact, mount } from '../../../test/render';
import '../../../styles/chat/composer.css';

function render(names: string[], report?: CapabilityReport | null, reportError?: string | null) {
  const mounted = mount(
    <CapabilityPanel names={names} report={report ?? null} reportError={reportError ?? null} />,
  );
  return mounted;
}

// 面板默认收起，内容测试先点开再断言——走的是读者真实的路径。open 是受控
// 状态（summary 的 onClick 里 preventDefault + setState），jsdom 不实现原生
// summary 激活，所以这里派发一个冒泡的 click，与浏览器同一条处理器。
function expand(container: HTMLElement): void {
  const summary = container.querySelector('summary.capability-summary');
  if (!(summary instanceof HTMLElement)) throw new Error('no capability summary');
  interact(() => {
    summary.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
  });
}

function emptyReport(overrides: Partial<CapabilityReport> = {}): CapabilityReport {
  return {
    mode: 'workspace-write',
    workspace: 'C:/work',
    model: 'm1',
    plugins: [],
    experts: [],
    teams: [],
    bundles: [],
    skills: [],
    mcp: [],
    ...overrides,
  };
}

describe('CapabilityPanel · 默认收起', () => {
  it('starts collapsed to a one-line summary with the count', () => {
    const { container, unmount } = render(['fs_read', 'shell']);
    const details = container.querySelector('details.capability-disclosure');
    expect(details).toBeInstanceOf(HTMLDetailsElement);
    expect((details as HTMLDetailsElement).open).toBe(false);
    const summary = container.querySelector('summary.capability-summary');
    expect(summary?.textContent).toContain('工具');
    expect(summary?.textContent).toContain('· 2 个');
    unmount();
  });

  it('says 还没有发起请求 in the summary before the first request', () => {
    const { container, unmount } = render([]);
    const details = container.querySelector('details.capability-disclosure') as HTMLDetailsElement;
    expect(details.open).toBe(false);
    expect(container.querySelector('summary.capability-summary')?.textContent).toContain(
      '· 还没有发起请求',
    );
    unmount();
  });

  it('opens on click and closes on a second click', () => {
    const { container, unmount } = render(['fs_read']);
    const details = container.querySelector('details.capability-disclosure') as HTMLDetailsElement;
    expand(container);
    expect(details.open).toBe(true);
    expect(container.querySelector('.capabilities-head')?.textContent).toContain('上次请求共 1 个');
    expand(container);
    expect(details.open).toBe(false);
    unmount();
  });

  it('keeps the long explanation folded, not deleted', () => {
    const { container, unmount } = render([]);
    // 收起只是显示状态：解释仍在 DOM 里，点开必须一字不少。
    expand(container);
    expect(container.textContent).toContain('本次会话还没有');
    expect(container.textContent).toContain('空列表意味着');
    expect(container.textContent).toContain('没有安装工具');
    unmount();
  });
});

describe('CapabilityPanel', () => {
  it('says plainly that there is nothing to report before a request', () => {
    const { container, unmount } = render([]);
    expand(container);
    expect(container.textContent).toContain('本次会话还没有');
    expect(container.textContent).toContain('还没有发起请求');
    // It must not render an empty table that reads like "no tools exist".
    expect(container.querySelectorAll('.capability-tool')).toHaveLength(0);
    unmount();
  });

  it('renders every name the request carried', () => {
    const { container, unmount } = render(['fs_read', 'shell', 'reference.echo']);
    expand(container);
    const chips = Array.from(container.querySelectorAll('.capability-tool')).map(
      (chip) => chip.textContent,
    );
    expect(chips).toContain('fs_read');
    expect(chips).toContain('shell');
    expect(chips).toContain('reference.echo');
    expect(container.textContent).toContain('上次请求共 3 个');
    unmount();
  });

  it('groups plugin and mcp tools under their own headings', () => {
    const { container, unmount } = render(['mcp__github__search', 'reference.echo']);
    expand(container);
    expect(container.textContent).toContain('MCP 服务器');
    expect(container.textContent).toContain('插件');
    // The group heading carries the count, so a collapsed section still says
    // how much it holds.
    expect(container.textContent).toContain('用插件协议通信的子进程');
    unmount();
  });

  it('keeps an unknown tool visible instead of dropping it', () => {
    const { container, unmount } = render(['mystery_tool']);
    expand(container);
    expect(container.textContent).toContain('mystery_tool');
    expect(container.textContent).toContain('其他');
    unmount();
  });

  it('gives the two P3 platform tools their own section', () => {
    const { container, unmount } = render(['expert', 'team', 'fs_read']);
    expand(container);
    expect(container.textContent).toContain('平台（专家与团队）');
    const chips = Array.from(container.querySelectorAll('.capability-tool')).map(
      (chip) => chip.textContent,
    );
    expect(chips).toContain('expert');
    expect(chips).toContain('team');
    unmount();
  });

  it('says a P3 tool was not offered rather than hinting at a hidden roster', () => {
    const { container, unmount } = render(['fs_read', 'shell']);
    expand(container);
    expect(container.textContent).toContain('都没有出现在这次请求里');
    unmount();
  });

  it('lists a configured plugin that was not offered, and says which it is', () => {
    const report = emptyReport({
      plugins: [
        { name: 'counter', detail: '1.0.0 (node runtime)', active: true },
        { name: 'ghost', detail: '0.1.0 (node runtime), not enabled', active: false },
      ],
    });
    const { container, unmount } = render(['fs_read'], report);
    expand(container);
    expect(container.textContent).toContain('已配置');
    expect(container.textContent).toContain('1 项未提供');
    const off = container.querySelectorAll('.capability-tool-off');
    expect(off).toHaveLength(1);
    expect(off[0]?.textContent).toContain('ghost');
    expect(off[0]?.textContent).toContain('（未提供）');
    // The active one must not carry the warning suffix.
    const on = Array.from(container.querySelectorAll('.capability-tool')).find((chip) =>
      chip.textContent?.startsWith('counter'),
    );
    expect(on?.textContent).toBe('counter');
    unmount();
  });

  it('says a configuration with nothing unused is a configuration, not a failure', () => {
    const { container, unmount } = render(['fs_read'], emptyReport());
    expand(container);
    expect(container.textContent).toContain('没有任何已配置但未被使用的项');
    unmount();
  });

  it('points at the CLI when the configured set could not be read', () => {
    const { container, unmount } = render(['expert'], null, 'connection refused');
    expand(container);
    expect(container.textContent).toContain('connection refused');
    expect(container.textContent).toContain('haijiawe plugin list');
    unmount();
  });

  it('waits quietly before the configured set arrives', () => {
    const { container, unmount } = render(['fs_read']);
    expand(container);
    expect(container.textContent).toContain('正在读取已配置的集合');
    unmount();
  });
});
