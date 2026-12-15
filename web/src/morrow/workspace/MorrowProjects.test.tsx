// 项目面板：项目是从会话的工作区**推导**出来的，不是一个存起来的实体。
// 三条要证明的事实：不同工作区 → 不同项目；没有工作区的会话仍然出现在「未知工作区」；
// 选中一个项目只看得到它自己的工作区里的会话。
import { describe, expect, it, vi } from 'vitest';
import { MorrowProjects } from './MorrowProjects';
import type { SessionList, SessionSummary } from '../../api/core/protocol';
import type { DirListing } from '../../api/workspace/workbench';
import { demoModel } from '../shared/demo';
import { interact, mount, waitFor } from '../../test/render';

/** 一行会话：只写这个面板真正读的字段，其余给服务端会发的那种值。 */
function session(over: Partial<SessionSummary> & { id: string }): SessionSummary {
  return {
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_000,
    status: 'ended',
    lastSeq: 1,
    turns: 0,
    workspace: '',
    model: 'deepseek',
    ...over,
  };
}

function sourceOf(sessions: SessionSummary[]): () => Promise<SessionList> {
  return () => Promise.resolve({ sessions });
}

const EMPTY_LISTING: DirListing = { path: '', entries: [] };

// 用码点拼出 Windows 的扩展长度前缀（\\?\）与反斜杠分隔符：在源码里数反斜杠
// 已经错过两次，交给 String.fromCharCode 就没有转义层可错。
const SEP = String.fromCharCode(92);
const WIN_PREFIX = SEP + SEP + '?' + SEP;

/** 面板预选的是「当前会话所在的项目」；测试里把这个锚点拿掉，顺序才只由数据决定。 */
function modelWith(activeSessionId: string | null) {
  return { ...demoModel('demo-morrow'), activeSessionId };
}

