// The task bar has one job: put the facts a person needs before the transcript.
// These tests pin that order and the two bug-prone cases — no goal (the title
// must not vanish) and a running turn (the current step must name itself).
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Goal } from '../../api/delivery/goal';
import type { Plan } from '../../state/session/plan';
import { interact, mount } from '../../test/render';
import { TaskBar } from './TaskBar';

const goal: Goal = {
  id: 'g1',
  text: '把设置页的保存按钮接到真实接口',
  maxRounds: 6,
  rounds: 1,
  status: 'active',
  nextRound: 3,
};

const plan: Plan = {
  seq: 42,
  items: [
    { text: '读现有设置页的提交路径', status: 'completed' },
    { text: '把保存按钮接到 /api/settings', status: 'in_progress' },
    { text: '补一条保存失败的回归测试', status: 'pending' },
  ],
};

afterEach(() => {
  document.body.innerHTML = '';
});

describe('TaskBar', () => {
  it('prints the goal, the current step, plan progress, and this turn changes', () => {
    const onOpenPlan = vi.fn();
    const onOpenChanges = vi.fn();
    const mounted = mount(
      <TaskBar
        goal={goal}
        status="running"
        tone="busy"
        plan={plan}
        changedFiles={2}
        addedLines={12}
        removedLines={3}
        workspace="haijiawe-master"
        workspacePath="E:\\GitHub\\我的项目\\haijiawe-master"
        rightAvailable
        onOpenPlan={onOpenPlan}
        onOpenChanges={onOpenChanges}
      />,
    );

    expect(mounted.container.querySelector('.task-bar-title')?.textContent).toBe(goal.text);
    expect(mounted.container.querySelector('[data-testid="task-bar-state"]')?.textContent).toContain(
      '正在做：把保存按钮接到 /api/settings',
    );
    expect(mounted.container.textContent).toContain('1/3');
    expect(mounted.container.textContent).toContain('+12');
    expect(mounted.container.textContent).toContain('−3');

    // Facts are readouts; the one action slot follows from them. Here the
    // changes outrank the plan, so "查看改动" is the only button.
    expect(mounted.container.querySelectorAll('.task-bar-facts button')).toHaveLength(0);
    const action = mounted.container.querySelector<HTMLButtonElement>('.task-bar-action');
    expect(action?.textContent).toBe('查看改动');
    interact(() => action?.click());
    expect(onOpenChanges).toHaveBeenCalledTimes(1);
    expect(onOpenPlan).not.toHaveBeenCalled();

    mounted.unmount();
  });

  it('makes the plan the one action when there is a plan but no change to inspect', () => {
    const onOpenPlan = vi.fn();
    const mounted = mount(
      <TaskBar
        goal={goal}
        status="idle"
        tone="good"
        plan={plan}
        changedFiles={0}
        addedLines={0}
        removedLines={0}
        workspace="haijiawe-master"
        rightAvailable
        onOpenPlan={onOpenPlan}
      />,
    );

    expect(mounted.container.textContent).toContain('1/3');
    const action = mounted.container.querySelector<HTMLButtonElement>('.task-bar-action');
    expect(action?.textContent).toBe('打开计划');
    interact(() => action?.click());
    expect(onOpenPlan).toHaveBeenCalledTimes(1);

    mounted.unmount();
  });

  it('shows the workspace without a placeholder headline or a second dock toggle', () => {
    const mounted = mount(
      <TaskBar
        goal={null}
        status="idle"
        tone="good"
        plan={null}
        changedFiles={0}
        addedLines={0}
        removedLines={0}
        workspace="haijiawe-master"
        rightAvailable
        onOpenPlan={() => undefined}
      />,
    );

    expect(mounted.container.querySelector('.task-bar-workspace')?.textContent).toBe('haijiawe-master');
    expect(mounted.container.querySelector('.task-bar-title')).toBeNull();
    expect(mounted.container.querySelector('[data-testid="task-bar-state"]')).toBeNull();
    expect(mounted.container.querySelector('.task-bar-facts')).toBeNull();
    expect(mounted.container.querySelector('.task-bar-action')).toBeNull();

    mounted.unmount();
  });

  it('does not offer to open a plan the narrow layout cannot show', () => {
    const mounted = mount(
      <TaskBar
        goal={null}
        status="running"
        tone="busy"
        plan={plan}
        changedFiles={0}
        addedLines={0}
        removedLines={0}
        workspace=""
        rightAvailable={false}
        onOpenPlan={() => undefined}
      />,
    );

    // The plan itself stays visible in the transcript's PlanStrip; the task
    // bar prints it as a fact, not as a button whose click would reveal nothing.
    expect(mounted.container.querySelector('.task-bar-action')).toBeNull();
    expect(mounted.container.querySelectorAll('.task-bar-facts button')).toHaveLength(0);
    expect(mounted.container.textContent).toContain('1/3');
    mounted.unmount();
  });

  it('omits the bar when the session has no task or workspace to show', () => {
    const mounted = mount(
      <TaskBar
        goal={null}
        status="idle"
        tone="good"
        plan={null}
        changedFiles={0}
        addedLines={0}
        removedLines={0}
        workspace=""
        rightAvailable={false}
        onOpenPlan={() => undefined}
      />,
    );

    expect(mounted.container.querySelector('.task-bar')).toBeNull();
    mounted.unmount();
  });

  it('does not call a completed turn done while its own plan is unfinished', () => {
    const mounted = mount(
      <TaskBar
        goal={goal}
        status="idle"
        lastTurnReason="completed"
        tone="muted"
        plan={plan}
        changedFiles={1}
        addedLines={3}
        removedLines={1}
        workspace="haijiawe-master"
        rightAvailable
        onOpenPlan={() => undefined}
        onOpenChanges={() => undefined}
      />,
    );

    expect(mounted.container.querySelector('[data-testid="task-bar-state"]')?.textContent).toContain(
      '本轮结束，计划未完成',
    );
    // The change is still a fact, and it still outranks the plan as the one action.
    expect(mounted.container.querySelector('.task-bar-action')?.textContent).toBe('查看改动');
    mounted.unmount();
  });

  it('does not read a failed turn as ready to start', () => {
    // `turn/end` returns the stream to idle; the error row is the only fact
    // that says this idle is a failure, not an empty log.
    const mounted = mount(
      <TaskBar
        goal={goal}
        status="idle"
        lastTurnReason="error"
        tone="bad"
        plan={null}
        changedFiles={0}
        addedLines={0}
        removedLines={0}
        workspace="haijiawe-master"
        rightAvailable
        onOpenPlan={() => undefined}
      />,
    );

    expect(mounted.container.querySelector('[data-testid="task-bar-state"]')?.textContent).toContain(
      '上一轮失败',
    );
    expect(mounted.container.querySelector('[data-testid="task-bar-state"]')?.className).toContain(
      'task-bar-state-bad',
    );
    mounted.unmount();
  });

  it('says a stopped turn stopped, not that it is ready to start', () => {
    const mounted = mount(
      <TaskBar
        goal={goal}
        status="idle"
        lastTurnReason="cancelled"
        tone="muted"
        plan={null}
        changedFiles={0}
        addedLines={0}
        removedLines={0}
        workspace="haijiawe-master"
        rightAvailable
        onOpenPlan={() => undefined}
      />,
    );

    expect(mounted.container.querySelector('[data-testid="task-bar-state"]')?.textContent).toContain(
      '上一轮已停止',
    );
    mounted.unmount();
  });

  it('says a blocked turn was blocked rather than pretending it never ran', () => {
    const mounted = mount(
      <TaskBar
        goal={goal}
        status="idle"
        lastTurnReason="blocked"
        tone="muted"
        plan={null}
        changedFiles={0}
        addedLines={0}
        removedLines={0}
        workspace="haijiawe-master"
        rightAvailable
        onOpenPlan={() => undefined}
      />,
    );

    expect(mounted.container.querySelector('[data-testid="task-bar-state"]')?.textContent).toContain(
      '上一轮被阻止',
    );
    mounted.unmount();
  });
});
