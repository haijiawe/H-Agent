// The workbench as it is drawn: tree, tabs, editor, diff list, and the switch
// that decides between three columns and one.
//
// The fake API answers from a fixed workspace, so every assertion is about what
// the component does with an answer — not about where the answer came from.
// A missing or slow answer is not simulated by a stub returning undefined: the
// store's own tests cover that, and a component test that invents a fourth state
// would prove nothing about the real one.
import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../api/core/client';
import type { DiffEntry, DirListing, FileText } from '../../api/workspace/workbench';
import { interact, mount, waitFor } from '../../test/render';
import { Workbench, WIDE_QUERY, useWideLayout } from './Workbench';
import { openInWorkbench } from '../../state/workspace/openInWorkbench';
import type { WorkbenchApi } from '../../state/workspace/workbench';
import type { TurnChangeTurn } from '../../state/transcript/turnChanges';
import { TerminalStore } from '../../state/workspace/terminal';

const SESSION = 's1';

function listing(path: string, entries: DirListing['entries']): DirListing {
  return { path, entries };
}

function textFile(path: string, text: string): FileText {
  return { path, size: text.length, text, truncated: false, binary: false, sha256: digestOf(text) };
}

/** A stand-in digest: the tests care that a token round-trips, not what it is. */
function digestOf(text: string): string {
  let hash = 0;
  for (let index = 0; index < text.length; index += 1) {
    hash = (hash * 31 + text.charCodeAt(index)) >>> 0;
  }
  return String(hash).padStart(8, '0').repeat(8).slice(0, 64);
}

/** A workspace with one directory and one file at the root. */
function workspace(overrides: Partial<WorkbenchApi> = {}): WorkbenchApi {
  const files: Record<string, FileText> = {
    'readme.md': textFile('readme.md', '# h\n'),
    'src/main.ts': textFile('src/main.ts', 'export const x = 1;\n'),
  };
  return {
    listDir: (_sessionId, path) =>
      Promise.resolve(
        path === ''
          ? listing('', [
              { name: 'src', kind: 'dir' },
              { name: 'readme.md', kind: 'file', size: 8 },
            ])
          : path === 'src'
            ? listing('src', [{ name: 'main.ts', kind: 'file', size: 21 }])
            : listing(path, []),
      ),
    readFile: (_sessionId, path) => {
      const file = files[path];
      return file === undefined
        ? Promise.reject(new ApiError('bad_request', `no such file: ${path}`, 400))
        : Promise.resolve(file);
    },
    listDiff: () => Promise.resolve([]),
    readDiff: (_sessionId, path) =>
      Promise.resolve({ path, status: 'modified', text: '', truncated: false }),
    saveFile: (_sessionId, path, text) =>
      Promise.resolve({ path, bytes: text.length, sha256: digestOf(text) }),
    revertFile: (_sessionId, path) =>
      Promise.resolve({ path, bytes: 0, sha256: digestOf('') }),
    searchFiles: (_sessionId, query) =>
      Promise.resolve({ query, files: 2, truncated: false, hits: [] }),
    ...overrides,
  };
}

function buttonByText(container: HTMLElement, text: string): HTMLButtonElement {
  const found = Array.from(container.querySelectorAll('button')).find(
    (button) => (button.textContent ?? '').trim() === text,
  );
  if (found === undefined) throw new Error(`no button labelled ${text}`);
  return found;
}

/**
 * The first button whose label starts with `text`, or null.
 *
 * Separate from `buttonByText` because some labels carry a count — "保存全部（2）"
 * — and an exact match would have to be written once per number.
 */
function buttonByTextOrNull(container: HTMLElement, text: string): HTMLButtonElement | null {
  const found = Array.from(container.querySelectorAll('button')).find((button) =>
    (button.textContent ?? '').trim().startsWith(text),
  );
  return found ?? null;
}

function click(button: HTMLButtonElement): void {
  interact(() => {
    button.click();
  });
}

