import { describe, expect, it, vi } from 'vitest';
import type { AgentApi } from '../../api/core/client';
import type { SubagentRow } from '../../api/collaboration/subagents';
import { interact, mount, waitFor } from '../../test/render';
import { MorrowSubagentChat } from './MorrowSubagentChat';

function child(overrides: Partial<SubagentRow> = {}): SubagentRow {
  return {
    sessionId: 'child-a',
    name: 'agent-1',
    mode: 'one-shot',
    path: 'lead/agent-1',
    depth: 1,
    timing: { settledMs: 1200, active: false, turns: 1 },
    children: [],
    ...overrides,
  };
}

function event(seq: number, type: string, payload: unknown): Record<string, unknown> {
  return {
    v: 1,
    seq,
    id: `e${String(seq)}`,
    ts: 1_000 + seq,
    session: 'child-a',
    type,
    payload,
  };
}

function fakeApi(options: {
  batches: readonly unknown[][];
  promptSubagent?: (parent: string, child: string, text: string) => Promise<unknown>;
  interruptSubagent?: (parent: string, child: string) => Promise<unknown>;
}): {
  api: AgentApi;
  calls: Array<[string, number, number]>;
  promptCalls: Array<[string, string, string]>;
  interruptCalls: Array<[string, string]>;
} {
  const calls: Array<[string, number, number]> = [];
  const promptCalls: Array<[string, string, string]> = [];
  const interruptCalls: Array<[string, string]> = [];
  const events = vi.fn(async (id: string, after: number, limit: number) => {
    calls.push([id, after, limit]);
    const batch = options.batches[Math.min(calls.length - 1, options.batches.length - 1)] ?? [];
    const rows = batch.filter(
      (row) => typeof row === 'object' && row !== null && Number((row as { seq?: unknown }).seq) > after,
    );
    const last = rows.reduce<number>(
      (highest, row) => Math.max(highest, Number((row as { seq?: unknown }).seq) || 0),
      after,
    );
    return {
      sessionId: id,
      from: rows.length === 0 ? 0 : after + 1,
      to: last,
      lastSeq: Math.max(after, last),
      events: rows,
      nextAfter: last,
    };
  });
  const promptSubagent = vi.fn(async (parent: string, childId: string, text: string) => {
    promptCalls.push([parent, childId, text]);
    if (options.promptSubagent === undefined) return { accepted: true };
    return options.promptSubagent(parent, childId, text);
  });
  const interruptSubagent = vi.fn(async (parent: string, childId: string) => {
    interruptCalls.push([parent, childId]);
    if (options.interruptSubagent === undefined) return { accepted: true };
    return options.interruptSubagent(parent, childId);
  });
  return {
    api: { events, promptSubagent, interruptSubagent } as unknown as AgentApi,
    calls,
    promptCalls,
    interruptCalls,
  };
}

