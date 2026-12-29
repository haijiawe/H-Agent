import { describe, expect, it, vi } from 'vitest';
import { SubagentPanel } from './SubagentPanel';
import type { SubagentRow, SubagentTree } from '../../api/collaboration/subagents';
import { interact, mount, typeInto, waitFor } from '../../test/render';

function row(overrides: Partial<SubagentRow> = {}): SubagentRow {
  return {
    sessionId: 'child-a',
    name: 'agent-1',
    mode: 'one-shot',
    path: 'lead/agent-1',
    depth: 1,
    children: [],
    ...overrides,
  };
}

function tree(rows: SubagentRow[], count = rows.length): SubagentTree {
  return { session: 'root', count, subagents: rows };
}

describe('SubagentPanel', () => {
  it('stays out of the way when the session never delegated', () => {
    const { container, unmount } = mount(<SubagentPanel tree={tree([])} />);
    // No create form is offered here, so the panel still has to say the tree is
    // empty rather than rendering a zero-row table.
    expect(container.textContent).toContain('没有子代理');
    unmount();
  });

  it('does not repeat the empty tree when the create form is offered', () => {
    const { container, unmount } = mount(
      <SubagentPanel tree={tree([])} onSpawn={async () => undefined} />,
    );
    expect(container.textContent).toContain('本会话下有 0 个子代理');
    expect(container.querySelector('.subagents-empty')).toBeNull();
    unmount();
  });

  it('renders nothing at all before the first read', () => {
    const { container, unmount } = mount(<SubagentPanel tree={null} />);
    expect(container.textContent).toBe('');
    unmount();
  });

  it('names each child with its settled time', () => {
    const { container, unmount } = mount(
      <SubagentPanel
        tree={tree([
          row({
            sessionId: 'child-a',
            name: 'agent-1',
            timing: { settledMs: 1500, active: false, turns: 2 },
          }),
        ])}
      />,
    );
    const text = container.textContent ?? '';
    expect(text).toContain('本会话下有 1 个子代理');
    expect(text).toContain('agent-1');
    expect(text).toContain('已在 1.5 s 内结束，共 2 轮');
    expect(text).toContain('工时：累计 1.5 s · 2 轮 · 0 进行中');
    unmount();
  });

  it('marks a live child as working', () => {
    const { container, unmount } = mount(
      <SubagentPanel
        tree={tree([
          row({ sessionId: 'child-a', timing: { settledMs: 0, active: true, turns: 1 } }),
        ])}
      />,
    );
    expect(container.textContent).toContain('正在工作');
    unmount();
  });

  it('keeps a broken child visible with its diagnostic', () => {
    const { container, unmount } = mount(
      <SubagentPanel
        tree={tree([
          row({
            sessionId: 'ghost',
            name: 'agent-2',
            diagnostic: { kind: 'unavailable', detail: 'no session log for this child' },
          }),
        ])}
      />,
    );
    const text = container.textContent ?? '';
    expect(text).toContain('agent-2');
    expect(text).toContain('unavailable');
    unmount();
  });

  it('indents by depth so the tree reads as a tree', () => {
    const { container, unmount } = mount(
      <SubagentPanel
        tree={tree(
          [
            row({ sessionId: 'a', name: 'agent-1', depth: 1, children: [row({ sessionId: 'b', name: 'agent-2', depth: 2 })] }),
          ],
          2,
        )}
      />,
    );
    const rows = container.querySelectorAll('.subagent-row');
    expect(rows).toHaveLength(2);
    expect((rows[0] as HTMLElement).style.marginLeft).toBe('0px');
    expect((rows[1] as HTMLElement).style.marginLeft).toBe('12px');
    unmount();
  });

  it('points at the CLI when the read failed', () => {
    const { container, unmount } = mount(
      <SubagentPanel tree={null} error="404 no such endpoint" />,
    );
    const text = container.textContent ?? '';
    expect(text).toContain('无法读取子代理树');
    expect(text).toContain('h-agent subagent tree');
    unmount();
  });

  it('opens the child transcript only when a viewer is wired', async () => {
    const onOpen = vi.fn();
    const view = mount(
      <SubagentPanel
        tree={tree([row({ sessionId: 'child-a', name: 'agent-1' })])}
        onOpen={onOpen}
      />,
    );
    const open = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '对话',
    );
    expect(open).toBeDefined();
    interact(() => open?.click());
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ sessionId: 'child-a' }));
    view.unmount();
  });

  it('does not offer a transcript button without a viewer', () => {
    const { container, unmount } = mount(
      <SubagentPanel tree={tree([row({ sessionId: 'child-a', name: 'agent-1' })])} />,
    );
    expect(
      [...container.querySelectorAll<HTMLButtonElement>('button')].some(
        (button) => button.textContent === '对话',
      ),
    ).toBe(false);
    unmount();
  });

  it('prompts only a continuable child, with the trimmed text', async () => {
    const onPrompt = vi.fn(async () => undefined);
    const view = mount(
      <SubagentPanel
        tree={tree([
          row({ sessionId: 'live', name: 'agent-live', mode: 'continuable' }),
          row({ sessionId: 'once', name: 'agent-once', mode: 'one-shot' }),
        ])}
        onPrompt={onPrompt}
      />,
    );
    const buttons = [...view.container.querySelectorAll<HTMLButtonElement>('button')];
    const prompt = buttons.filter((button) => button.textContent === '派工');
    // One button, on the continuable row: the one-shot row must not offer it.
    expect(prompt).toHaveLength(1);
    interact(() => prompt[0]?.click());
    const textarea = view.container.querySelector<HTMLTextAreaElement>('.subagent-prompt-text');
    expect(textarea).not.toBeNull();
    if (textarea === null) throw new Error('no prompt box');
    typeInto(textarea, '  next turn  ');
    const form = view.container.querySelector<HTMLFormElement>('.subagent-prompt');
    interact(() => form?.requestSubmit());
    await waitFor(() => onPrompt.mock.calls.length > 0);
    expect(onPrompt).toHaveBeenCalledWith('live', 'next turn');
    view.unmount();
  });

  it('offers stop only on a live child and wires it to the child id', async () => {
    const onInterrupt = vi.fn(async () => undefined);
    const view = mount(
      <SubagentPanel
        tree={tree([
          row({
            sessionId: 'live',
            name: 'agent-live',
            timing: { settledMs: 0, active: true, turns: 1 },
          }),
          row({
            sessionId: 'done',
            name: 'agent-done',
            timing: { settledMs: 1200, active: false, turns: 1 },
          }),
        ])}
        onInterrupt={onInterrupt}
      />,
    );
    const stops = [...view.container.querySelectorAll<HTMLButtonElement>('button')].filter(
      (button) => button.textContent === '停止',
    );
    expect(stops).toHaveLength(1);
    interact(() => stops[0]?.click());
    await waitFor(() => onInterrupt.mock.calls.length > 0);
    expect(onInterrupt).toHaveBeenCalledWith('live');
    view.unmount();
  });

  it('offers retry only on a settled, readable child and wires it to the id', async () => {
    const onRetry = vi.fn(async () => undefined);
    const view = mount(
      <SubagentPanel
        tree={tree([
          row({
            sessionId: 'live',
            name: 'agent-live',
            timing: { settledMs: 0, active: true, turns: 1 },
          }),
          row({
            sessionId: 'done',
            name: 'agent-done',
            timing: { settledMs: 1200, active: false, turns: 1 },
          }),
          row({
            sessionId: 'ghost',
            name: 'agent-ghost',
            diagnostic: { kind: 'unavailable', detail: 'no session log for this child' },
          }),
        ])}
        onRetry={onRetry}
      />,
    );
    const retries = [...view.container.querySelectorAll<HTMLButtonElement>('button')].filter(
      (button) => button.textContent === '重试',
    );
    expect(retries).toHaveLength(1);
    interact(() => retries[0]?.click());
    await waitFor(() => onRetry.mock.calls.length > 0);
    expect(onRetry).toHaveBeenCalledWith('done');
    view.unmount();
  });

  it('shows a failed prompt rather than swallowing it', async () => {
    const onPrompt = vi.fn(async () => {
      throw new Error('this child is one-shot');
    });
    const view = mount(
      <SubagentPanel
        tree={tree([row({ sessionId: 'live', name: 'agent-live', mode: 'continuable' })])}
        onPrompt={onPrompt}
      />,
    );
    const prompt = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '派工',
    );
    interact(() => prompt?.click());
    const textarea = view.container.querySelector<HTMLTextAreaElement>('.subagent-prompt-text');
    if (textarea === null) throw new Error('no prompt box');
    typeInto(textarea, 'go');
    interact(() =>
      view.container.querySelector<HTMLFormElement>('.subagent-prompt')?.requestSubmit(),
    );
    await waitFor(() => (view.container.textContent ?? '').includes('子代理操作失败'));
    expect(view.container.textContent).toContain('this child is one-shot');
    view.unmount();
  });
});