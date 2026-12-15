// 连接器面板：八组永远画出来（空也要有话说）；active: false 的行必须和启用行不一样；
// 读失败要说出来，而且「收起」还得能按。
import { describe, expect, it, vi } from 'vitest';
import { MorrowConnectors } from './MorrowConnectors';
import { interact, mount, waitFor } from '../../test/render';

/** 服务端在「什么都没有配置」时会发的东西：九个键都在，九个列表都空。 */
const BARE = {
  mode: 'read-only',
  workspace: 'D:/h',
  model: 'deepseek',
  plugins: [],
  experts: [],
  teams: [],
  bundles: [],
  skills: [],
  mcp: [],
  tools: [],
  events: [],
  routes: [],
};

const GROUPS = ['插件', '专家', '团队', '技能', 'MCP 服务器', '工具', '路由', '事件类型'];

function sourceOf(value: unknown): () => Promise<unknown> {
  return () => Promise.resolve(value);
}

describe('MorrowConnectors', () => {
  it('draws every group even when every list is empty, and says so in words', async () => {
    const view = mount(<MorrowConnectors source={sourceOf(BARE)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-conn-group').length > 0);

    // 八组一组不少：缺一个键和空一个列表对界面是两件事。
    expect(view.container.querySelectorAll('.mo-conn-group').length).toBe(8);
    const text = view.container.textContent ?? '';
    for (const title of GROUPS) {
      expect(text).toContain(title);
    }

    // 空组画的是一句话，不是一个空 <ul>。
    expect(view.container.querySelectorAll('.mo-conn-empty').length).toBe(8);
    expect(view.container.querySelectorAll('.mo-conn-list').length).toBe(0);
    expect(text).toContain('没有安装任何插件。');
    expect(text).toContain('配置里没有 MCP 服务器。');
    view.unmount();
  });

  it('renders an active: false entry differently from an active one', async () => {
    const report = {
      ...BARE,
      plugins: [
        { name: 'counter', detail: 'installed, not enabled', active: false },
        { name: 'scout', detail: '', active: true },
      ],
    };
    const view = mount(<MorrowConnectors source={sourceOf(report)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-conn-row').length === 2);

    const rows = Array.from(view.container.querySelectorAll<HTMLElement>('.mo-conn-row'));
    const [forgotten, live] = rows;
    if (forgotten === undefined || live === undefined) throw new Error('missing row');
    // 忘了打开的那一行必须是可辨认的：类名、状态词、左边线三者一起说同一件事。
    expect(forgotten.className).toContain('is-inactive');
    expect(live.className).toContain('is-active');
    expect(forgotten.textContent ?? '').toContain('未启用');
    expect(live.textContent ?? '').toContain('已启用');
    // 未启用不是「没信息」：它的 detail 就是操作者需要的那句话。
    expect(forgotten.textContent ?? '').toContain('installed, not enabled');
    view.unmount();
  });

  it('keeps the two extra groups the api type does not declare', async () => {
    const report = {
      ...BARE,
      tools: [{ name: 'shell', detail: 'run a command', active: true }],
      routes: [{ name: 'GET /api/capabilities', detail: '', active: true }],
      events: ['turn/start', 'turn/end'],
    };
    const view = mount(<MorrowConnectors source={sourceOf(report)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-conn-row').length === 4);
    const text = view.container.textContent ?? '';
    expect(text).toContain('shell');
    expect(text).toContain('GET /api/capabilities');
    expect(text).toContain('turn/start');
    view.unmount();
  });

  it('shows a failure instead of eight empty groups, and the close button still works', async () => {
    const onClose = vi.fn();
    const view = mount(
      <MorrowConnectors
        source={() => Promise.reject(new Error('connection reset'))}
        onClose={onClose}
      />,
    );
    await waitFor(() => view.container.querySelector('.mo-conn-error') !== null);

    expect(view.container.textContent ?? '').toContain('connection reset');
    // 失败时不能画八张空表：那会把「没读到」读成「没配置」。
    expect(view.container.querySelector('.mo-conn-group')).toBeNull();

    const close = view.container.querySelector<HTMLButtonElement>('.mo-canvas-close');
    if (close === null) throw new Error('missing close button');
    interact(() => close.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });
});
