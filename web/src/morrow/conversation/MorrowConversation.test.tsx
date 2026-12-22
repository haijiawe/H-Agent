
// assistant 正文的 Markdown 块：本树原来把整段文本塞进一个 <p>，代码块与标题
// 都会变成字面量。这些用例钉住「真的按块渲染」，而不是钉住某段文案。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MorrowConversation } from './MorrowConversation';
import { demoModel } from '../shared/demo';
import { interact, mount, waitFor } from '../../test/render';
import type { MorrowShellModel } from '../shared/types';
import { preferencesStore } from '../../state/preferences/preferences';
import type { AgentClient } from '../../api/core/client';
import { pluginRuntime } from '../../plugins/runtime';

function modelWith(messages: MorrowShellModel['messages']): MorrowShellModel {
  return { ...demoModel('demo-morrow'), messages };
}

const PROCESS_MODEL = modelWith([
  { kind: 'turn', id: 'r1', turn: 1 },
  { kind: 'user', id: 'u1', text: '修一下设置' },
  { kind: 'thinking', id: 't1', text: '先读设置页', done: true },
  {
    kind: 'exec',
    id: 'e1',
    title: '读取设置页',
    status: 'done',
    items: [{ id: 'i1', label: 'read SettingsPage.tsx', status: 'done' }],
  },
  { kind: 'assistant', id: 'a1', text: '改好了。' },
]);

afterEach(() => {
  preferencesStore().reset();
});

describe('MorrowConversation markdown', () => {
  it('renders a fenced block as <pre>, not as literal backticks', () => {
    const view = mount(
      <MorrowConversation model={modelWith([{ kind: 'assistant', id: 'a1', text: '看这段：\n\n```css\n.x { color: red }\n```\n' }])} />,
    );
    const pre = view.container.querySelector('.mo-md-code');
    expect(pre).not.toBeNull();
    expect(pre?.textContent).toContain('.x { color: red }');
    // 反引号不许作为字面量出现在正文里。
    expect(view.container.textContent ?? '').not.toContain('```');
    view.unmount();
  });

  it('renders a heading as a heading element', () => {
    const view = mount(
      <MorrowConversation model={modelWith([{ kind: 'assistant', id: 'a2', text: '### 三个不变量\n\n正文' }])} />,
    );
    const heading = view.container.querySelector('h3.mo-md-heading');
    expect(heading?.textContent).toBe('三个不变量');
    view.unmount();
  });

  it('renders inline code and bold inside a paragraph', () => {
    const view = mount(
      <MorrowConversation model={modelWith([{ kind: 'assistant', id: 'a3', text: '用 `--gold` 而不是 **大面积** 铺色' }])} />,
    );
    expect(view.container.querySelector('code.mo-inline-code')?.textContent).toBe('--gold');
    expect(view.container.querySelector('strong')?.textContent).toBe('大面积');
    view.unmount();
  });

  it('keeps the streaming caret while the message is streaming', () => {
    const view = mount(
      <MorrowConversation model={modelWith([{ kind: 'assistant', id: 'a4', text: '正在写', streaming: true }])} />,
    );
    expect(view.container.querySelector('.mo-caret')).not.toBeNull();
    view.unmount();
  });

  it('folds a thinking row to one line and opens on click', () => {
    const view = mount(
      <MorrowConversation model={modelWith([{ kind: 'thinking', id: 't1', text: '先读 docs/18', done: true }])} />,
    );
    const head = view.container.querySelector<HTMLButtonElement>('.mo-thinking-head');
    if (head === null) throw new Error('missing thinking head');
    expect(head.getAttribute('aria-expanded')).toBe('false');
    expect(view.container.querySelector('.mo-thinking-body')).toBeNull();
    interact(() => head.click());
    expect(view.container.querySelector('.mo-thinking-body')?.textContent).toBe('先读 docs/18');
    view.unmount();
  });

  it('draws the plan row once, not per message', () => {
    const view = mount(<MorrowConversation model={demoModel('demo-morrow')} />);
    // 计划条在 shell 的 dock 里，对话流里不该重复画一份。
    expect(view.container.querySelectorAll('.mo-plan-inline').length).toBe(
      demoModel('demo-morrow').messages.filter((m) => m.kind === 'plan').length,
    );
    view.unmount();
  });

  it('opens a tool item into its real arguments and result', () => {
    const model = modelWith([
      {
        kind: 'exec',
        id: 'e1',
        title: 'read',
        status: 'done',
        items: [
          {
            id: 'i1',
            label: 'read',
            status: 'done',
            args: { path: 'README.md' },
            output: '# Hearth',
            durationMs: 42,
          },
        ],
      },
    ]);
    const view = mount(<MorrowConversation model={model} />);
    const group = view.container.querySelector<HTMLButtonElement>('.mo-exec-head');
    if (group === null) throw new Error('missing exec group');
    interact(() => group.click());
    const item = view.container.querySelector<HTMLButtonElement>('.mo-exec-item-head');
    if (item === null) throw new Error('missing exec item');
    expect(item.textContent).toContain('42 ms');
    interact(() => item.click());
    const detail = view.container.querySelector('.mo-exec-detail');
    expect(detail?.textContent).toContain('"path": "README.md"');
    expect(detail?.textContent).toContain('# Hearth');
    view.unmount();
  });

  it('draws historical attachments under the user message', () => {
    const onOpenFile = vi.fn();
    const model = modelWith([
      {
        kind: 'user',
        id: 'u1',
        text: '看这两个',
        attachments: [
          { id: 'blob1', kind: 'image', name: 'shot.png', bytes: 32, mediaType: 'image/png' },
          { kind: 'file', path: 'README.md', name: 'README.md', bytes: 10 },
        ],
      },
    ]);
    const view = mount(<MorrowConversation model={model} onOpenFile={onOpenFile} />);
    const gallery = view.container.querySelector('.mo-attachment-gallery');
    expect(gallery).not.toBeNull();
    expect(view.container.querySelector('.mo-gallery-image')?.getAttribute('aria-label')).toContain('shot.png');
    const file = view.container.querySelector<HTMLButtonElement>('.mo-gallery-file');
    if (file === null) throw new Error('missing file attachment');
    interact(() => file.click());
    expect(onOpenFile).toHaveBeenCalledWith({ path: 'README.md' });
    view.unmount();
  });

  it('opens a file path from assistant prose at the named line', () => {
    const onOpenFile = vi.fn();
    const view = mount(
      <MorrowConversation
        model={modelWith([{ kind: 'assistant', id: 'a5', text: '看 `web/src/App.tsx:42` 这一行' }])}
        onOpenFile={onOpenFile}
      />,
    );
    const file = view.container.querySelector<HTMLButtonElement>('button.mo-inline-file');
    if (file === null) throw new Error('missing file button');
    interact(() => file.click());
    expect(onOpenFile).toHaveBeenCalledWith({ path: 'web/src/App.tsx', line: 42 });
    view.unmount();
  });

  it('turns the turn +/− badge into the per-turn changes entry', () => {
    const onOpenChanges = vi.fn();
    const view = mount(
      <MorrowConversation
        model={modelWith([{ kind: 'turn', id: 'r1', turn: 1 }])}
        turnChanges={[{
          turn: 1,
          files: [{
            path: 'web/src/App.tsx',
            added: 5,
            removed: 2,
            ranges: [],
            coarse: false,
            cut: false,
            writes: 1,
          }],
          added: 5,
          removed: 2,
        }]}
        onOpenChanges={onOpenChanges}
      />,
    );
    const badge = view.container.querySelector<HTMLButtonElement>('.mo-turn-changes');
    expect(badge?.textContent).toContain('+5');
    expect(badge?.textContent).toContain('−2');
    if (badge === null) throw new Error('missing turn changes badge');
    interact(() => badge.click());
    expect(onOpenChanges).toHaveBeenCalledWith(1);
    view.unmount();
  });
});

