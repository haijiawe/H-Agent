// 记忆面板：三态不许压成两态，作用域切换必须改变查询，忘记必须先问一句。
//
// 这几条不是界面偏好，而是 crates/server/src/memory_route.rs 的三条不变式在界面上的
// 投影：读坏了不是空、作用域没有「全部」、忘记之后那一行再也折不出来。
import { describe, expect, it, vi } from 'vitest';
import { MorrowMemory, type MemoryApi } from './MorrowMemory';
import type { MemoryScope } from '../../api/core/client';
import { interact, mount, typeInto, waitFor } from '../../test/render';

const WORKSPACE = 'D:/h';

function entry(id: string, text: string, scope = 'global', seq = 1, supersedes?: string) {
  return {
    v: 1,
    seq,
    id,
    ts: 1_760_000_000_000,
    scope,
    workspace: scope === 'global' ? '' : WORKSPACE,
    text,
    ...(supersedes === undefined ? {} : { supersedes }),
  };
}

function memoryApi(entries: ReturnType<typeof entry>[], path = 'D:/data/memory/memory.jsonl'): MemoryApi {
  return {
    memory: vi.fn(async () => ({ entries, path })),
    remember: vi.fn(async () => entry('new', '')),
    forget: vi.fn(async () => ({ v: 1, seq: 9, id: 'row', ts: 0, scope: 'global', workspace: '', forget: 'x' })),
    compact: vi.fn(async (_scope, _workspace, dryRun) => ({
      dryRun,
      considered: entries.length,
      kept: entries.length,
      forgotten: [],
      path,
    })),
  };
}

