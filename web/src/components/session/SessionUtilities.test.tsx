// The production adapter's one non-trivial job: `GET /api/schedules` returns a
// registry report, while the panel takes flat rows plus registry diagnostics.
// This test pins that split and the scrim's close callback.
import { describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import type { HaijiaweApi } from '../../api/core/client';
import type { ScheduleReport } from '../../api/delivery/schedules';
import { SessionUtilities } from './SessionUtilities';
import { interact, mount, typeInto, waitFor } from '../../test/render';

// The production CSS is not injected into jsdom (Vitest stubs CSS imports),
// so the breakpoint guard reads the source the same way `firstScreen.test.ts`
// reads TSX. The path is relative to `web/`, which is where `npm test` runs.
const utilitiesCss = readFileSync('src/styles/panels/session-utilities.css', 'utf8');

function report(): ScheduleReport {
  return {
    tasks: [
      {
        id: 'a1c',
        rule: 'FREQ=DAILY',
        prompt: '整理收件箱',
        nextMs: null,
        lastRunMs: null,
        runs: 2,
        createdMs: 1,
        startMs: 1,
        paused: false,
        runRequestedMs: null,
        sandbox: 'workspace-write',
      },
    ],
    path: '/data/schedules.json',
    diagnostics: ['line 3 has no prompt'],
  };
}

function fakeApi(): HaijiaweApi {
  return {
    schedules: async () => report(),
  } as unknown as HaijiaweApi;
}

describe('SessionUtilities', () => {
  it('keeps the panel track visible below the Morrow canvas breakpoint', () => {
    // The preview shell hides its 360px right canvas under 1280px. The
    // production drawer is the whole overlay, so inheriting that rule would
    // leave only a black panel. The stronger `.morrow-root.hs-utility` rule is
    // the fix; this guard makes the dependency visible before a browser run.
    expect(utilitiesCss).toMatch(
      /\.morrow-root\.hs-utility \.mo-canvas-track\s*\{[^}]*display:\s*flex;/s,
    );
  });

  it('maps a schedule report to rows and shows registry diagnostics once', async () => {
    const onClose = vi.fn();
    const view = mount(
      <SessionUtilities
        api={fakeApi()}
        sessionId="s-1"
        workspace="/work"
        panel="schedules"
        goal={null}
        onGoalChanged={() => {}}
        onClose={onClose}
      />,
    );

    await waitFor(() => view.container.querySelectorAll('.mo-sched').length === 1);
    expect(view.container.textContent ?? '').toContain('FREQ=DAILY');
    expect(view.container.textContent ?? '').toContain('line 3 has no prompt');
    expect(view.container.querySelectorAll('.mo-sched-registry-note').length).toBe(1);

    interact(() => {
      const scrim = view.container.querySelector<HTMLButtonElement>('.hs-utility-scrim');
      if (scrim === null) throw new Error('missing scrim');
      scrim.click();
    });
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('creates and deletes a task through the production controls', async () => {
    const addSchedule = vi.fn(async () => ({
      ...report(),
      tasks: [{ ...report().tasks[0], id: 'b2c', prompt: '新的提醒' }],
    }));
    const removeSchedule = vi.fn(async (_id: string) => ({ ...report(), tasks: [] }));
    const api = {
      schedules: async () => report(),
      addSchedule,
      removeSchedule,
    } as unknown as HaijiaweApi;
    const view = mount(
      <SessionUtilities
        api={api}
        sessionId="s-1"
        workspace="/work"
        panel="schedules"
        goal={null}
        onGoalChanged={() => {}}
        onClose={() => {}}
      />,
    );

    await waitFor(() => view.container.querySelectorAll('.mo-sched').length === 1);
    const create = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '新建任务',
    );
    if (create === undefined) throw new Error('missing create button');
    interact(() => create.click());

    const prompt = view.container.querySelector<HTMLInputElement>(
      'input[placeholder="到点时要 agent 做什么"]',
    );
    if (prompt === null) throw new Error('missing prompt input');
    typeInto(prompt, '新的提醒');
    const submit = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '创建',
    );
    if (submit === undefined) throw new Error('missing submit button');
    interact(() => submit.click());

    await waitFor(() => addSchedule.mock.calls.length === 1);
    expect(addSchedule).toHaveBeenCalledWith({
      rule: 'FREQ=DAILY;BYHOUR=9;BYMINUTE=0',
      prompt: '新的提醒',
      target: 's-1',
    });
    expect(view.container.textContent).toContain('新的提醒');

    const remove = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '删除',
    );
    if (remove === undefined) throw new Error('missing remove button');
    interact(() => remove.click());
    await waitFor(() => removeSchedule.mock.calls.length === 1);
    expect(removeSchedule).toHaveBeenCalledWith('b2c');
    expect(view.container.textContent).toContain('还没有定时任务');
    view.unmount();
  });

  it('edits a task and toggles pause through PATCH', async () => {
    const updateSchedule = vi.fn(async (_id: string, patch: { paused?: boolean; prompt?: string }) => ({
      ...report(),
      tasks: [
        {
          ...report().tasks[0],
          prompt: patch.prompt ?? report().tasks[0]?.prompt ?? '',
          paused: patch.paused ?? false,
        },
      ],
    }));
    const api = {
      schedules: async () => report(),
      addSchedule: vi.fn(),
      updateSchedule,
      runSchedule: vi.fn(async () => ({
        ...report(),
        tasks: [{ ...report().tasks[0], runRequestedMs: 99 }],
      })),
      removeSchedule: vi.fn(),
    } as unknown as HaijiaweApi;
    const view = mount(
      <SessionUtilities
        api={api}
        sessionId="s-1"
        workspace="/work"
        panel="schedules"
        goal={null}
        onGoalChanged={() => {}}
        onClose={() => {}}
      />,
    );

    await waitFor(() => view.container.querySelectorAll('.mo-sched').length === 1);
    const edit = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '编辑',
    );
    if (edit === undefined) throw new Error('missing edit button');
    interact(() => edit.click());

    const prompt = view.container.querySelector<HTMLInputElement>(
      'input[placeholder="到点时要 agent 做什么"]',
    );
    if (prompt === null) throw new Error('missing prompt input');
    typeInto(prompt, '整理两遍收件箱');
    const save = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '保存',
    );
    if (save === undefined) throw new Error('missing save button');
    interact(() => save.click());
    await waitFor(() => updateSchedule.mock.calls.length === 1);
    expect(updateSchedule).toHaveBeenCalledWith('a1c', {
      rule: 'FREQ=DAILY',
      prompt: '整理两遍收件箱',
    });
    expect(view.container.textContent).toContain('整理两遍收件箱');

    const pause = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '暂停',
    );
    if (pause === undefined) throw new Error('missing pause button');
    interact(() => pause.click());
    await waitFor(() => updateSchedule.mock.calls.length === 2);
    expect(updateSchedule).toHaveBeenLastCalledWith('a1c', { paused: true });

    const run = [...view.container.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '立即运行',
    );
    if (run === undefined) throw new Error('missing run button');
    interact(() => run.click());
    await waitFor(() => view.container.textContent?.includes('下一次 tick') === true);
    expect(view.container.textContent).toContain('已排队');
    view.unmount();
  });
});
