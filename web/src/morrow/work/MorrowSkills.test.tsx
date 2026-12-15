// 技能面板：按名称过滤要真的筛掉、排序切换后顺序要真的变、空组要是一句话而不是
// 空列表、读失败要原样说出错误、并且整块面板里不许出现任何会写数据的按钮。
import { describe, expect, it, vi } from 'vitest';
import { MorrowSkills } from './MorrowSkills';
import { interact, mount, typeInto, waitFor } from '../../test/render';

/** 扫描成功的快照：两条技能，detail 分别是「描述」和「没写描述时的目录路径」。 */
const REPORT = {
  mode: 'read-only',
  workspace: 'D:/h',
  model: 'deepseek',
  skills: [
    { name: 'bravo-notes', detail: '把会议记录整理成待办。', active: true },
    { name: 'alpha-scan', detail: 'D:/h/skills/alpha-scan', active: true },
    { name: 'charlie-deploy', detail: '', active: true },
  ],
};

/** 扫描失败时服务端的样子：skills 组里只有一条 inactive 行，detail 就是原因。 */
const ROOT_FAILED = {
  ...REPORT,
  skills: [{ name: 'skills', detail: '技能根目录读不出来：拒绝访问 (os error 5)', active: false }],
};

function sourceOf(value: unknown): () => Promise<unknown> {
  return () => Promise.resolve(value);
}

function names(view: { container: HTMLElement }): string[] {
  return Array.from(view.container.querySelectorAll<HTMLElement>('.mo-skill-name')).map(
    (node) => node.textContent ?? '',
  );
}

describe('MorrowSkills', () => {
  it('filters by name, and says so in words when nothing matches', async () => {
    const view = mount(<MorrowSkills source={sourceOf(REPORT)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-skill-row').length === 3);
    expect(names(view)).toEqual(['alpha-scan', 'bravo-notes', 'charlie-deploy']);

    const search = view.container.querySelector<HTMLInputElement>('.mo-skill-search');
    if (search === null) throw new Error('missing search input');
    typeInto(search, 'bravo');
    expect(names(view)).toEqual(['bravo-notes']);

    // 关键字也匹配说明正文：一个技能没写描述时，读者只能靠它找。
    typeInto(search, '待办');
    expect(names(view)).toEqual(['bravo-notes']);

    // 筛没了不是「没有技能」：列表换成一句话，而不是留一个空 <ul>。
    typeInto(search, 'zzz-nothing');
    expect(view.container.querySelector('.mo-skill-list')).toBeNull();
    const empty = view.container.querySelector('.mo-skill-empty');
    expect(empty?.textContent ?? '').toContain('没有匹配的技能');
    view.unmount();
  });

  it('changes the order when the sort switches', async () => {
    const view = mount(<MorrowSkills source={sourceOf(REPORT)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-skill-row').length === 3);

    const sorted = names(view);
    expect(sorted).toEqual(['alpha-scan', 'bravo-notes', 'charlie-deploy']);

    const select = view.container.querySelector<HTMLSelectElement>('.mo-skill-sort-select');
    if (select === null) throw new Error('missing sort select');
    interact(() => {
      select.value = 'updated';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });

    // 这一档没有时间戳可用，所以它读的是扫描顺序的倒序：服务端发来什么顺序，
    // 这里就把它倒过来。顺序必须真的变了，而且面板要把这件事说明白。
    const reversed = names(view);
    expect(reversed).toEqual(['charlie-deploy', 'alpha-scan', 'bravo-notes']);
    expect(reversed).not.toEqual(sorted);
    expect(view.container.textContent ?? '').toContain('扫描顺序的倒序');

    // 切回按名称，顺序要真的回来 —— 否则上一档只是「碰巧不一样」。
    interact(() => {
      select.value = 'name';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(names(view)).toEqual(sorted);
    view.unmount();
  });

  it('writes a sentence instead of an empty list when the group is empty', async () => {
    const view = mount(
      <MorrowSkills source={sourceOf({ ...REPORT, skills: [] })} onClose={() => undefined} />,
    );
    await waitFor(() => view.container.querySelector('.mo-skill-empty') !== null);

    expect(view.container.querySelector('.mo-skill-list')).toBeNull();
    expect(view.container.textContent ?? '').toContain('没有任何技能根目录扫出了技能');
    // 空组不该顺带画出一条假的技能行。
    expect(view.container.querySelectorAll('.mo-skill-row').length).toBe(0);
    view.unmount();
  });

  it('shows the failure text and never draws an empty list in its place', async () => {
    const view = mount(
      <MorrowSkills source={() => Promise.reject(new Error('connection reset'))} onClose={() => undefined} />,
    );
    await waitFor(() => view.container.querySelector('.mo-skill-error') !== null);

    expect(view.container.textContent ?? '').toContain('connection reset');
    // 「没读到」和「没有技能」压成同一种画面就是撒谎。
    expect(view.container.querySelector('.mo-skill-empty')).toBeNull();
    expect(view.container.querySelector('.mo-skill-list')).toBeNull();
    view.unmount();
  });

  it('draws a scan failure in the skills group as a failure, not as a skill', async () => {
    const view = mount(<MorrowSkills source={sourceOf(ROOT_FAILED)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-skill-root-error') !== null);

    expect(view.container.textContent ?? '').toContain('拒绝访问 (os error 5)');
    // 那条 inactive 行不是技能：它不能出现在技能行里，也不该顺带画一句空态。
    expect(view.container.querySelectorAll('.mo-skill-row').length).toBe(0);
    expect(view.container.querySelector('.mo-skill-empty')).toBeNull();
    view.unmount();
  });

  it('renders no button that would write anything', async () => {
    const view = mount(<MorrowSkills source={sourceOf(REPORT)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-skill-row').length === 3);

    const buttons = Array.from(view.container.querySelectorAll<HTMLButtonElement>('button'));
    // 这个面板一个写入动作都没有：能按的只有「收起」「筛选三档」和「展开某一行」。
    // 按类名点人数，比按按钮文案点更稳 —— 文案里混着技能名和说明。
    const kinds = buttons.map((button) =>
      button.classList.contains('mo-canvas-close')
        ? 'close'
        : button.classList.contains('mo-skill-filter')
          ? 'filter'
          : button.classList.contains('mo-skill-head')
            ? 'row'
            : button.className,
    );
    expect(kinds.filter((kind) => kind === 'close').length).toBe(1);
    expect(kinds.filter((kind) => kind === 'filter').length).toBe(3);
    expect(kinds.filter((kind) => kind === 'row').length).toBe(3);
    expect(kinds.length).toBe(7);
    const text = view.container.textContent ?? '';
    for (const forbidden of ['安装技能', '删除技能', '启用技能', '禁用技能', '重新扫描', '上传']) {
      expect(text).not.toContain(forbidden);
    }
    // 展开是读动作：按完之后不发的请求也算数 —— source 只该被调用一次。
    const source = vi.fn(() => Promise.resolve(REPORT));
    const second = mount(<MorrowSkills source={source} onClose={() => undefined} />);
    await waitFor(() => second.container.querySelectorAll('.mo-skill-row').length === 3);
    const head = second.container.querySelector<HTMLButtonElement>('.mo-skill-head');
    if (head === null) throw new Error('missing row button');
    interact(() => head.click());
    await waitFor(() => second.container.querySelector('.mo-skill-more') !== null);
    expect(source).toHaveBeenCalledTimes(1);
    second.unmount();
    view.unmount();
  });
});
