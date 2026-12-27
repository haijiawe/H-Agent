import { describe, expect, it, vi } from 'vitest';
import type { AgentApi } from '../../../api/core/client';
import type { InboxQueue, InboxReport } from '../../../api/control/inbox';
import { InboxPanel } from './InboxPanel';
import { interact, mount, typeInto, waitFor } from '../../../test/render';

function report(overrides: Partial<InboxReport> = {}): InboxReport {
  return {
    nextTurn: [
      { id: 'turn-1', text: '先把测试跑完', source: 'web', at: 1_700_000_000_000 },
    ],
    nextStep: [{ id: 'step-1', text: '停下手上的重构，先看这个报错' }],
    lastSeq: 42,
    paused: false,
    ...overrides,
  };
}

function fakeApi(overrides: Partial<AgentApi> = {}): AgentApi {
  return {
    inbox: vi.fn(async () => report()),
    cancelInbox: vi.fn(async (_id: string, messageId: string) => ({
      id: messageId,
      cancelled: true,
      seq: 43,
    })),
    moveInbox: vi.fn(
      async (_id: string, messageId: string, toIndex: number, _toQueue?: InboxQueue) => ({
        id: messageId,
        toIndex,
        seq: 44,
      }),
    ),
    pauseInbox: vi.fn(async (_id: string, paused: boolean) => ({
      paused,
      seq: 45,
    })),
    ...overrides,
  } as unknown as AgentApi;
}

