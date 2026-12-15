import { describe, expect, it, vi } from 'vitest';
import type { HaijiaweApi } from '../../api/core/client';
import type { Goal } from '../../api/delivery/goal';
import { GoalPanel } from './GoalPanel';
import { interact, mount, typeInto, waitFor } from '../../test/render';

function goal(overrides: Partial<Goal> = {}): Goal {
  return {
    id: 'g1',
    text: 'ship the write route',
    maxRounds: 10,
    rounds: 0,
    status: 'active',
    nextRound: 2,
    ...overrides,
  };
}

function fakeApi(overrides: Partial<HaijiaweApi> = {}): HaijiaweApi {
  return {
    startGoal: vi.fn(async () => goal()),
    endGoal: vi.fn(async () => goal({ status: 'complete' })),
    ...overrides,
  } as unknown as HaijiaweApi;
}

describe('GoalPanel', () => {
  it('records a goal and tells the parent, without claiming a turn started', async () => {
    const onChanged = vi.fn();
    const api = fakeApi();
    const view = mount(
      <GoalPanel
        api={api}
        sessionId="s-1"
        goal={null}
        onChanged={onChanged}
        onClose={() => {}}
      />,
    );

    expect(view.container.textContent).toContain('这个会话还没有目标');
    expect(view.container.textContent).toContain('发消息或由 CLI');
    const textarea = view.container.querySelector<HTMLTextAreaElement>('textarea');
    if (textarea === null) throw new Error('missing goal textarea');
    typeInto(textarea, '  finish P1  ');
    const buttons = [...view.container.querySelectorAll<HTMLButtonElement>('button')];
    const record = buttons.find((button) => button.textContent === '记录目标');
    if (record === undefined) throw new Error('missing record button');
    interact(() => record.click());

    await waitFor(() => onChanged.mock.calls.length === 1);
    expect(api.startGoal).toHaveBeenCalledWith('s-1', 'finish P1', 10);
    expect(onChanged).toHaveBeenCalledWith(goal());
    expect(view.container.textContent).toContain('进行中');
    expect(view.container.textContent).toContain('第 1 / 10 轮');
    view.unmount();
  });

  it('ends an active goal with the operator reason and a note', async () => {
    const onChanged = vi.fn();
    const api = fakeApi({
      endGoal: vi.fn(async () => goal({ status: 'blocked', nextRound: undefined })),
    });
    const view = mount(
      <GoalPanel
        api={api}
        sessionId="s-1"
        goal={goal()}
        onChanged={onChanged}
        onClose={() => {}}
      />,
    );

    const note = view.container.querySelector<HTMLInputElement>('input');
    if (note === null) throw new Error('missing note input');
    typeInto(note, 'waiting on a token');
    const blocked = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '标记受阻',
    );
    if (blocked === undefined) throw new Error('missing blocked button');
    interact(() => blocked.click());

    await waitFor(() => onChanged.mock.calls.length === 1);
    expect(api.endGoal).toHaveBeenCalledWith('s-1', 'blocked', 'waiting on a token');
    expect(onChanged).toHaveBeenCalledWith(
      goal({ status: 'blocked', nextRound: undefined }),
    );
    expect(view.container.textContent).toContain('受阻');
    view.unmount();
  });

  it('keeps the server sentence when a write is refused', async () => {
    const api = fakeApi({
      startGoal: vi.fn(async () => {
        throw new Error('this session already pursues an active goal');
      }),
    });
    const view = mount(
      <GoalPanel
        api={api}
        sessionId="s-1"
        goal={null}
        onChanged={() => {}}
        onClose={() => {}}
      />,
    );
    const textarea = view.container.querySelector<HTMLTextAreaElement>('textarea');
    if (textarea === null) throw new Error('missing textarea');
    typeInto(textarea, 'another');
    const record = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '记录目标',
    );
    if (record === undefined) throw new Error('missing record button');
    interact(() => record.click());

    await waitFor(() => view.container.querySelector('.goal-error') !== null);
    expect(view.container.textContent).toContain('already pursues an active goal');
    view.unmount();
  });
});