/** The workbench view is one select; tests drive it the way a reader does. */
function chooseView(container: HTMLElement, value: 'editor' | 'turns' | 'diff'): void {
  const select = container.querySelector<HTMLSelectElement>('.wb-view-select');
  if (select === null) throw new Error('no workbench view select');
  interact(() => {
    select.value = value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

describe('Workbench', () => {
  it('starts the docked work surface with the file tree open', async () => {
    const view = mount(
      <Workbench
        dock
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-tree') !== null);
    expect(view.container.querySelector('.wb-row-file')).not.toBeNull();
    click(buttonByText(view.container, '◀ 文件树'));
    expect(view.container.querySelector('.wb-tree')).toBeNull();
    view.unmount();
  });

  it('says the workspace root is empty instead of waiting forever', async () => {
    const api = workspace({ listDir: () => Promise.resolve(listing('', [])) });
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={api}
      />,
    );

    await waitFor(() => (view.container.textContent ?? '').includes('没有列出任何条目'));
    expect(view.container.textContent).toContain('目录确实是空的');
    view.unmount();
  });

  it('expands a directory and then opens a file into a tab', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );

    await waitFor(() => view.container.querySelector('.wb-row-dir[title="src"]') !== null);
    const dir = view.container.querySelector<HTMLButtonElement>('.wb-row-dir[title="src"]');
    if (dir === null) throw new Error('the src row was not drawn');
    click(dir);

    await waitFor(() => (view.container.textContent ?? '').includes('main.ts'));
    const file = view.container.querySelector<HTMLButtonElement>('.wb-row-file[title^="src/main.ts"]');
    if (file === null) throw new Error('the main.ts row was not drawn');
    click(file);

    await waitFor(() => view.container.querySelector('.wb-textarea') !== null);
    const tab = view.container.querySelector('.wb-tab-label');
    expect(tab?.textContent).toContain('main.ts');
    const editor = view.container.querySelector<HTMLTextAreaElement>('.wb-textarea');
    expect(editor?.value).toBe('export const x = 1;\n');
    // Editable: the server in this fixture was started writable, and a pane that
    // refuses keystrokes without saying why is the bug this replaced.
    expect(editor?.readOnly).toBe(false);

    // The row marks the active file, and the header names its path.
    expect(view.container.querySelector('.wb-row-active')?.getAttribute('title')).toContain('src/main.ts');
    expect(view.container.querySelector('.wb-editor-path')?.textContent).toBe('src/main.ts');
    view.unmount();
  });

  it('shows nothing open before a file is picked, and a tab once one is', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    expect(view.container.textContent).toContain('还没有打开任何文件');
    expect(view.container.querySelector('.wb-textarea')).toBeNull();

    const file = view.container.querySelector<HTMLButtonElement>('.wb-row-file[title^="readme.md"]');
    if (file === null) throw new Error('the readme row was not drawn');
    click(file);

    await waitFor(() => view.container.querySelector('.wb-textarea') !== null);
    expect(view.container.querySelector('.wb-tab-label')?.textContent).toContain('readme.md');
    expect(view.container.querySelector<HTMLTextAreaElement>('.wb-textarea')?.value).toBe('# h\n');
    view.unmount();
  });

  // 空面板曾经是一整段说明书：保存键、日志口径、改动列表全常驻。读者此刻只需要
  // 知道「挑一个文件」，其余是想看时再看的事实——所以它们必须在折起的 details 里。
  it('keeps the empty pane to one line and folds the explanation away', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    const empty = view.container.querySelector('.wb-empty');
    if (empty === null) throw new Error('the empty pane was not drawn');
    const line = empty.querySelector('p');
    expect(line?.textContent).toContain('还没有打开任何文件');
    expect(line?.textContent).not.toContain('Ctrl+S');
    const more = empty.querySelector<HTMLDetailsElement>('.wb-empty-more');
    if (more === null) throw new Error('the folded explanation was not drawn');
    expect(more.open).toBe(false);
    // 说明没有删掉：它说的是真的，只是不该常驻。
    expect(more.textContent).toContain('Ctrl+S');
    expect(more.textContent).toContain('file/write');
    view.unmount();
  });

  it('marks a typed buffer unsaved and saves it with Ctrl+S', async () => {
    const saveFile = vi.fn((_sessionId: string, path: string, text: string) =>
      Promise.resolve({ path, bytes: text.length, sha256: digestOf(text) }),
    );
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace({ saveFile })}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    const file = view.container.querySelector<HTMLButtonElement>('.wb-row-file[title^="readme.md"]');
    if (file === null) throw new Error('the readme row was not drawn');
    click(file);
    await waitFor(() => view.container.querySelector('.wb-textarea') !== null);

    const editor = view.container.querySelector<HTMLTextAreaElement>('.wb-textarea');
    if (editor === null) throw new Error('no editor was drawn');
    // React's onChange listens for `input`, so the value and the event both have
    // to be set; assigning alone would leave the store believing nothing changed.
    const setValue = Object.getOwnPropertyDescriptor(
      HTMLTextAreaElement.prototype,
      'value',
    )?.set;
    interact(() => {
      setValue?.call(editor, '# h, edited\n');
      editor.dispatchEvent(new Event('input', { bubbles: true }));
    });

    await waitFor(() => (view.container.textContent ?? '').includes('有未保存的改动'));

    interact(() => {
      editor.dispatchEvent(
        new KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true }),
      );
    });
    await waitFor(() => saveFile.mock.calls.length === 1);
    expect(saveFile).toHaveBeenCalledWith(SESSION, 'readme.md', '# h, edited\n', digestOf('# h\n'));
    await waitFor(() => !(view.container.textContent ?? '').includes('有未保存的改动'));
    view.unmount();
  });

  it('shows the server sentence when a tab cannot be read', async () => {
    // simulated by a workspace whose file is gone after being listed — the same
    // race a real workspace has when a file is deleted while the tab is open.
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace({
          readFile: (_sessionId, path) =>
            Promise.reject(new ApiError('bad_request', `no such file: ${path}`, 400)),
        })}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);

    const file = view.container.querySelector<HTMLButtonElement>('.wb-row-file[title^="readme.md"]');
    if (file === null) throw new Error('the readme row was not drawn');
    click(file);

    await waitFor(() => (view.container.textContent ?? '').includes('no such file: readme.md'));
    expect(view.container.querySelector('.wb-textarea')).toBeNull();
    // The tab survives the failure: dropping it would hide what went wrong.
    expect(view.container.querySelector('.wb-tab-label')?.textContent).toContain('readme.md');
    view.unmount();
  });

  it('opens the diff list from the toolbar and says why it is empty', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);

    chooseView(view.container, 'diff');
    await waitFor(() => (view.container.textContent ?? '').includes('没有改动的文件'));
    expect(view.container.textContent).toContain('工作区不是 git');
    // The editor is replaced, not stacked behind the list.
    expect(view.container.querySelector('.wb-tabs')).toBeNull();
    view.unmount();
  });

  it('opens the per-turn changes when the chat footer asks', async () => {
    const view = mount(
      <Workbench
        dock
        changesRequest={1}
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-turn-pane') !== null);
    expect(view.container.querySelector('.wb-turn')).toBeNull();
    view.unmount();
  });

  it('consumes a file request that arrives before the pane has mounted', async () => {
    // 右栏是 lazy 的：宿主点聊天里的路径时 Workbench 可能还没挂载。请求存在
    // prop 里，挂载后的第一个 effect 就要把它打开，不能丢。
    const view = mount(
      <Workbench
        openRequest={{ seq: 1, path: 'src/main.ts', line: 1 }}
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.textContent?.includes('export const x = 1;') === true);
    const active = view.container.querySelector('.wb-tab-active .wb-tab-label');
    expect(active?.textContent).toContain('main.ts');
    view.unmount();
  });


  it('opens the per-turn changes at the turn the footer named', async () => {
    const turns: TurnChangeTurn[] = [
      {
        turn: 1, added: 2, removed: 0,
        files: [{ path: 'readme.md', added: 2, removed: 0, ranges: [{ from: 1, to: 2 }], coarse: false, cut: false, writes: 1 }],
      },
      {
        turn: 2, added: 5, removed: 1,
        files: [{ path: 'src/main.ts', added: 5, removed: 1, ranges: [{ from: 3, to: 7 }], coarse: false, cut: false, writes: 1 }],
      },
    ];
    const view = mount(
      <Workbench
        dock
        changesRequest={2}
        changesTurn={1}
        turnChanges={turns}
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('[data-turn="1"]') !== null);
    expect(view.container.querySelector('[data-turn="1"]')?.classList.contains('wb-turn-target')).toBe(true);
    expect(view.container.querySelector('[data-turn="2"]')?.classList.contains('wb-turn-target')).toBe(false);
    view.unmount();
  });


  it('docks the compact terminal under the diff without a second socket', async () => {
    const connect = vi.fn(() => ({
      send: vi.fn(),
      close: vi.fn(),
      onFrame: vi.fn(),
      onClose: vi.fn(),
    }));
    const store = new TerminalStore({ sessionId: SESSION, connect });
    const view = mount(
      <Workbench
        dock
        terminal={store}
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-empty-title') !== null);

    chooseView(view.container, 'diff');

    await waitFor(() => view.container.querySelector('.wb-change-split') !== null);
    // The diff keeps the top of the pane; the terminal is the bottom drawer.
    expect(view.container.querySelector('.wb-diff')).not.toBeNull();
    expect(view.container.querySelector('.wb-term-dock')).not.toBeNull();
    expect(connect).toHaveBeenCalledTimes(1);

    view.unmount();
    store.stop();
  });

  it('lists a changed file with its counts and opens it from the row', async () => {
    const changed: DiffEntry[] = [
      { path: 'src/main.ts', status: 'modified', additions: 3, deletions: 1 },
    ];
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace({ listDiff: () => Promise.resolve(changed) })}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    chooseView(view.container, 'diff');

    await waitFor(() => view.container.querySelector('.wb-diff-row') !== null);
    expect(view.container.textContent).toContain('+3');
    expect(view.container.textContent).toContain('-1');

    const row = view.container.querySelector<HTMLButtonElement>('.wb-diff-row');
    if (row === null) throw new Error('the diff row was not drawn');
    click(row);

    // Opening a row leaves the diff view: the editor is what the row asked for.
    await waitFor(() => view.container.querySelector('.wb-textarea') !== null);
    expect(view.container.querySelector('.wb-diff')).toBeNull();
    view.unmount();
  });

  it('collapsing the tree drops its column instead of leaving an empty track', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    const body = (): HTMLElement | null => view.container.querySelector('.wb-body');
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);

    // Four tracks while the tree is drawn: tree, centre, grip, agent. The
    // string is compared by its first track only — jsdom normalises `minmax(0,…)`
    // to `minmax(0px,…)`, and the point of the assertion is the lead track.
    expect(body()?.style.gridTemplateColumns.startsWith('200px minmax(')).toBe(true);

    click(buttonByText(view.container, '◀ 文件树'));
    expect(view.container.querySelector('.wb-tree')).toBeNull();
    // Three, once the tree is gone: a collapsed tree is an absent column, not a
    // 0px track that would swallow the flexible one.
    expect(body()?.style.gridTemplateColumns.startsWith('minmax(')).toBe(true);
    view.unmount();
  });

  it('starts with soft wrap off and toggles it from the toolbar', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-dir[title="src"]') !== null);
    const dir = view.container.querySelector<HTMLButtonElement>('.wb-row-dir[title="src"]');
    if (dir === null) throw new Error('the src row was not drawn');
    click(dir);
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    const file = view.container.querySelector<HTMLButtonElement>('.wb-row-file[title^="src/main.ts"]');
    if (file === null) throw new Error('the main.ts row was not drawn');
    click(file);
    await waitFor(() => view.container.querySelector('.wb-textarea') !== null);

    const editor = (): HTMLTextAreaElement | null =>
      view.container.querySelector<HTMLTextAreaElement>('.wb-textarea');
    expect(editor()?.getAttribute('wrap')).toBe('off');
    const toggle = buttonByText(view.container, '换行');
    expect(toggle.getAttribute('aria-pressed')).toBe('false');
    click(toggle);
    expect(editor()?.getAttribute('wrap')).toBe('soft');
    expect(buttonByText(view.container, '不换行').getAttribute('aria-pressed')).toBe('true');
    view.unmount();
  });

  it('says when the server truncated a file, and when a file is not text', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace({
          readFile: (_sessionId, path) =>
            Promise.resolve(
              path === 'src/main.ts'
                ? {
                    path,
                    size: 2_000_000,
                    text: 'x',
                    truncated: true,
                    binary: false,
                    // No token, deliberately: a truncated read has no digest to
                    // compare, which is exactly the case the server names.
                    sha256: '',
                  }
                : { path, size: 4, text: '', truncated: false, binary: true, sha256: '' },
            ),
        })}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-dir[title="src"]') !== null);
    const dir = view.container.querySelector<HTMLButtonElement>('.wb-row-dir[title="src"]');
    if (dir === null) throw new Error('the src row was not drawn');
    click(dir);
    await waitFor(() => view.container.querySelector('.wb-row-file[title^="src/main.ts"]') !== null);
    const file = view.container.querySelector<HTMLButtonElement>('.wb-row-file[title^="src/main.ts"]');
    if (file === null) throw new Error('the main.ts row was not drawn');
    click(file);

    await waitFor(() => view.container.querySelector('.wb-editor-notice') !== null);
    expect(view.container.querySelector('.wb-editor-notice')?.textContent).toContain('截断');

    // A binary file's notice replaces nothing: the same pane says there is no
    // text, because showing an empty box would look like an empty file.
    const readme = view.container.querySelector<HTMLButtonElement>('.wb-row-file[title^="readme.md"]');
    if (readme === null) throw new Error('the readme row was not drawn');
    click(readme);
    await waitFor(() =>
      (view.container.querySelector('.wb-editor-notice')?.textContent ?? '').includes('不是文本'),
    );
    view.unmount();
  });

  it('keeps a failed diff read visible, with a retry', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace({
          listDiff: () => Promise.reject(new ApiError('http_500', 'git unavailable', 500)),
        })}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    chooseView(view.container, 'diff');

    // 500 是可自愈的失败：store 自己按 400/1200/3000ms 重试三次，消息要等阶梯
    // 走完（约 4.6s）才落到面板上。这里的等待必须比阶梯长，否则量到的是重试还
    // 没结束的那一刻，而不是「失败留下了消息」。
    await waitFor(() => (view.container.textContent ?? '').includes('git unavailable'), 6000);
    expect(buttonByText(view.container, '重试')).toBeDefined();
    view.unmount();
  });

  it('expands a row into its lines and colours them by first character', async () => {
    const changed: DiffEntry[] = [
      { path: 'src/main.ts', status: 'modified', additions: 1, deletions: 1 },
    ];
    const diffText = '@@ -1 +1 @@\n-export const x = 1;\n+export const x = 2;\n';
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace({
          listDiff: () => Promise.resolve(changed),
          readDiff: () => Promise.resolve({ path: 'src/main.ts', status: 'modified', text: diffText, truncated: false }),
        })}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    chooseView(view.container, 'diff');

    await waitFor(() => view.container.querySelector('.wb-diff-toggle') !== null);
    const toggle = view.container.querySelector<HTMLButtonElement>('.wb-diff-toggle');
    if (toggle === null) throw new Error('the diff row has no caret');
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    click(toggle);

    await waitFor(() => view.container.querySelector('.wb-diff-line') !== null);
    // The row stays on screen: judging a change must not cost the list.
    expect(view.container.querySelector('.wb-diff-row')).not.toBeNull();
    expect(view.container.querySelector('.wb-diff-toggle')?.getAttribute('aria-expanded')).toBe('true');

    // Every line is drawn, and each is classified by its own first character
    // rather than by position, so a hunk that starts with `-` stays a deletion.
    const classes = Array.from(view.container.querySelectorAll('.wb-diff-line')).map(
      (line) => line.className,
    );
    expect(classes.some((name) => name.includes('wb-diff-hunk'))).toBe(true);
    expect(classes.some((name) => name.includes('wb-diff-del'))).toBe(true);
    expect(classes.some((name) => name.includes('wb-diff-add'))).toBe(true);
    expect(view.container.textContent).toContain('export const x = 2;');
    view.unmount();
  });

  it('flips one row between the unified text and two columns', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace({
          listDiff: () =>
            Promise.resolve([{ path: 'src/main.ts', status: 'modified', additions: 1, deletions: 1 }]),
          readDiff: () =>
            Promise.resolve({
              path: 'src/main.ts',
              status: 'modified',
              text: '@@ -1 +1 @@\n-export const x = 1;\n+export const x = 2;\n',
              truncated: false,
            }),
        })}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    chooseView(view.container, 'diff');
    await waitFor(() => view.container.querySelector('.wb-diff-toggle') !== null);
    const caret = view.container.querySelector<HTMLButtonElement>('.wb-diff-toggle');
    if (caret === null) throw new Error('no caret');
    click(caret);
    await waitFor(() => view.container.querySelector('.wb-diff-text') !== null);

    const mode = buttonByTextOrNull(view.container, '并排显示');
    if (mode === null) throw new Error('no side-by-side switch');
    click(mode);

    // 两列取代统一文本，而且真的是表格：hunk 头横跨两列，内容行各有左右。
    expect(view.container.querySelector('.wb-side')).not.toBeNull();
    expect(view.container.querySelector('.wb-diff-text')).toBeNull();
    expect(view.container.querySelectorAll('.wb-side tbody tr').length).toBeGreaterThan(1);
    expect(view.container.textContent).toContain('export const x = 2;');

    // 再按一次就回去，且按钮说出自己是「已按下」。
    const back = buttonByTextOrNull(view.container, '统一格式');
    expect(back?.getAttribute('aria-pressed')).toBe('true');
    if (back === null) throw new Error('no switch back');
    click(back);
    expect(view.container.querySelector('.wb-side')).toBeNull();
    expect(view.container.querySelector('.wb-diff-text')).not.toBeNull();
    view.unmount();
  });
  it('asks before a tab with unsaved changes is closed', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    const file = view.container.querySelector<HTMLButtonElement>('.wb-row-file');
    if (file === null) throw new Error('no file row');
    click(file);
    await waitFor(() => view.container.querySelector('.wb-textarea') !== null);

    const editor = view.container.querySelector<HTMLTextAreaElement>('.wb-textarea');
    if (editor === null) throw new Error('no editor');
    const setValue = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
    await interact(() => {
      setValue?.call(editor, '# edited\n');
      editor.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await waitFor(() => (view.container.textContent ?? '').includes('未保存'));

    const close = view.container.querySelector<HTMLButtonElement>('.wb-tab-close');
    if (close === null) throw new Error('no close button');
    await interact(() => {
      click(close);
    });

    // The question is inline and names the file, and the tab is still there.
    await waitFor(() => view.container.querySelector('.wb-confirm') !== null);
    expect(view.container.textContent).toContain('有未保存的改动');
    expect(view.container.querySelector('.wb-tab')).not.toBeNull();

    await interact(() => {
      click(buttonByText(view.container, '继续编辑'));
    });
    expect(view.container.querySelector('.wb-confirm')).toBeNull();
    expect(view.container.querySelector('.wb-tab')).not.toBeNull();
    view.unmount();
  });
});

