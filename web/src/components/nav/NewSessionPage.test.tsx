// New-session page: one composer, one line of choices. These tests are about
// what the first screen promises — the caret is already in the box, Enter starts
// the session, and the request repeats exactly what the page showed.
import { afterEach, describe, expect, it } from 'vitest';
import { interact, mount, typeInto, waitFor, type Mounted } from '../../test/render';
import type { WorkbenchInfo } from '../../api/core/protocol';
import type { AgentPreset } from '../../state/presets/agentPresets';
import { NewSessionPage, canCreate, type CreateRequest, type NewSessionPageProps } from './NewSessionPage';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

function pack(partial: Partial<WorkbenchInfo> & { slug: string }): WorkbenchInfo {
  return {
    name: partial.slug,
    description: '一个能力包',
    emoji: '🧰',
    dock: 'none',
    tabs: [],
    tools: ['*'],
    deny: [],
    skills: [],
    experts: [],
    builtin: true,
    path: 'D:\\h\\workbenches\\' + partial.slug,
    ...partial,
  };
}

const PACKS: WorkbenchInfo[] = [
  pack({ slug: 'general', name: '通用', emoji: '🌱', builtin: true }),
  pack({
    slug: 'coder',
    name: '编码',
    emoji: '🛠',
    builtin: false,
    description: '写代码、跑测试、看差异。'.repeat(20),
  }),
];

function props(overrides: Partial<NewSessionPageProps> = {}): NewSessionPageProps {
  return {
    packs: PACKS,
    approvals: ['never', 'web', 'always'],
    defaultApprove: 'web',
    loading: false,
    error: null,
    creating: false,
    createError: null,
    // The folder comes from the conversation column; this page only reports it.
    workspace: 'D:\\h',
    defaultSlug: 'general',
    onCreate: () => undefined,
    onRetry: () => undefined,
    ...overrides,
  };
}

function preset(partial: Partial<AgentPreset> & { id: string; workbench: string }): AgentPreset {
  return {
    name: partial.id,
    description: '',
    model: '',
    createdAt: 0,
    updatedAt: 0,
    ...partial,
  };
}

function box(container: HTMLElement): HTMLTextAreaElement {
  const found = container.querySelector('[data-testid="new-prompt"]');
  if (found === null) throw new Error('no prompt box');
  return found as HTMLTextAreaElement;
}

function select(container: HTMLElement, testId: string): HTMLSelectElement {
  const found = container.querySelector(`[data-testid="${testId}"]`);
  if (found === null) throw new Error(`no ${testId}`);
  return found as HTMLSelectElement;
}