describe('MorrowConversation process visibility', () => {
  it('brief hides thinking, tool groups and turn separators', () => {
    preferencesStore().setProcess('brief');
    const view = mount(<MorrowConversation model={PROCESS_MODEL} />);
    expect(view.container.querySelector('.mo-msg-user')).not.toBeNull();
    expect(view.container.querySelector('.mo-msg-assistant')).not.toBeNull();
    expect(view.container.querySelector('.mo-msg-thinking')).toBeNull();
    expect(view.container.querySelector('.mo-msg-exec')).toBeNull();
    expect(view.container.querySelector('.mo-msg-turn')).toBeNull();
    view.unmount();
  });

  it('standard keeps them folded, verbose opens them', () => {
    preferencesStore().setProcess('standard');
    const standard = mount(<MorrowConversation model={PROCESS_MODEL} />);
    const thinking = standard.container.querySelector<HTMLButtonElement>('.mo-thinking-head');
    const exec = standard.container.querySelector<HTMLButtonElement>('.mo-exec-head');
    expect(thinking?.getAttribute('aria-expanded')).toBe('false');
    expect(exec?.getAttribute('aria-expanded')).toBe('false');
    standard.unmount();

    preferencesStore().setProcess('verbose');
    const verbose = mount(<MorrowConversation model={PROCESS_MODEL} />);
    expect(verbose.container.querySelector('.mo-thinking-head')?.getAttribute('aria-expanded')).toBe('true');
    expect(verbose.container.querySelector('.mo-exec-head')?.getAttribute('aria-expanded')).toBe('true');
    expect(verbose.container.querySelector('.mo-exec-item')?.textContent).toContain('read SettingsPage.tsx');
    verbose.unmount();
  });

  it('subscribes live, so changing the setting updates an open conversation', () => {
    preferencesStore().setProcess('standard');
    const view = mount(<MorrowConversation model={PROCESS_MODEL} />);
    expect(view.container.querySelector('.mo-msg-exec')).not.toBeNull();
    interact(() => preferencesStore().setProcess('brief'));
    expect(view.container.querySelector('.mo-msg-exec')).toBeNull();
    expect(view.container.querySelector('.mo-msg-thinking')).toBeNull();
    view.unmount();
  });
});