describe('MorrowMemory', () => {
  it('renders one row per live entry, with its seq', async () => {
    const api = memoryApi([entry('a', '先跑 tsc', 'global', 1), entry('b', '提交信息用中文', 'global', 4)]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-mem-row').length === 2);

    const text = view.container.textContent ?? '';
    expect(text).toContain('先跑 tsc');
    expect(text).toContain('提交信息用中文');
    // seq 是从盘上原样带过来的：没有它，两条记忆的先后就没法解释。
    expect(text).toContain('#4');
    view.unmount();
  });

  it('marks an entry that replaced an older one', async () => {
    const api = memoryApi([entry('new', '提交信息用中文', 'global', 9, 'old')]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);

    expect(view.container.textContent ?? '').toContain('已合并旧记忆');
    view.unmount();
  });

  it('switches the query when the scope switch is used, and never asks for "all"', async () => {
    const api = memoryApi([]);
    const view = mount(<MorrowMemory source={api} workspace={WORKSPACE} onClose={() => undefined} />);
    await waitFor(() => (api.memory as ReturnType<typeof vi.fn>).mock.calls.length === 1);

    // 缺省是全局：那是服务端的缺省，也是跨会话的那一份。
    expect(api.memory).toHaveBeenCalledWith('global', '');

    const project = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-mem-scope')).find(
      (button) => (button.textContent ?? '').includes('项目记忆'),
    );
    if (project === undefined) throw new Error('missing project scope button');
    interact(() => project.click());

    await waitFor(() => (api.memory as ReturnType<typeof vi.fn>).mock.calls.length === 2);
    // 项目记忆只有在点名工作区时才查得出来：这正是服务端刻意没有「全部」的后果。
    expect(api.memory).toHaveBeenLastCalledWith('project', WORKSPACE);
    expect(view.container.querySelector('.mo-mem-scope.is-on')?.textContent).toContain('项目记忆');
    // 查的是哪个工作区必须写在面板上：同一个路径下没有记忆，和根本没在查，是两件事。
    expect(view.container.querySelector('.mo-mem-workspace')?.textContent).toContain(WORKSPACE);
    view.unmount();
  });

  it('shows a failure with its message, and no empty list', async () => {
    const api: MemoryApi = {
      memory: vi.fn(async () => {
        throw new Error('the memory log is not readable as memory');
      }),
      remember: vi.fn(async () => entry('new', '')),
      forget: vi.fn(async () => ({ v: 1, seq: 9, id: 'row', ts: 0, scope: 'global', workspace: '', forget: 'x' })),
    };
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-error') !== null);

    expect(view.container.textContent ?? '').toContain('the memory log is not readable as memory');
    // 关键的一条：失败时绝不出现空态，否则「没读到」会被读成「什么都没记住」。
    expect(view.container.querySelector('.mo-mem-empty')).toBeNull();
    expect(view.container.querySelectorAll('.mo-mem-row').length).toBe(0);
    // 作用域切换器仍然在：读者第一眼要知道自己在看哪一边。
    expect(view.container.querySelectorAll('.mo-mem-scope').length).toBe(2);
    view.unmount();
  });

  it('says "empty" only when the store really is empty, and points at the other scope', async () => {
    const api = memoryApi([]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-empty') !== null);

    expect(view.container.querySelector('.mo-mem-error')).toBeNull();
    expect(view.container.textContent ?? '').toContain('一条记忆都没有');
    expect(view.container.textContent ?? '').toContain('项目记忆');
    view.unmount();
  });

  it('asks for confirmation before forgetting, and only then calls the server', async () => {
    const api = memoryApi([entry('mem-a', '这一条要忘掉')]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);

    const forget = view.container.querySelector<HTMLButtonElement>('.mo-mem-forget');
    if (forget === null) throw new Error('missing forget button');
    interact(() => forget.click());

    // 第一下只是问：记忆没有撤销，点了就没了。
    expect(api.forget).not.toHaveBeenCalled();
    expect(view.container.querySelector('.mo-mem-ask')).not.toBeNull();
    expect(view.container.textContent ?? '').toContain('没有撤销');

    const confirm = view.container.querySelector<HTMLButtonElement>('.mo-mem-confirm');
    if (confirm === null) throw new Error('missing confirm button');
    interact(() => confirm.click());

    await waitFor(() => (api.forget as ReturnType<typeof vi.fn>).mock.calls.length === 1);
    expect(api.forget).toHaveBeenCalledWith('mem-a');
    view.unmount();
  });

  it('keeps the row when the confirm step is cancelled', async () => {
    const api = memoryApi([entry('mem-a', '这一条先留着')]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);

    const forget = view.container.querySelector<HTMLButtonElement>('.mo-mem-forget');
    if (forget === null) throw new Error('missing forget button');
    interact(() => forget.click());
    const cancel = view.container.querySelector<HTMLButtonElement>('.mo-mem-cancel');
    if (cancel === null) throw new Error('missing cancel button');
    interact(() => cancel.click());

    expect(api.forget).not.toHaveBeenCalled();
    expect(view.container.querySelector('.mo-mem-ask')).toBeNull();
    expect(view.container.querySelector('.mo-mem-row')).not.toBeNull();
    view.unmount();
  });

  it('appends through the add box, then re-reads instead of guessing the new order', async () => {
    const api = memoryApi([]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-empty') !== null);

    const box = view.container.querySelector<HTMLTextAreaElement>('.mo-mem-input');
    if (box === null) throw new Error('missing add box');
    typeInto(box, '  记住这条  ');
    const submit = view.container.querySelector<HTMLButtonElement>('.mo-mem-submit');
    if (submit === null) throw new Error('missing submit button');
    interact(() => submit.click());

    await waitFor(() => (api.remember as ReturnType<typeof vi.fn>).mock.calls.length === 1);
    expect(api.remember).toHaveBeenCalledWith('global', '记住这条', '');
    // 写完重读：seq 与折叠后的顺序只有磁盘说得准。
    await waitFor(() => (api.memory as ReturnType<typeof vi.fn>).mock.calls.length === 2);
    view.unmount();
  });

  it('rewrites by appending the new text and then forgetting the old row', async () => {
    const api = memoryApi([entry('mem-a', '旧的写法')]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);

    const edit = view.container.querySelector<HTMLButtonElement>('.mo-mem-edit');
    if (edit === null) throw new Error('missing edit button');
    interact(() => edit.click());

    const box = view.container.querySelector<HTMLTextAreaElement>('.mo-mem-edit-input');
    if (box === null) throw new Error('missing edit box');
    expect(box.value).toBe('旧的写法');
    typeInto(box, '新的写法');
    const save = view.container.querySelector<HTMLButtonElement>('.mo-mem-save');
    if (save === null) throw new Error('missing save button');
    interact(() => save.click());

    await waitFor(() => (api.forget as ReturnType<typeof vi.fn>).mock.calls.length === 1);
    // 只追加，不覆盖：先写新条目，再忘旧条目，旧行本身永远不被改写。
    expect(api.remember).toHaveBeenCalledWith('global', '新的写法', '');
    expect(api.forget).toHaveBeenCalledWith('mem-a');
    await waitFor(() => (api.memory as ReturnType<typeof vi.fn>).mock.calls.length === 2);
    view.unmount();
  });

  it('does not write when a rewrite leaves the text unchanged', async () => {
    const api = memoryApi([entry('mem-a', '原样')]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);

    const edit = view.container.querySelector<HTMLButtonElement>('.mo-mem-edit');
    if (edit === null) throw new Error('missing edit button');
    interact(() => edit.click());
    const save = view.container.querySelector<HTMLButtonElement>('.mo-mem-save');
    if (save === null) throw new Error('missing save button');
    interact(() => save.click());

    expect(api.remember).not.toHaveBeenCalled();
    expect(api.forget).not.toHaveBeenCalled();
    await waitFor(() => view.container.querySelector('.mo-mem-edit-input') === null);
    view.unmount();
  });

  it('says the old row may remain when the forget half of a rewrite fails', async () => {
    const api: MemoryApi = {
      memory: vi.fn(async () => ({ entries: [entry('mem-a', '旧的写法')], path: 'D:/data/memory/memory.jsonl' })),
      remember: vi.fn(async () => entry('new', '新的写法')),
      forget: vi.fn(async () => {
        throw new Error('the memory lock is gone');
      }),
    };
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);

    const edit = view.container.querySelector<HTMLButtonElement>('.mo-mem-edit');
    if (edit === null) throw new Error('missing edit button');
    interact(() => edit.click());
    const box = view.container.querySelector<HTMLTextAreaElement>('.mo-mem-edit-input');
    if (box === null) throw new Error('missing edit box');
    typeInto(box, '新的写法');
    const save = view.container.querySelector<HTMLButtonElement>('.mo-mem-save');
    if (save === null) throw new Error('missing save button');
    interact(() => save.click());

    await waitFor(() => view.container.querySelector('.mo-mem-action-error') !== null);
    // 第二步失败时不能只说「保存失败」：新条目可能已经在盘上了，旧条目也还在。
    expect(view.container.textContent ?? '').toContain('旧条目没有忘记');
    await waitFor(() => (api.memory as ReturnType<typeof vi.fn>).mock.calls.length === 2);
    view.unmount();
  });

  it('does not forget twice when remember already merged the old row', async () => {
    const api: MemoryApi = {
      memory: vi.fn(async () => ({ entries: [entry('mem-a', '旧的写法')], path: 'D:/data/memory/memory.jsonl' })),
      remember: vi.fn(async () => entry('new', '新的写法', 'global', 9, 'mem-a')),
      forget: vi.fn(async () => {
        throw new Error('the old row is already gone');
      }),
    };
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);

    const edit = view.container.querySelector<HTMLButtonElement>('.mo-mem-edit');
    if (edit === null) throw new Error('missing edit button');
    interact(() => edit.click());
    const box = view.container.querySelector<HTMLTextAreaElement>('.mo-mem-edit-input');
    if (box === null) throw new Error('missing edit box');
    typeInto(box, '新的写法');
    const save = view.container.querySelector<HTMLButtonElement>('.mo-mem-save');
    if (save === null) throw new Error('missing save button');
    interact(() => save.click());

    await waitFor(() => (api.memory as ReturnType<typeof vi.fn>).mock.calls.length === 2);
    expect(api.forget).not.toHaveBeenCalled();
    expect(view.container.querySelector('.mo-mem-action-error')).toBeNull();
    view.unmount();
  });

  it('previews a compaction before it appends any forget row', async () => {
    const api = memoryApi([entry('old', '报告固定四段', 'global', 1), entry('new', '报告固定四段', 'global', 2)]);
    const plan = {
      dryRun: true,
      considered: 2,
      kept: 1,
      forgotten: [
        {
          id: 'old',
          seq: 1,
          text: '报告固定四段',
          keptId: 'new',
          keptSeq: 2,
          keptText: '报告固定四段',
        },
      ],
      path: 'D:/data/memory/memory.jsonl',
    };
    const compact = vi
      .fn()
      .mockResolvedValueOnce(plan)
      .mockResolvedValueOnce({ ...plan, dryRun: false, forgotten: [] });
    api.compact = compact;
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);

    const tidy = view.container.querySelector<HTMLButtonElement>('.mo-mem-compact-btn');
    if (tidy === null) throw new Error('missing compact button');
    interact(() => tidy.click());
    await waitFor(() => view.container.querySelector('.mo-mem-compact-plan') !== null);
    expect(compact).toHaveBeenNthCalledWith(1, 'global', '', true);
    expect(view.container.textContent ?? '').toContain('会整理掉 1 条');

    const confirm = view.container.querySelector<HTMLButtonElement>('.mo-mem-compact-plan .mo-mem-confirm');
    if (confirm === null) throw new Error('missing compact confirm');
    interact(() => confirm.click());
    await waitFor(() => compact.mock.calls.length === 2);
    expect(compact).toHaveBeenNthCalledWith(2, 'global', '', false);
    await waitFor(() => view.container.querySelector('.mo-mem-compact-plan') === null);
    view.unmount();
  });

  it('shows source session, confidence and expiry on a live entry', async () => {
    const withMeta = {
      ...entry('a', '先跑 tsc', 'global', 1),
      sourceSession: 'sess-42',
      confidence: 80,
      expiresAt: 1_760_000_060_000,
    };
    const api = memoryApi([withMeta]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);
    const text = view.container.textContent ?? '';
    expect(text).toContain('来源会话 sess-42');
    expect(text).toContain('置信度 80%');
    expect(text).toContain('到期');
    view.unmount();
  });

  it('badges an unfinished item without marking ordinary facts', async () => {
    const todo = { ...entry('a', '把剩下的导出做完', 'global', 1), kind: 'todo' as const };
    const fact = entry('b', '构建使用 MSVC', 'global', 2);
    const api = memoryApi([todo, fact]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-mem-row').length === 2);
    const badges = view.container.querySelectorAll('.mo-mem-todo');
    expect(badges.length).toBe(1);
    expect(badges[0]?.textContent ?? '').toContain('未完成事项');
    const rows = Array.from(view.container.querySelectorAll('.mo-mem-row'));
    const todoRow = rows.find((row) => (row.textContent ?? '').includes('把剩下的导出做完'));
    const factRow = rows.find((row) => (row.textContent ?? '').includes('构建使用 MSVC'));
    expect(todoRow?.textContent ?? '').toContain('未完成事项');
    expect(factRow?.textContent ?? '').not.toContain('未完成事项');
    view.unmount();
  });

  it('filters live entries by the search box without re-reading the store', async () => {
    const api = memoryApi([entry('a', '先跑 tsc', 'global', 1), entry('b', '提交信息用中文', 'global', 2)]);
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-mem-row').length === 2);
    const search = view.container.querySelector<HTMLInputElement>('.mo-mem-search');
    if (search === null) throw new Error('missing search input');
    typeInto(search, 'tsc');
    await waitFor(() => view.container.querySelectorAll('.mo-mem-row').length === 1);
    expect(view.container.textContent ?? '').toContain('先跑 tsc');
    expect(view.container.textContent ?? '').not.toContain('提交信息用中文');
    typeInto(search, '不存在的词');
    await waitFor(() => view.container.querySelector('.mo-mem-empty') !== null);
    expect(view.container.textContent ?? '').toContain('没有匹配');
    expect(api.memory).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('loads history on demand and shows expired and forgotten records', async () => {
    const api = memoryApi([entry('live', '还在用', 'global', 3)]);
    const expired = { ...entry('old', '过期的事', 'global', 1), expiresAt: 1_760_000_010_000 };
    api.history = vi.fn(async () => ({
      scope: 'global',
      workspace: '',
      current: [{ entry: entry('live', '还在用', 'global', 3), state: 'current' as const, detail: 'current global memory' }],
      history: [
        {
          entry: expired,
          state: 'expired' as const,
          expiredAt: 1_760_000_010_000,
          detail: 'expired at 1760000010000',
        },
        {
          entry: entry('gone', '忘掉的事', 'global', 2),
          state: 'forgotten' as const,
          forgottenAt: 1_760_000_020_000,
          detail: 'historical evidence forgotten at 1760000020000',
        },
      ],
      path: 'D:/data/memory/memory.jsonl',
    }));
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);
    const button = view.container.querySelector<HTMLButtonElement>('.mo-mem-history-btn');
    if (button === null) throw new Error('missing history button');
    interact(() => button.click());
    await waitFor(() => view.container.querySelectorAll('.mo-mem-history-row').length === 2);
    expect(api.history).toHaveBeenCalledWith('global', '');
    const text = view.container.textContent ?? '';
    expect(text).toContain('已过期');
    expect(text).toContain('已忘记');
    expect(text).toContain('过期的事');
    expect(text).toContain('expired at 1760000010000');
    view.unmount();
  });

  it('previews a destructive purge before rewriting the log', async () => {
    const api = memoryApi([entry('a', 'keep this', 'global', 1)]);
    const purge = vi.fn(async (_scope: string, _workspace: string, dryRun: boolean) => ({
      scope: 'global',
      workspace: '',
      dryRun,
      removed: dryRun ? 1 : 0,
      rowsRemoved: dryRun ? 2 : 0,
      kept: 1,
      path: 'D:/data/memory/memory.jsonl',
    }));
    api.purge = purge;
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-mem-row') !== null);
    const button = view.container.querySelector<HTMLButtonElement>('.mo-mem-purge-btn');
    if (button === null) throw new Error('missing purge button');
    interact(() => button.click());
    await waitFor(() => view.container.querySelector('.mo-mem-purge-plan') !== null);
    expect(purge).toHaveBeenCalledTimes(1);
    expect(purge).toHaveBeenNthCalledWith(1, 'global', '', true);
    expect(api.memory).toHaveBeenCalledTimes(1);
    const confirm = view.container.querySelector<HTMLButtonElement>('.mo-mem-purge-confirm');
    if (confirm === null) throw new Error('missing purge confirm');
    interact(() => confirm.click());
    await waitFor(() => purge.mock.calls.length === 2);
    expect(purge).toHaveBeenNthCalledWith(2, 'global', '', false);
    await waitFor(() => view.container.querySelector('.mo-mem-purge-plan') === null);
    await waitFor(() => (api.memory as ReturnType<typeof vi.fn>).mock.calls.length === 2);
    view.unmount();
  });

  it('does not pretend a project scope with no workspace is an empty store', async () => {
    const api = memoryApi([]);
    const view = mount(<MorrowMemory source={api} scope="project" onClose={() => undefined} />);
    await waitFor(() => (view.container.textContent ?? '').includes('没有查'));

    // 没有工作区就不发这个请求：那个「空」是假的空。
    expect(api.memory).not.toHaveBeenCalled();
    expect(view.container.querySelector('.mo-mem-empty')).toBeNull();
    expect(view.container.textContent ?? '').toContain('没有查');
    view.unmount();
  });

  it('explains why recall ranked a matching entry first', async () => {
    const hit = entry('hit', 'the build uses MSVC', 'global', 1);
    const miss = entry('miss', 'deploy on Fridays is forbidden', 'global', 2);
    const api = memoryApi([hit, miss]);
    const explain = vi.fn(async (_scope: MemoryScope, _workspace: string, asked: string) => ({
      scope: 'global',
      workspace: '',
      query: asked,
      order: 'relevance' as const,
      entries: [
        {
          entry: hit,
          rank: 1,
          score: 9,
          matchedTerms: ['msvc'],
          reasons: ['current' as const, 'scope' as const, 'query-match' as const],
        },
        {
          entry: miss,
          rank: 2,
          score: 0,
          matchedTerms: [],
          reasons: ['current' as const, 'scope' as const, 'no-query-match' as const],
        },
      ],
    }));
    api.memoryExplain = explain;
    const view = mount(<MorrowMemory source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-mem-row').length === 2);
    // 没有查询就不请求解释：解释永远跟着一个真实的查询走。
    expect(view.container.querySelector('.mo-mem-explain')).toBeNull();
    const search = view.container.querySelector<HTMLInputElement>('.mo-mem-search');
    if (search === null) throw new Error('missing search input');
    typeInto(search, 'MSVC');
    await waitFor(() => view.container.querySelectorAll('.mo-mem-explain-row').length === 2);

    expect(explain).toHaveBeenCalledWith('global', '', 'MSVC');
    const text = view.container.querySelector('.mo-mem-explain')?.textContent ?? '';
    expect(text).toContain('为什么召回');
    expect(text).toContain('按查询词相关度排序');
    expect(text).toContain('命中：msvc');
    expect(text).toContain('未命中查询词');
    expect(text).toContain('未忘记、未更正、未过期');
    const explained = Array.from(view.container.querySelectorAll('.mo-mem-explain-row'));
    expect(explained[0]?.textContent ?? '').toContain('#1');
    expect(explained[0]?.textContent ?? '').toContain('the build uses MSVC');
    expect(explained[1]?.textContent ?? '').toContain('#2');
    // 解释是附加信息：搜索框原有的本地过滤列表仍然只显示字面匹配的那一条。
    expect(view.container.querySelectorAll('.mo-mem-row').length).toBe(1);
    view.unmount();
  });
});