/** Choose an option the way a person would: set the value, then fire change. */
function choose(element: HTMLSelectElement, value: string): void {
  interact(() => {
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set?.call(element, value);
    element.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

function press(element: HTMLElement, key: string, shift = false): void {
  interact(() => {
    element.dispatchEvent(new KeyboardEvent('keydown', { key, shiftKey: shift, bubbles: true }));
  });
}

function startButton(container: HTMLElement): HTMLButtonElement {
  const found = container.querySelector('.nav-start-go');
  if (found === null) throw new Error('no start button');
  return found as HTMLButtonElement;
}

describe('NewSessionPage', () => {
  it('opens with the caret in the box and every pack in one select', () => {
    live = mount(<NewSessionPage {...props()} />);
    const { container } = live;

    // 打开就能用：光标在输入框里，不用先找地方点。
    expect(document.activeElement).toBe(box(container));
    expect(box(container).getAttribute('placeholder')).toContain('Enter');

    const workbench = select(container, 'new-workbench');
    expect([...workbench.options].map((option) => option.value)).toEqual(['general', 'coder']);
    expect([...workbench.querySelectorAll('optgroup')].map((group) => group.getAttribute('label')))
      .toEqual(['内置', '自定义']);
    expect(workbench.options[0]?.textContent).toContain('默认');
    expect(select(container, 'new-approval').value).toBe('web');
    // 路径和工作台说明各一句，不是一块摘要面板。
    expect(container.querySelector('[data-testid="new-where"]')?.textContent).toBe('D:\\h');
    expect(container.querySelector('.nav-start-note')?.textContent).toContain('不预设行业的助手');
  });

  it('offers General and Coding while leaving custom packs alone', () => {
    live = mount(
      <NewSessionPage
        {...props({
          packs: [
            ...PACKS,
            pack({ slug: 'chat', name: '对话', builtin: true }),
            pack({ slug: 'writing', name: '写作', builtin: true }),
          ],
        })}
      />,
    );
    const workbench = select(live.container, 'new-workbench');
    expect([...workbench.options].map((option) => option.value)).toEqual(['general', 'coder']);
    expect(live.container.textContent).not.toContain('写作');
    expect(live.container.textContent).not.toContain('对话');
  });

  it('starts on Enter with what was typed, trimmed', () => {
    const requests: CreateRequest[] = [];
    live = mount(<NewSessionPage {...props({ onCreate: (req) => requests.push(req) })} />);
    const { container } = live;

    typeInto(box(container), '  修一下登录页的报错  ');
    press(box(container), 'Enter');

    expect(requests).toEqual([{
      workspace: 'D:\\h',
      workbench: 'general',
      model: '',
      approve: 'web',
      prompt: '修一下登录页的报错',
    }]);
  });

  it('keeps the newline on Shift+Enter instead of starting', () => {
    const requests: CreateRequest[] = [];
    live = mount(<NewSessionPage {...props({ onCreate: (req) => requests.push(req) })} />);
    const { container } = live;

    typeInto(box(container), '第一行');
    press(box(container), 'Enter', true);

    expect(requests).toEqual([]);
    expect(box(container).value).toBe('第一行');
  });

  it('keeps the button off until there is something to do and a folder to do it in', () => {
    live = mount(<NewSessionPage {...props()} />);
    expect(startButton(live.container).disabled).toBe(true);
    live.unmount();

    live = mount(<NewSessionPage {...props({ workspace: '' })} />);
    typeInto(box(live.container), '做点什么');
    expect(startButton(live.container).disabled).toBe(true);
    expect(live.container.querySelector('[data-testid="new-where"]')?.textContent).toBe('先在左栏选一个文件夹');
    live.unmount();

    live = mount(<NewSessionPage {...props({ creating: true })} />);
    typeInto(box(live.container), '做点什么');
    expect(startButton(live.container).disabled).toBe(true);
    expect(startButton(live.container).textContent).toContain('正在创建');
  });

  it('rewrites the note and drops the preset when another workbench is picked', async () => {
    const presets = [preset({ id: 'p1', name: '写长篇', workbench: 'coder', model: 'm1' })];
    live = mount(<NewSessionPage {...props({ presets, defaultPresetId: 'p1' })} />);
    const { container } = live;

    const presetSelect = () => select(container, 'new-preset');
    await waitFor(() => presetSelect().value === 'p1');
    expect(select(container, 'new-workbench').value).toBe('coder');
    expect((container.querySelector('[data-testid="new-model"]') as HTMLInputElement).value).toBe('m1');

    choose(select(container, 'new-workbench'), 'general');
    expect(select(container, 'new-workbench').value).toBe('general');
    expect(presetSelect().value).toBe('');
    // The model the preset filled in is the reader's now; changing the pack does
    // not silently rewrite it.
    expect((container.querySelector('[data-testid="new-model"]') as HTMLInputElement).value).toBe('m1');
  });

  it('applies a preset and goes back to custom when the model is edited', () => {
    const presets = [
      preset({ id: 'p1', name: '通用', workbench: 'general', model: 'm1' }),
      preset({ id: 'p2', name: '编码', workbench: 'coder', model: 'm2' }),
    ];
    live = mount(<NewSessionPage {...props({ presets })} />);
    const { container } = live;

    choose(select(container, 'new-preset'), 'p2');
    expect(select(container, 'new-workbench').value).toBe('coder');
    expect((container.querySelector('[data-testid="new-model"]') as HTMLInputElement).value).toBe('m2');

    typeInto(container.querySelector('[data-testid="new-model"]') as HTMLInputElement, 'm3');
    expect(select(container, 'new-preset').value).toBe('');
    expect(select(container, 'new-workbench').value).toBe('coder');
  });

  it('sends the approval mode the server exposed and the reader picked', () => {
    const requests: CreateRequest[] = [];
    live = mount(<NewSessionPage {...props({ onCreate: (req) => requests.push(req) })} />);
    const { container } = live;

    choose(select(container, 'new-approval'), 'always');
    typeInto(box(container), '跑一次测试');
    interact(() => startButton(container).click());

    expect(requests).toEqual([{
      workspace: 'D:\\h',
      workbench: 'general',
      model: '',
      approve: 'always',
      prompt: '跑一次测试',
    }]);
  });

  it('names the reason a relative folder cannot be used', () => {
    live = mount(<NewSessionPage {...props({ workspace: 'h' })} />);
    const { container } = live;
    typeInto(box(container), '做点什么');

    expect(startButton(container).disabled).toBe(true);
    expect(container.querySelector('[data-testid="new-where"]')?.textContent)
      .toBe('必须是已存在的绝对路径，例如 D:\\h');
  });

  it('makes the workspace a chooser on this page, not a line of small print', () => {
    const picks: number[] = [];
    const choices: string[] = [];
    live = mount(
      <NewSessionPage
        {...props({
          workspaces: ['D:\\h', 'D:\\work\\other'],
          onPickWorkspace: () => {
            picks.push(1);
          },
          onChooseWorkspace: (path) => choices.push(path),
        })}
      />,
    );
    const pick = live.container.querySelector<HTMLButtonElement>('[data-testid="new-workspace-pick"]');
    if (pick === null) throw new Error('no workspace picker');
    expect(pick.textContent).toContain('h');
    interact(() => pick.click());
    expect(picks).toHaveLength(1);

    const recent = live.container.querySelector<HTMLButtonElement>('.nav-start-workspace-chip');
    if (recent === null) throw new Error('no recent workspace chip');
    expect(recent.textContent).toBe('other');
    interact(() => recent.click());
    expect(choices).toEqual(['D:\\work\\other']);
    // With the chooser present, the old path line is gone: one fact, one place.
    expect(live.container.querySelector('[data-testid="new-where"]')).toBeNull();
  });

  it('says the server has no packs instead of faking a composer', () => {
    const requests: CreateRequest[] = [];
    live = mount(<NewSessionPage {...props({ packs: [], onCreate: (req) => requests.push(req) })} />);
    const { container } = live;
    expect(container.textContent).toContain('这个服务器没有提供工作台能力包');
    expect(container.querySelector('[data-testid="new-prompt"]')).toBeNull();
    expect(requests).toEqual([]);
  });

  it('shows the catalog error with a retry that reaches onRetry', () => {
    let retries = 0;
    live = mount(
      <NewSessionPage
        {...props({
          packs: [],
          error: 'workbench_read_failed: 目录不存在',
          onRetry: () => {
            retries += 1;
          },
        })}
      />,
    );
    const { container } = live;
    expect(container.textContent).toContain('workbench_read_failed: 目录不存在');
    // An error is not an empty catalog: that sentence would be a different claim.
    expect(container.textContent).not.toContain('这个服务器没有提供工作台能力包');
    interact(() => (container.querySelector('.nav-retry') as HTMLElement).click());
    expect(retries).toBe(1);
  });

  it('shows createError verbatim', () => {
    live = mount(<NewSessionPage {...props({ createError: 'invalid_request: 工作区不存在' })} />);
    const alert = live.container.querySelector('.nav-create-error');
    expect(alert?.getAttribute('role')).toBe('alert');
    expect(alert?.textContent).toBe('invalid_request: 工作区不存在');
  });

  it('does not draw an approval picker when the server exposed no choice', () => {
    live = mount(<NewSessionPage {...props({ approvals: [], defaultApprove: '' })} />);
    expect(live.container.querySelector('[data-testid="new-approval"]')).toBeNull();
  });

  it('canCreate refuses relative paths, an empty prompt, a missing pack and a create in flight', () => {
    const ok = { pack: PACKS[0], workspace: 'D:\\h', creating: false, prompt: '做点什么' };
    expect(canCreate(ok)).toBe(true);
    expect(canCreate({ ...ok, workspace: 'h' })).toBe(false);
    expect(canCreate({ ...ok, prompt: '   ' })).toBe(false);
    expect(canCreate({ ...ok, pack: undefined })).toBe(false);
    expect(canCreate({ ...ok, creating: true })).toBe(false);
    expect(canCreate({ ...ok, workspace: '/home/u/h' })).toBe(true);
  });
});