describe('MorrowConversation message actions', () => {
  it('copies the assistant text through the clipboard', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });
    const view = mount(
      <MorrowConversation model={modelWith([{ kind: 'assistant', id: 'a1', text: '把这段复制走' }])} />,
    );
    const copy = view.container.querySelector<HTMLButtonElement>('[aria-label="复制消息"]');
    expect(copy).not.toBeNull();
    interact(() => copy?.click());
    await waitFor(() => writeText.mock.calls.length > 0);
    expect(writeText).toHaveBeenCalledWith('把这段复制走');
    expect(copy?.title).toBe('已复制');
    view.unmount();
  });

  it('records a like against the real assistant seq, and toggles it off', async () => {
    const onFeedback = vi.fn().mockResolvedValue(true);
    const view = mount(
      <MorrowConversation
        model={modelWith([{ kind: 'assistant', id: 'a1', text: '答案', seq: 12 }])}
        onFeedback={onFeedback}
      />,
    );
    const like = view.container.querySelector<HTMLButtonElement>('[aria-label="这条回答有帮助"]');
    expect(like).not.toBeNull();
    interact(() => like?.click());
    await waitFor(() => onFeedback.mock.calls.length > 0);
    expect(onFeedback).toHaveBeenCalledWith(12, 'like');
    await waitFor(() => like?.getAttribute('aria-pressed') === 'true');
    interact(() => like?.click());
    await waitFor(() => like?.getAttribute('aria-pressed') === 'false');
    expect(onFeedback).toHaveBeenLastCalledWith(12, 'like');
    view.unmount();
  });

  it('does not draw feedback when the message has no seq', () => {
    const view = mount(
      <MorrowConversation
        model={modelWith([{ kind: 'assistant', id: 'a1', text: '演示消息' }])}
        onFeedback={vi.fn().mockResolvedValue(true)}
      />,
    );
    expect(view.container.querySelector('[aria-label="这条回答有帮助"]')).toBeNull();
    expect(view.container.querySelector('[aria-label="复制消息"]')).not.toBeNull();
    view.unmount();
  });

  it('branches at the end seq of a completed turn', async () => {
    const onBranch = vi.fn().mockResolvedValue(true);
    const view = mount(
      <MorrowConversation
        model={modelWith([
          { kind: 'turn', id: 'r1', turn: 1, seq: 3, endSeq: 9 },
          { kind: 'user', id: 'u1', text: '问题' },
          { kind: 'assistant', id: 'a1', text: '答案' },
        ])}
        onBranch={onBranch}
      />,
    );
    const branch = view.container.querySelector<HTMLButtonElement>('.mo-turn-branch');
    expect(branch).not.toBeNull();
    interact(() => branch?.click());
    await waitFor(() => onBranch.mock.calls.length > 0);
    expect(onBranch).toHaveBeenCalledWith(9);
    view.unmount();
  });

  it('原生插件可通过 conversation.user.text 接管 Morrow 用户气泡', async () => {
    let dispose: (() => void) | undefined;
    await pluginRuntime.registerModule(
      { id: 'morrow-user-text-demo', name: 'Morrow user text demo', version: '1.0.0' },
      { baseUrl: 'http://127.0.0.1:1' } as unknown as AgentClient,
      {
        activate(ctx) {
          dispose = ctx.registerSlot('conversation.user.text', {
            id: 'takeover',
            render(props) {
              return <span className="plugin-user-text">plugin:{String(props.text)}</span>;
            },
          });
        },
      },
    );
    const view = mount(
      <MorrowConversation model={modelWith([{ kind: 'user', id: 'u1', text: 'hello @[Tag](dsh-plugin:demo) end' }])} />,
    );
    expect(view.container.querySelector('[data-plugin-slot-host="conversation.user.text"]')).not.toBeNull();
    expect(view.container.querySelector('.plugin-user-text')?.textContent).toBe(
      'plugin:hello @[Tag](dsh-plugin:demo) end',
    );
    interact(() => {
      dispose?.();
    });
    view.unmount();
  });
});