describe('MorrowProjects', () => {
  it('derives one project per distinct workspace', async () => {
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={() => undefined}
        source={sourceOf([
          session({ id: 's1', title: '理清 alpha 的入口', workspace: 'D:/work/alpha', turns: 3 }),
          session({ id: 's2', title: 'beta 的迁移', workspace: 'D:/work/beta', turns: 5 }),
        ])}
        listFiles={() => Promise.resolve(EMPTY_LISTING)}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.mo-proj-item').length > 0);

    const items = Array.from(view.container.querySelectorAll('.mo-proj-item'));
    expect(items.length).toBe(2);
    const text = view.container.textContent ?? '';
    // 显示名取 workspace 的最后一段，不是整条路径。
    expect(text).toContain('alpha');
    expect(text).toContain('beta');
    expect(text).toContain('1 个会话');
    view.unmount();
  });

  it('treats the Windows extended-length prefix as the same workspace', async () => {
    // 真机上踩到的：服务端有的行带 \\?\ 前缀、有的不带，同一个 haijiawe-master 被拆成了
    // 两个项目（一边 1 个会话、一边 4 个）。workspaceLabel 早就在剥这个前缀，
    // 分组键必须用同一条规则，否则标题一样、分组却不同。
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={() => undefined}
        source={sourceOf([
          session({ id: 's1', title: '不带前缀', workspace: 'E:/work/alpha' }),
          session({ id: 's2', title: '带前缀', workspace: WIN_PREFIX + 'E:' + SEP + 'work' + SEP + 'alpha' }),
        ])}
        listFiles={() => Promise.resolve(EMPTY_LISTING)}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.mo-proj-item').length > 0);

    expect(view.container.querySelectorAll('.mo-proj-item')).toHaveLength(1);
    view.unmount();
  });

  it('keeps a session with no workspace in a group that says so', async () => {
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={() => undefined}
        source={sourceOf([
          session({ id: 's1', title: '有工作区的', workspace: 'D:/work/alpha' }),
          session({ id: 's2', title: '没有工作区的' }),
        ])}
        listFiles={() => Promise.resolve(EMPTY_LISTING)}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.mo-proj-item').length > 0);

    // 丢掉这一组等于让界面比 GET /api/sessions 少一行事实。
    expect(view.container.querySelectorAll('.mo-proj-item').length).toBe(2);
    expect(view.container.textContent ?? '').toContain('未知工作区');
    view.unmount();
  });

  it('shows only the selected workspace\'s sessions', async () => {
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={() => undefined}
        source={sourceOf([
          session({ id: 's1', title: 'alpha 的第一条', workspace: 'D:/work/alpha', turns: 2, updatedAt: 1_700_000_900_000 }),
          session({ id: 's2', title: 'alpha 的第二条', workspace: 'D:/work/alpha', turns: 4, updatedAt: 1_700_000_800_000 }),
          session({ id: 's3', title: 'beta 的那一条', workspace: 'D:/work/beta', turns: 9 }),
        ])}
        listFiles={() => Promise.resolve(EMPTY_LISTING)}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.mo-proj-item').length === 2);

    // 默认选中最近动过的那个项目：alpha。
    const titles = (): string[] =>
      Array.from(view.container.querySelectorAll('.mo-proj-session-title')).map(
        (node) => node.textContent ?? '',
      );
    expect(titles()).toEqual(['alpha 的第一条', 'alpha 的第二条']);

    // 点第二个项目：详情只剩 beta 的那一条会话。
    const items = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-proj-item'));
    const beta = items[1];
    if (beta === undefined) throw new Error('missing project item');
    interact(() => beta.click());
    expect(titles()).toEqual(['beta 的那一条']);
    expect(view.container.textContent ?? '').toContain('9 轮');
    view.unmount();
  });

  it('folds a long session list to four rows and expands on request', async () => {
    const many = Array.from({ length: 6 }, (_, index) =>
      session({
        id: `s${index + 1}`,
        title: `会话 ${index + 1}`,
        workspace: 'D:/work/alpha',
        updatedAt: 1_700_000_900_000 - index * 1000,
      }),
    );
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={() => undefined}
        source={sourceOf(many)}
        listFiles={() => Promise.resolve(EMPTY_LISTING)}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.mo-proj-session').length > 0);

    expect(view.container.querySelectorAll('.mo-proj-session')).toHaveLength(4);
    const more = view.container.querySelector<HTMLButtonElement>('.mo-proj-more');
    if (more === null) throw new Error('missing expand button');
    expect(more.textContent ?? '').toContain('显示全部 6 条会话');

    interact(() => more.click());
    expect(view.container.querySelectorAll('.mo-proj-session')).toHaveLength(6);
    expect(view.container.querySelector('.mo-proj-more')?.textContent ?? '').toContain('只看最近几条');
    view.unmount();
  });

  it('says a sentence when the file listing fails instead of drawing a fake tree', async () => {
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={() => undefined}
        source={sourceOf([session({ id: 's1', title: 'alpha', workspace: 'D:/work/alpha' })])}
        listFiles={() => Promise.reject(new Error('workspace is not a directory'))}
      />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('读不到这个工作区的文件清单'));

    expect(view.container.textContent ?? '').toContain('workspace is not a directory');
    expect(view.container.querySelector('.mo-proj-file')).toBeNull();
    // 文件读不到不影响项目本身：会话仍然列着。
    expect(view.container.querySelectorAll('.mo-proj-session').length).toBe(1);
    view.unmount();
  });

  it('lists the workspace root when the listing works', async () => {
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={() => undefined}
        source={sourceOf([session({ id: 's1', title: 'alpha', workspace: 'D:/work/alpha' })])}
        listFiles={() =>
          Promise.resolve({
            path: '',
            entries: [
              { name: 'src', kind: 'dir' },
              { name: 'README.md', kind: 'file', size: 1234 },
            ],
          })
        }
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.mo-proj-file').length === 2);

    const text = view.container.textContent ?? '';
    expect(text).toContain('src/');
    expect(text).toContain('README.md');
    expect(text).toContain('1234 B');
    view.unmount();
  });

  it('offers no button that could pretend to write, and the close button works', async () => {
    const onClose = vi.fn();
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={onClose}
        source={sourceOf([
          session({ id: 's1', title: 'alpha', workspace: 'D:/work/alpha' }),
          session({ id: 's2', title: 'beta', workspace: 'D:/work/beta' }),
        ])}
        listFiles={() => Promise.resolve(EMPTY_LISTING)}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.mo-proj-item').length === 2);

    // 正文里只有「选一个项目」这一类按钮：没有新建、改名、删除、保存。
    const bodyButtons = Array.from(view.container.querySelectorAll('.mo-canvas-body button'));
    expect(bodyButtons.length).toBe(2);
    for (const button of bodyButtons) {
      expect(button.className).toContain('mo-proj-item');
    }

    const close = view.container.querySelector<HTMLButtonElement>('.mo-canvas-close');
    if (close === null) throw new Error('missing close button');
    interact(() => close.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('shows a read failure instead of an empty project list', async () => {
    const view = mount(
      <MorrowProjects
        model={modelWith(null)}
        onClose={() => undefined}
        source={() => Promise.reject(new Error('connection reset'))}
        listFiles={() => Promise.resolve(EMPTY_LISTING)}
      />,
    );
    await waitFor(() => view.container.querySelector('.mo-proj-error') !== null);

    expect(view.container.textContent ?? '').toContain('connection reset');
    // 空清单说的是「这里没有项目」，读失败说的是「没读到」：不能画成同一张画面。
    expect(view.container.querySelector('.mo-proj-item')).toBeNull();
    view.unmount();
  });
});