describe('InboxPanel', () => {
  it('separates next-turn from next-step and keeps both hints visible', async () => {
    const view = mount(
      <InboxPanel api={fakeApi()} sessionId="s-1" onClose={() => {}} />,
    );

    await waitFor(() => view.container.querySelectorAll('.hs-inbox-row').length === 2);
    const text = view.container.textContent ?? '';
    expect(text).toContain('下一轮');
    expect(text).toContain('这一轮结束后');
    expect(text).toContain('下一步');
    expect(text).toContain('下一次模型调用前');
    expect(text).toContain('先把测试跑完');
    expect(text).toContain('来源 web');
    expect(text).toContain('停下手上的重构');
    expect(text).toContain('第 42 行');
    view.unmount();
  });

  it('cancels exactly one id and re-reads the log-backed queue', async () => {
    const inbox = vi
      .fn<AgentApi['inbox']>()
      .mockResolvedValueOnce(report())
      .mockResolvedValue(report({ nextTurn: [], nextStep: [] }));
    const cancelInbox = vi.fn(async (_id: string, messageId: string) => ({
      id: messageId,
      cancelled: true,
      seq: 43,
    }));
    const view = mount(
      <InboxPanel
        api={{ inbox, cancelInbox } as unknown as AgentApi}
        sessionId="s-1"
        onClose={() => {}}
      />,
    );

    await waitFor(() => view.container.querySelectorAll('.hs-inbox-row').length === 2);
    const first = view.container.querySelector<HTMLButtonElement>('.hs-inbox-cancel');
    if (first === null) throw new Error('missing cancel button');
    interact(() => first.click());

    await waitFor(() => cancelInbox.mock.calls.length === 1);
    expect(cancelInbox).toHaveBeenCalledWith('s-1', 'turn-1');
    await waitFor(() => view.container.textContent?.includes('没有待处理的消息') === true);
    expect(view.container.querySelectorAll('.hs-inbox-row').length).toBe(0);
    view.unmount();
  });

  it('keeps the server sentence when a cancel is refused', async () => {
    const api = fakeApi({
      cancelInbox: vi.fn(async () => {
        throw new Error('no such pending message');
      }),
    });
    const view = mount(<InboxPanel api={api} sessionId="s-1" onClose={() => {}} />);

    await waitFor(() => view.container.querySelectorAll('.hs-inbox-row').length === 2);
    const first = view.container.querySelector<HTMLButtonElement>('.hs-inbox-cancel');
    if (first === null) throw new Error('missing cancel button');
    interact(() => first.click());

    await waitFor(() => view.container.textContent?.includes('no such pending message') === true);
    expect(view.container.textContent).toContain('撤回');
    view.unmount();
  });

  it('moves one row by index and disables impossible directions', async () => {
    const inbox = vi
      .fn<AgentApi['inbox']>()
      .mockResolvedValue(
        report({
          nextTurn: [
            { id: 'turn-1', text: '第一条' },
            { id: 'turn-2', text: '第二条' },
          ],
          nextStep: [{ id: 'step-1', text: '下一步' }],
        }),
      );
    const moveInbox = vi.fn(async (_id: string, messageId: string, toIndex: number) => ({
      id: messageId,
      toIndex,
      seq: 50,
    }));
    const view = mount(
      <InboxPanel
        api={{ inbox, moveInbox } as unknown as AgentApi}
        sessionId="s-1"
        onClose={() => {}}
      />,
    );

    await waitFor(() => view.container.querySelectorAll('.hs-inbox-row').length === 3);
    const rows = view.container.querySelectorAll<HTMLLIElement>('.hs-inbox-row');
    const first = rows[0];
    if (first === undefined) throw new Error('missing first row');
    const downOnFirst = first.querySelector<HTMLButtonElement>('[aria-label="下移"]');
    const upOnFirst = first.querySelector<HTMLButtonElement>('[aria-label="上移"]');
    if (downOnFirst === null || upOnFirst === null) throw new Error('missing move buttons');
    expect(upOnFirst.disabled).toBe(true);
    interact(() => downOnFirst.click());

    await waitFor(() => moveInbox.mock.calls.length === 1);
    expect(moveInbox).toHaveBeenCalledWith('s-1', 'turn-1', 1);
    view.unmount();
  });

  it('moves a row to the end of the other queue in both directions', async () => {
    const inbox = vi.fn<AgentApi['inbox']>().mockResolvedValue(
      report({
        nextTurn: [
          { id: 'turn-1', text: '第一条' },
          { id: 'turn-2', text: '第二条' },
        ],
        nextStep: [{ id: 'step-1', text: '下一步' }],
      }),
    );
    const moveInbox = vi.fn(
      async (
        _id: string,
        messageId: string,
        toIndex: number,
        _toQueue?: InboxQueue,
      ) => ({
        id: messageId,
        toIndex,
        seq: 51,
      }),
    );
    const view = mount(
      <InboxPanel
        api={{ inbox, moveInbox } as unknown as AgentApi}
        sessionId="s-1"
        onClose={() => {}}
      />,
    );

    await waitFor(() => view.container.querySelectorAll('.hs-inbox-row').length === 3);
    const rows = Array.from(view.container.querySelectorAll<HTMLLIElement>('.hs-inbox-row'));
    const firstTurn = rows[0];
    if (firstTurn === undefined) throw new Error('missing first turn row');
    const toStep = Array.from(firstTurn.querySelectorAll('button')).find(
      (button) => button.textContent === '移到下一步',
    );
    if (toStep === undefined) throw new Error('missing move-to-next-step button');
    interact(() => toStep.click());
    await waitFor(() => moveInbox.mock.calls.length === 1);
    expect(moveInbox).toHaveBeenCalledWith('s-1', 'turn-1', 1, 'nextStep');

    await waitFor(
      () =>
        Array.from(view.container.querySelectorAll<HTMLButtonElement>('.hs-inbox-move')).some(
          (button) => button.textContent === '移到下一轮' && !button.disabled,
        ),
    );
    const stepRow = Array.from(view.container.querySelectorAll<HTMLLIElement>('.hs-inbox-row')).find(
      (row) => row.textContent?.includes('移到下一轮') === true,
    );
    if (stepRow === undefined) throw new Error('missing next-step row');
    const toTurn = Array.from(stepRow.querySelectorAll('button')).find(
      (button) => button.textContent === '移到下一轮',
    );
    if (toTurn === undefined) throw new Error('missing move-to-next-turn button');
    interact(() => toTurn.click());
    await waitFor(() => moveInbox.mock.calls.length === 2);
    expect(moveInbox).toHaveBeenLastCalledWith('s-1', 'step-1', 2, 'nextTurn');
    view.unmount();
  });

  it('pauses delivery without hiding the queued messages', async () => {
    const inbox = vi
      .fn<AgentApi['inbox']>()
      .mockResolvedValueOnce(report())
      .mockResolvedValue(report({ paused: true }));
    const pauseInbox = vi.fn(async (_id: string, paused: boolean) => ({
      paused,
      seq: 46,
    }));
    const view = mount(
      <InboxPanel
        api={{ inbox, pauseInbox } as unknown as AgentApi}
        sessionId="s-1"
        onClose={() => {}}
      />,
    );

    await waitFor(() => view.container.textContent?.includes('暂停投递') === true);
    const toggle = view.container.querySelector<HTMLButtonElement>('[data-testid="inbox-pause"]');
    if (toggle === null) throw new Error('missing pause button');
    interact(() => toggle.click());

    await waitFor(() => pauseInbox.mock.calls.length === 1);
    expect(pauseInbox).toHaveBeenCalledWith('s-1', true);
    await waitFor(() => view.container.textContent?.includes('队列已暂停') === true);
    expect(view.container.textContent).toContain('先把测试跑完');
    expect(view.container.textContent).toContain('恢复投递');
    view.unmount();
  });

  it('reloads at once when an inbox frame bumps refreshKey', async () => {
    const inbox = vi
      .fn<AgentApi['inbox']>()
      .mockResolvedValueOnce(report())
      .mockResolvedValue(
        report({
          nextTurn: [{ id: 'turn-2', text: '刚刚排队的消息', source: 'web', at: 2 }],
          nextStep: [],
        }),
      );
    const api = { inbox } as unknown as AgentApi;
    const view = mount(
      <InboxPanel api={api} sessionId="s-1" refreshKey={0} onClose={() => {}} />,
    );
    await waitFor(() => view.container.querySelectorAll('.hs-inbox-row').length === 2);
    expect(inbox).toHaveBeenCalledTimes(1);

    view.rerender(
      <InboxPanel api={api} sessionId="s-1" refreshKey={7} onClose={() => {}} />,
    );
    await waitFor(() => view.container.textContent?.includes('刚刚排队的消息') === true);
    expect(inbox).toHaveBeenCalledTimes(2);
    view.unmount();
  });

  it('saves an edited message, re-reads the fold and leaves edit mode', async () => {
    const inbox = vi
      .fn<AgentApi['inbox']>()
      .mockResolvedValueOnce(report())
      .mockResolvedValue(
        report({
          nextTurn: [
            { id: 'turn-1', text: '改好的内容', source: 'web', at: 1_700_000_000_000 },
          ],
          nextStep: [],
        }),
      );
    const editInbox = vi.fn(async (_id: string, messageId: string) => ({
      id: messageId,
      seq: 43,
    }));
    const view = mount(
      <InboxPanel
        api={{ inbox, editInbox } as unknown as AgentApi}
        sessionId="s-1"
        onClose={() => {}}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.hs-inbox-row').length === 2);
    const editButton = Array.from(view.container.querySelectorAll('button')).find(
      (button) => button.textContent === '编辑',
    );
    if (editButton === undefined) throw new Error('missing edit button');
    interact(() => editButton.click());
    const input = view.container.querySelector<HTMLInputElement>('.hs-inbox-edit');
    if (input === null) throw new Error('missing edit input');
    typeInto(input, '改好的内容');
    const save = Array.from(view.container.querySelectorAll('button')).find(
      (button) => button.textContent === '保存',
    );
    if (save === undefined) throw new Error('missing save button');
    interact(() => save.click());

    await waitFor(() => editInbox.mock.calls.length === 1);
    expect(editInbox).toHaveBeenCalledWith('s-1', 'turn-1', '改好的内容');
    await waitFor(() => view.container.querySelector('.hs-inbox-edit') === null);
    expect(view.container.textContent).toContain('改好的内容');
    view.unmount();
  });
});