describe('MorrowSubagentChat', () => {
  it('shows a one-shot child log read-only and returns to the parent chat', async () => {
    const { api } = fakeApi({
      batches: [
        [
          event(1, 'user/message', { text: '请检查 README' }),
          event(2, 'assistant/message', { text: 'README 已读完，没有问题。' }),
        ],
      ],
    });
    const onBack = vi.fn();
    const view = mount(
      <MorrowSubagentChat parentSessionId="parent-1" child={child()} onBack={onBack} api={api} />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('请检查 README'));
    expect(view.container.textContent).toContain('README 已读完，没有问题。');
    expect(view.container.querySelector('[data-testid="board-subagent-view"]')).not.toBeNull();
    expect(view.container.querySelector('.bd-subagent-path')?.textContent).toBe('lead/agent-1');
    expect(view.container.querySelector('.bd-subagent-input')).toBeNull();
    expect(view.container.textContent).toContain('一次性子代理');
    expect(view.container.textContent).toContain('对话只读');
    expect(view.container.textContent).toContain('可继续');

    const back = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (node) => node.textContent === '返回父代理',
    );
    interact(() => back?.click());
    expect(onBack).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('lets a continuable child receive another instruction and shows the new turn', async () => {
    const { api, calls, promptCalls } = fakeApi({
      batches: [
        [
          event(1, 'turn/start', { turn: 1 }),
          event(2, 'user/message', { text: '先做第一步' }),
          event(3, 'assistant/message', { text: '第一步完成' }),
          event(4, 'turn/end', { turn: 1 }),
        ],
        [
          event(1, 'turn/start', { turn: 1 }),
          event(2, 'user/message', { text: '先做第一步' }),
          event(3, 'assistant/message', { text: '第一步完成' }),
          event(4, 'turn/end', { turn: 1 }),
          event(5, 'turn/start', { turn: 2 }),
          event(6, 'user/message', { text: '再做第二步' }),
          event(7, 'assistant/message', { text: '第二步也完成了' }),
          event(8, 'turn/end', { turn: 2 }),
        ],
      ],
    });
    const view = mount(
      <MorrowSubagentChat
        parentSessionId="parent-1"
        child={child({ mode: 'continuable', timing: { settledMs: 800, active: false, turns: 1 } })}
        onBack={() => undefined}
        api={api}
      />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('第一步完成'));

    const input = view.container.querySelector<HTMLTextAreaElement>('.bd-subagent-input');
    expect(input).not.toBeNull();
    const form = view.container.querySelector<HTMLFormElement>('.bd-subagent-composer');
    const send = form?.querySelector<HTMLButtonElement>('button[type="submit"]');
    expect(send?.disabled).toBe(true);

    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(
        HTMLTextAreaElement.prototype,
        'value',
      )?.set;
      setter?.call(input, '再做第二步');
      input?.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await waitFor(() => send?.disabled === false);
    interact(() => send?.click());

    await waitFor(() => (view.container.textContent ?? '').includes('第二步也完成了'));
    expect(promptCalls).toEqual([['parent-1', 'child-a', '再做第二步']]);
    expect(calls[0]?.[0]).toBe('child-a');
    expect(view.container.querySelector<HTMLTextAreaElement>('.bd-subagent-input')?.value).toBe('');
    await waitFor(() => view.container.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled === true);
    view.unmount();
  });

  it('shows the receipt the child submitted, conclusion first', async () => {
    const { api } = fakeApi({
      batches: [
        [
          event(1, 'user/message', { text: '核对间距' }),
          event(2, 'tool/call', {
            tool: 'structured_output',
            callId: 'c1',
            args: {
              answer: '间距已统一，只剩一处 6px 偏差。',
              evidence: [{ file: 'web/src/morrow/shell/morrow-board.css', line: 1300, note: '.bd-team-copy' }],
              tried: ['读了三个面板的 CSS'],
              open: ['窄屏 1366 下仍偏挤'],
              next: '把窄屏断点交给下一轮',
            },
          }),
          event(3, 'tool/result', { tool: 'structured_output', callId: 'c1', ok: true }),
          event(4, 'assistant/message', { text: '完成了。' }),
        ],
      ],
    });
    const view = mount(
      <MorrowSubagentChat parentSessionId="parent-1" child={child()} onBack={() => undefined} api={api} />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('间距已统一'));

    const card = view.container.querySelector('.bd-subagent-receipt');
    expect(card).not.toBeNull();
    expect(card?.textContent).toContain('交接回执');
    expect(card?.textContent).toContain('间距已统一，只剩一处 6px 偏差。');
    expect(card?.querySelector('.bd-receipt-next')?.textContent).toContain('把窄屏断点交给下一轮');
    expect(card?.querySelector('.bd-receipt-col code')?.textContent).toBe(
      'web/src/morrow/shell/morrow-board.css:1300',
    );
    expect(card?.textContent).toContain('读了三个面板的 CSS');
    expect(card?.textContent).toContain('窄屏 1366 下仍偏挤');
    view.unmount();
  });

  it('stops a running child from the board header and says a stop was requested', async () => {
    const { api, interruptCalls } = fakeApi({
      batches: [
        [
          event(1, 'turn/start', { turn: 1 }),
          event(2, 'user/message', { text: '慢慢做，别急' }),
        ],
      ],
    });
    const view = mount(
      <MorrowSubagentChat
        parentSessionId="parent-1"
        child={child({ mode: 'continuable', timing: { settledMs: 0, active: true, turns: 1 } })}
        onBack={() => undefined}
        api={api}
      />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('慢慢做，别急'));
    const stop = view.container.querySelector<HTMLButtonElement>('[data-testid="board-subagent-stop"]');
    expect(stop).not.toBeNull();
    expect(stop?.textContent).toBe('停止');
    interact(() => stop?.click());
    await waitFor(() => interruptCalls.length === 1);
    expect(interruptCalls).toEqual([['parent-1', 'child-a']]);
    await waitFor(() => (view.container.textContent ?? '').includes('已请求停止 agent-1'));
    view.unmount();
  });

  it('shows why a stop request was refused', async () => {
    const { api } = fakeApi({
      batches: [
        [
          event(1, 'turn/start', { turn: 1 }),
          event(2, 'user/message', { text: '跑着呢' }),
        ],
      ],
      interruptSubagent: async () => {
        throw new Error('409 child already finished');
      },
    });
    const view = mount(
      <MorrowSubagentChat
        parentSessionId="parent-1"
        child={child({ mode: 'continuable', timing: { settledMs: 0, active: true, turns: 1 } })}
        onBack={() => undefined}
        api={api}
      />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('跑着呢'));
    const stop = view.container.querySelector<HTMLButtonElement>('[data-testid="board-subagent-stop"]');
    interact(() => stop?.click());
    await waitFor(() => (view.container.textContent ?? '').includes('停止失败：409 child already finished'));
    view.unmount();
  });

  it('falls back to the receipt the tree already carried', async () => {
    const { api } = fakeApi({ batches: [[]] });
    const view = mount(
      <MorrowSubagentChat
        parentSessionId="parent-1"
        child={child({ receipt: { answer: '上一轮就交过了', tried: ['a'] } })}
        onBack={() => undefined}
        api={api}
      />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('上一轮就交过了'));
    expect(view.container.querySelector('.bd-subagent-receipt')?.textContent).toContain('试过');
    view.unmount();
  });

  it('surfaces a refused follow-up without clearing what the reader typed', async () => {
    const { api } = fakeApi({
      batches: [[event(1, 'assistant/message', { text: '完成' })]],
      promptSubagent: async () => {
        throw new Error('409 child is one-shot');
      },
    });
    const view = mount(
      <MorrowSubagentChat
        parentSessionId="parent-1"
        child={child({ mode: 'continuable' })}
        onBack={() => undefined}
        api={api}
      />,
    );
    await waitFor(() => (view.container.textContent ?? '').includes('完成'));
    const input = view.container.querySelector<HTMLTextAreaElement>('.bd-subagent-input');
    const form = view.container.querySelector<HTMLFormElement>('.bd-subagent-composer');
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(
        HTMLTextAreaElement.prototype,
        'value',
      )?.set;
      setter?.call(input, '继续');
      input?.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await waitFor(() => form?.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled === false);
    interact(() => form?.querySelector<HTMLButtonElement>('button[type="submit"]')?.click());
    await waitFor(() => (view.container.textContent ?? '').includes('409 child is one-shot'));
    expect(view.container.querySelector<HTMLTextAreaElement>('.bd-subagent-input')?.value).toBe('继续');
    view.unmount();
  });
});