describe('useWideLayout', () => {
  function Probe() {
    return <span>{useWideLayout() ? 'wide' : 'narrow'}</span>;
  }

  it('answers narrow when the host has no matchMedia', () => {
    // Simulate a host without window.matchMedia (an old embedded view):
    // an unknown viewport gets the screen that was tested.
    vi.stubGlobal('matchMedia', undefined);
    try {
      const view = mount(<Probe />);
      expect(view.container.textContent).toBe('narrow');
      view.unmount();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('follows a matchMedia answer when the host has one', () => {
    const listeners = new Set<() => void>();
    const stub = vi.fn((query: string) => ({
      matches: query === WIDE_QUERY,
      media: query,
      addEventListener: (_event: string, listener: () => void) => listeners.add(listener),
      removeEventListener: (_event: string, listener: () => void) => listeners.delete(listener),
    }));
    vi.stubGlobal('matchMedia', stub);
    try {
      const view = mount(<Probe />);
      expect(stub).toHaveBeenCalledWith(WIDE_QUERY);
      expect(view.container.textContent).toBe('wide');
      view.unmount();
      expect(listeners.size).toBe(0);
    } finally {
      vi.unstubAllGlobals();
    }
  });
  it('restores a row from the diff list and re-reads what it wrote', async () => {
    const revertFile = vi.fn((_sessionId: string, path: string) =>
      Promise.resolve({ path, bytes: 15, sha256: digestOf('export const x = 1;\n') }),
    );
    const readFile = vi.fn((_sessionId: string, path: string) =>
      Promise.resolve(textFile(path, 'export const x = 1;\n')),
    );
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace({
          listDiff: () =>
            Promise.resolve([{ path: 'src/main.ts', status: 'modified', additions: 1, deletions: 1 }]),
          readDiff: () =>
            Promise.resolve({
              path: 'src/main.ts',
              status: 'modified',
              text: '@@ -1 +1 @@\n-export const x = 1;\n+export const x = 2;\n',
              truncated: false,
            }),
          revertFile,
          readFile,
        })}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    chooseView(view.container, 'diff');
    await waitFor(() => view.container.querySelector('.wb-diff-toggle') !== null);

    const toggle = view.container.querySelector<HTMLButtonElement>('.wb-diff-toggle');
    if (toggle === null) throw new Error('no caret');
    click(toggle);
    await waitFor(() => buttonByTextOrNull(view.container, '还原到上次提交') !== null);

    await interact(async () => {
      buttonByText(view.container, '还原到上次提交').click();
    });
    await waitFor(() => revertFile.mock.calls.length === 1);
    // The restore names the file and nothing else: the committed bytes are the
    // server's to read, so there is no version for the client to send.
    expect(revertFile).toHaveBeenCalledWith(SESSION, 'src/main.ts');
    // The row is re-read, because the list still describes the change that was
    // just undone until something asks again.
    expect(readFile).toHaveBeenCalled();
    view.unmount();
  });

  it('offers one button for all dirty tabs and none when there are none', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);
    // A permanent "save all" next to one clean tab teaches the operator to
    // ignore buttons, so it is absent until something is actually dirty.
    expect(buttonByTextOrNull(view.container, '保存全部')).toBeNull();

    const file = view.container.querySelector<HTMLButtonElement>('.wb-row-file');
    if (file === null) throw new Error('no file row');
    click(file);
    await waitFor(() => view.container.querySelector('.wb-textarea') !== null);
    const editor = view.container.querySelector<HTMLTextAreaElement>('.wb-textarea');
    if (editor === null) throw new Error('no editor');
    const setValue = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
    await interact(() => {
      setValue?.call(editor, '# edited\n');
      editor.dispatchEvent(new Event('input', { bubbles: true }));
    });

    await waitFor(() => buttonByTextOrNull(view.container, '保存全部') !== null);
    expect(view.container.textContent).toContain('保存全部（1）');
    view.unmount();
  });

  it('opens the file the chat column asked for, at the line it named', async () => {
    const view = mount(
      <Workbench
        sessionId={SESSION}
        head={<span>head</span>}
        agent={<span>agent</span>}
        connecting={false}
        needsResync={false}
        api={workspace()}
      />,
    );
    await waitFor(() => view.container.querySelector('.wb-row-file') !== null);

    // 中列的消息引用走这条通道：没有这一条，「点文件名」就是一次点了没反应的点击。
    await interact(() => {
      expect(openInWorkbench({ sessionId: SESSION, path: 'src/main.ts', line: 12 })).toBe(true);
    });
    await waitFor(() => view.container.querySelector('.wb-tab') !== null);
    expect(view.container.textContent).toContain('main.ts');

    // 没人接的时候必须说没人接：调用方据此拒绝，而不是假装打开过。
    expect(openInWorkbench({ sessionId: 'some-other-session', path: 'src/main.ts' })).toBe(false);
    view.unmount();
    expect(openInWorkbench({ sessionId: SESSION, path: 'src/main.ts' })).toBe(false);
  });
});

