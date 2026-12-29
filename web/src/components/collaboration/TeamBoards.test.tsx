// The board view, tested through its rendered output: the list has to answer
// "did my team work" before anything is clicked, and the one state the API
// cannot decide (`ok: null`) must not be rounded to success or failure.
import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../api/core/client';
import type { TeamEnqueueRequest } from '../../api/control/control';
import { TeamBoards } from './TeamBoards';
import { interact, mount, typeInto, waitFor } from '../../test/render';

const BOARD = 'demo-20261120-000000';

function baseBoard(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    board: BOARD,
    team: 'demo',
    parallel: null,
    createdAt: '2026-11-20T00:00:00Z',
    tasks: [
      { id: 't1', subject: 'do a thing', status: 'completed', owner: 'alpha' },
      { id: 't2', subject: 'do another', status: 'in_progress', owner: null },
      { id: 't3', subject: 'do a third', status: 'pending', owner: 'beta' },
    ],
    workers: [
      { name: 'alpha', ok: true, note: '1 turn(s)', events: 2 },
      { name: 'beta', ok: false, note: 'tool failed', events: 2 },
      { name: 'gamma', ok: null, note: '', events: 1 },
    ],
    ...overrides,
  };
}

async function renderLoad(load: () => Promise<unknown>) {
  const view = mount(<TeamBoards load={load} />);
  await waitFor(() => !(view.container.textContent ?? '').includes('正在读取团队任务板…'));
  return view;
}

function text(container: HTMLElement): string {
  return container.textContent ?? '';
}

/** The one toggle button of a single-board payload. */
function toggle(view: { container: HTMLElement }): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>('.team-board-toggle');
  if (found === null) throw new Error('no .team-board-toggle rendered');
  return found;
}

describe('TeamBoards', () => {
  it('answers "did my team work" from the list, before any click', async () => {
    const view = await renderLoad(() => Promise.resolve({ boards: [baseBoard()] }));
    const rendered = text(view.container);

    expect(rendered).toContain('demo');
    expect(rendered).toContain(BOARD);
    expect(rendered).toContain('2026-11-20T00:00:00Z');
    // Task counts by status, worker counts by the three states: all on the row.
    expect(view.container.querySelector('.team-board-tasks')?.textContent).toContain(
      'pending 1 · in_progress 1 · completed 1',
    );
    expect(view.container.querySelector('.team-board-workers')?.textContent).toContain(
      '已完成 1 · 失败 1 · 未知 1',
    );
    // Nothing is expanded until it is asked for.
    expect(view.container.querySelector('.team-board-detail')).toBeNull();
    view.unmount();
  });

  it('renders a finished worker as finished', async () => {
    const view = await renderLoad(() =>
      Promise.resolve({
        boards: [baseBoard({ workers: [{ name: 'alpha', ok: true, note: '1 turn(s)', events: 2 }] })],
      }),
    );
    interact(() => toggle(view).click());
    const pill = view.container.querySelector('.team-worker-state');
    expect(pill?.className).toContain('team-worker-state-finished');
    expect(pill?.textContent).toBe('已完成');
    // The other two states are rendered as zero counts, not as absent.
    expect(view.container.querySelector('.team-worker-count-failed')?.textContent).toBe(
      '失败 0',
    );
    expect(view.container.querySelector('.team-worker-count-unknown')?.textContent).toBe(
      '未知 0',
    );
    view.unmount();
  });

  it('renders a failed worker as failed', async () => {
    const view = await renderLoad(() =>
      Promise.resolve({
        boards: [baseBoard({ workers: [{ name: 'beta', ok: false, note: 'tool failed', events: 2 }] })],
      }),
    );
    interact(() => toggle(view).click());
    const pill = view.container.querySelector('.team-worker-state');
    expect(pill?.className).toContain('team-worker-state-failed');
    expect(pill?.textContent).toBe('失败');
    expect(view.container.querySelector('.team-worker-state-finished')).toBeNull();
    expect(view.container.querySelector('.team-worker-count-finished')?.textContent).toBe(
      '已完成 0',
    );
    view.unmount();
  });

  it('renders ok: null as its own unknown state, neither success nor failure', async () => {
    const view = await renderLoad(() =>
      Promise.resolve({
        boards: [baseBoard({ workers: [{ name: 'gamma', ok: null, note: '', events: 1 }] })],
      }),
    );
    // Before expanding: the count row already refuses to call it either verdict.
    expect(view.container.querySelector('.team-worker-count-unknown')?.textContent).toBe(
      '未知 1',
    );
    expect(view.container.querySelector('.team-worker-count-finished')?.textContent).toBe(
      '已完成 0',
    );
    expect(view.container.querySelector('.team-worker-count-failed')?.textContent).toBe('失败 0');

    interact(() => toggle(view).click());
    const pill = view.container.querySelector('.team-worker-state');
    expect(pill?.className).toContain('team-worker-state-unknown');
    expect(pill?.className).not.toContain('team-worker-state-finished');
    expect(pill?.className).not.toContain('team-worker-state-failed');
    expect(pill?.textContent).toBe('未知');
    // And it says what evidence is missing instead of leaving the reader to guess.
    expect(text(view.container)).toContain('未写入 worker/end 行');
    view.unmount();
  });

  it('says no team has run here when the board list is empty, and calls it not an error', async () => {
    const view = await renderLoad(() => Promise.resolve({ boards: [] }));
    const rendered = text(view.container);
    expect(rendered).toContain('还没有团队运行过');
    expect(rendered).toContain('这不是故障');
    expect(view.container.querySelector('.teams-empty')).not.toBeNull();
    expect(view.container.querySelector('.team-board')).toBeNull();
    // An empty list is not the failed-read state.
    expect(view.container.querySelector('.banner-error')).toBeNull();
    view.unmount();
  });

  it('says a board with no tasks has no tasks, without inventing progress', async () => {
    const view = await renderLoad(() =>
      Promise.resolve({
        boards: [baseBoard({ tasks: [], workers: [{ name: 'alpha', ok: true, note: '', events: 2 }] })],
      }),
    );
    const rendered = text(view.container);
    expect(rendered).toContain('这块任务板上没有任务');
    expect(view.container.querySelector('.team-board-tasks-empty')).not.toBeNull();
    // No percentage, no bar, no denominator this build could not know.
    expect(rendered).not.toContain('%');
    expect(view.container.querySelector('.banner-error')).toBeNull();
    expect(view.container.querySelector('.team-board')).not.toBeNull();
    view.unmount();
  });

  it('shows the error code and points at the CLI when the read fails', async () => {
    const view = await renderLoad(() =>
      Promise.reject(new ApiError('log_read_failed', 'teams directory is unreadable', 500)),
    );
    const rendered = text(view.container);
    expect(rendered).toContain('log_read_failed');
    expect(rendered).toContain('h-agent team list');
    expect(view.container.querySelector('.banner-error')?.getAttribute('role')).toBe('alert');
    // A failed read shows no boards at all: none of them is claimed to be current.
    expect(view.container.querySelector('.team-board')).toBeNull();
    view.unmount();
  });

  it('renders a malformed answer as an empty list instead of crashing', async () => {
    for (const body of [null, 'not json', 42, { boards: [{ team: 'nameless' }] }, {}]) {
      const view = await renderLoad(() => Promise.resolve(body));
      expect(view.container.querySelector('.team-board')).toBeNull();
      expect(text(view.container)).toContain('还没有团队运行过');
      expect(view.container.querySelector('.banner-error')).toBeNull();
      view.unmount();
    }
  });

  it('renders a board that has no workers key at all', async () => {
    const view = await renderLoad(() =>
      Promise.resolve({
        boards: [{ board: 'half-20261120-000001', team: 'half', createdAt: '2026-11-20T00:00:01Z', tasks: [] }],
      }),
    );
    expect(view.container.querySelector('.team-board')).not.toBeNull();
    expect(view.container.querySelector('.team-board-workers')?.textContent).toContain(
      '已完成 0 · 失败 0 · 未知 0',
    );
    interact(() => toggle(view).click());
    expect(text(view.container)).toContain('没有可显示的工作者记录');
    view.unmount();
  });

  it('expands a board from a button with an accessible name and a real control target', async () => {
    const view = await renderLoad(() => Promise.resolve({ boards: [baseBoard()] }));
    // A list a keyboard can move through: one focusable control per board.
    expect(view.container.querySelector('ul.teams-list')).not.toBeNull();
    expect(view.container.querySelectorAll('ul.teams-list > li.team-board')).toHaveLength(1);

    const button = toggle(view);
    expect(button.tagName).toBe('BUTTON');
    expect(button.getAttribute('aria-expanded')).toBe('false');
    expect(button.getAttribute('aria-label')).toBe(`显示 ${BOARD} 的详情`);
    const controls = button.getAttribute('aria-controls');
    expect(controls).not.toBeNull();
    expect(document.getElementById(controls ?? '')).toBeNull();

    interact(() => button.click());
    expect(button.getAttribute('aria-expanded')).toBe('true');
    expect(button.getAttribute('aria-label')).toBe(`隐藏 ${BOARD} 的详情`);
    const detail = document.getElementById(controls ?? '');
    expect(detail).not.toBeNull();
    // The detail is the data already in hand: three tasks and three workers.
    expect(detail?.querySelectorAll('tbody tr')).toHaveLength(6);

    interact(() => button.click());
    expect(button.getAttribute('aria-expanded')).toBe('false');
    expect(view.container.querySelector('.team-board-detail')).toBeNull();
    view.unmount();
  });

  it('keeps the order the server sent instead of re-sorting', async () => {
    const view = await renderLoad(() =>
      Promise.resolve({
        boards: [
          // Deliberately oldest first: the component must not re-order what it
          // was handed, because the server defines "newest first".
          { board: 'old-20261119-000000', team: 'old', createdAt: '2026-11-19T00:00:00Z', tasks: [], workers: [] },
          { board: 'new-20261120-000000', team: 'new', createdAt: '2026-11-20T00:00:00Z', tasks: [], workers: [] },
        ],
      }),
    );
    const ids = Array.from(view.container.querySelectorAll('.team-board-id')).map(
      (element) => element.textContent,
    );
    expect(ids).toEqual(['old-20261119-000000', 'new-20261120-000000']);
    view.unmount();
  });

  it('renders parallelism as unknown rather than a number nothing recorded', async () => {
    const view = await renderLoad(() => Promise.resolve({ boards: [baseBoard()] }));
    const parallel = view.container.querySelector('.team-board-parallel');
    expect(parallel?.textContent).toBe('未知');
    expect(parallel?.className).toContain('team-board-parallel-unknown');
    expect(text(view.container)).not.toContain('parallelism 0');
    view.unmount();
  });

  it('shows a diagnostics badge on the row and the strings only when expanded', async () => {
    const view = await renderLoad(() =>
      Promise.resolve({
        boards: [
          baseBoard({
            diagnostics: ['workers/alpha.jsonl has no worker/end line: the worker had not finished'],
          }),
        ],
      }),
    );
    const badge = view.container.querySelector('.team-board-diagnostic-badge');
    expect(badge).not.toBeNull();
    expect(badge?.textContent).toContain('1 条诊断');
    // Collapsed, the human strings are not spammed into the list.
    expect(text(view.container)).not.toContain('had not finished');
    interact(() => toggle(view).click());
    expect(text(view.container)).toContain('had not finished');
    view.unmount();
  });

  it('dispatches a team only when the form is wired, and names the board it got', async () => {
    const dispatch = vi.fn(async (team: string, maxParallel?: number) => ({
      team,
      board: `${team}-20261203-120000`,
      pid: 7,
      log: '',
      maxParallel,
    }));
    const view = await renderLoad(() => Promise.resolve({ boards: [] }));
    expect(view.container.querySelector('.teams-dispatch')).toBeNull();
    view.rerender(
      <TeamBoards
        load={() => Promise.resolve({ boards: [] })}
        dispatch={dispatch}
      />,
    );
    await waitFor(() => view.container.querySelector('.teams-dispatch') !== null);
    const team = view.container.querySelector<HTMLInputElement>('.teams-dispatch-team');
    const parallel = view.container.querySelector<HTMLInputElement>('.teams-dispatch-parallel');
    if (team === null || parallel === null) throw new Error('no dispatch inputs');
    typeInto(team, 'reviewers');
    typeInto(parallel, '3');
    interact(() =>
      view.container.querySelector<HTMLFormElement>('.teams-dispatch')?.requestSubmit(),
    );
    await waitFor(() => dispatch.mock.calls.length > 0);
    expect(dispatch).toHaveBeenCalledWith('reviewers', 3);
    await waitFor(() => text(view.container).includes('已派工'));
    expect(text(view.container)).toContain('reviewers-20261203-120000');
    view.unmount();
  });

  it('stops the board it was asked to stop and reports what happened', async () => {
    const stop = vi.fn(async (board: string) => ({ board, stopped: true, requested: true }));
    const view = await renderLoad(() => Promise.resolve({ boards: [baseBoard()] }));
    expect(view.container.querySelector('.team-board-stop')).toBeNull();
    view.rerender(
      <TeamBoards load={() => Promise.resolve({ boards: [baseBoard()] })} stop={stop} />,
    );
    await waitFor(() => view.container.querySelector('.team-board-stop') !== null);
    const button = view.container.querySelector<HTMLButtonElement>('.team-board-stop');
    interact(() => button?.click());
    await waitFor(() => stop.mock.calls.length > 0);
    expect(stop).toHaveBeenCalledWith(BOARD);
    await waitFor(() => text(view.container).includes('已停止'));
    view.unmount();
  });

  it('shows a refused stop (a finished board) instead of claiming success', async () => {
    const stop = vi.fn(async () => {
      throw new ApiError('conflict', 'the team already finished', 409);
    });
    const view = mount(
      <TeamBoards load={() => Promise.resolve({ boards: [baseBoard()] })} stop={stop} />,
    );
    await waitFor(() => view.container.querySelector('.team-board-stop') !== null);
    interact(() => view.container.querySelector<HTMLButtonElement>('.team-board-stop')?.click());
    await waitFor(() => text(view.container).includes('停止失败'));
    expect(text(view.container)).toContain('the team already finished');
    expect(text(view.container)).not.toContain('已停止');
    view.unmount();
  });

  it('shows a requested stop for a board another process owns', async () => {
    const stop = vi.fn(async (board: string) => ({
      board,
      stopped: false,
      requested: true,
    }));
    const view = mount(
      <TeamBoards load={() => Promise.resolve({ boards: [baseBoard()] })} stop={stop} />,
    );
    await waitFor(() => view.container.querySelector('.team-board-stop') !== null);
    interact(() => view.container.querySelector<HTMLButtonElement>('.team-board-stop')?.click());
    await waitFor(() => text(view.container).includes('已请求停止'));
    expect(text(view.container)).not.toContain('已停止：');
    view.unmount();
  });

  it('lists blockedBy beside the task and retries only pending work', async () => {
    const retry = vi.fn(async (board: string, team: string) => ({
      team,
      board,
      pid: 42,
      log: 'C:/logs/demo.log',
    }));
    const view = mount(
      <TeamBoards
        load={() =>
          Promise.resolve({
            boards: [
              baseBoard({
                tasks: [
                  {
                    id: 't1',
                    subject: 'do a thing',
                    status: 'completed',
                    owner: 'alpha',
                    blockedBy: [],
                  },
                  {
                    id: 't2',
                    subject: 'do another',
                    status: 'pending',
                    owner: null,
                    blockedBy: ['t1'],
                  },
                ],
              }),
            ],
          })
        }
        retry={retry}
      />,
    );
    await waitFor(() => view.container.querySelector('.team-board-retry') !== null);
    interact(() => toggle(view).click());
    const blocked = Array.from(view.container.querySelectorAll('.team-task-blocked')).map(
      (cell) => cell.textContent,
    );
    expect(blocked).toEqual(['—', 't1']);
    interact(() => view.container.querySelector<HTMLButtonElement>('.team-board-retry')?.click());
    await waitFor(() => retry.mock.calls.length > 0);
    expect(retry).toHaveBeenCalledWith(BOARD, 'demo');
    await waitFor(() => text(view.container).includes('已重试'));
    view.unmount();
  });

  it('fills the dispatch input from the CLI roster without replacing free text', async () => {
    const roster = vi.fn(async () => ({
      roots: ['C:/roster'],
      teams: [{ slug: 'reviewers', name: 'Reviewers', description: 'read the diff', members: [] }],
    }));
    const view = mount(
      <TeamBoards
        load={() => Promise.resolve({ boards: [] })}
        roster={roster}
        dispatch={vi.fn(async (team: string) => ({
          team,
          board: `${team}-20261203-120000`,
          pid: 1,
          log: '',
        }))}
      />,
    );
    await waitFor(() => view.container.querySelector('datalist option') !== null);
    const option = view.container.querySelector('datalist option');
    expect(option?.getAttribute('value')).toBe('reviewers');
    expect(option?.textContent).toContain('Reviewers');
    expect(
      view.container.querySelector<HTMLInputElement>('.teams-dispatch-team')?.getAttribute('list'),
    ).not.toBeNull();

    const unwired = mount(<TeamBoards load={() => Promise.resolve({ boards: [] })} />);
    await waitFor(() => !text(unwired.container).includes('正在读取团队任务板'));
    expect(unwired.container.querySelector('datalist')).toBeNull();
    unwired.unmount();
    view.unmount();
  });

  it('shows a failed task its error, attempts, blockers, and a per-task retry button', async () => {
    const retryTask = vi.fn(async (board: string, id: string) => ({
      board,
      id,
      subject: 'do a thing',
      status: 'pending',
      owner: null,
      blockedBy: ['t2'],
      waitingOn: ['t2'],
      missing: ['ghost'],
      attempts: 2,
      lastError: 'broke',
      maxAttempts: 3,
      ready: true,
    }));
    const view = mount(
      <TeamBoards
        load={() =>
          Promise.resolve({
            boards: [
              baseBoard({
                tasks: [
                  {
                    id: 't1',
                    subject: 'do a thing',
                    status: 'failed',
                    owner: null,
                    blockedBy: ['t2'],
                    waitingOn: ['t2'],
                    missing: ['ghost'],
                    attempts: 2,
                    lastError: 'broke',
                    maxAttempts: 3,
                    ready: false,
                  },
                ],
              }),
            ],
          })
        }
        retryTask={retryTask}
      />,
    );
    await waitFor(() => view.container.querySelector('.team-board-toggle') !== null);
    interact(() => toggle(view).click());
    const rendered = text(view.container);
    expect(rendered).toContain('broke');
    expect(rendered).toContain('尝试 2 次');
    expect(rendered).toContain('等待依赖：t2');
    expect(rendered).toContain('缺少依赖：ghost');

    const button = view.container.querySelector<HTMLButtonElement>('.team-task-retry-button');
    if (button === null) throw new Error('no per-task retry button');
    interact(() => button.click());
    await waitFor(() => retryTask.mock.calls.length > 0);
    expect(retryTask).toHaveBeenCalledWith(BOARD, 't1');
    view.unmount();
  });

  it('offers an in-progress task a reopen button for old boards', async () => {
    const reopenTask = vi.fn(async (board: string, id: string) => ({
      board,
      id,
      subject: 'stuck task',
      status: 'pending',
      owner: null,
      blockedBy: [],
      waitingOn: [],
      missing: [],
      attempts: 1,
      lastError: null,
      maxAttempts: 2,
      ready: true,
    }));
    const view = mount(
      <TeamBoards
        load={() =>
          Promise.resolve({
            boards: [
              baseBoard({
                tasks: [
                  {
                    id: 't1',
                    subject: 'stuck task',
                    status: 'in_progress',
                    owner: 'alice',
                    blockedBy: [],
                    waitingOn: [],
                    missing: [],
                    attempts: 1,
                    lastError: null,
                    maxAttempts: 2,
                    ready: false,
                  },
                ],
              }),
            ],
          })
        }
        reopenTask={reopenTask}
      />,
    );
    await waitFor(() => view.container.querySelector('.team-board-toggle') !== null);
    interact(() => toggle(view).click());
    const button = view.container.querySelector<HTMLButtonElement>('.team-task-reopen-button');
    if (button === null) throw new Error('no per-task reopen button');
    expect(button.textContent).toContain('重新打开');
    interact(() => button.click());
    await waitFor(() => reopenTask.mock.calls.length > 0);
    expect(reopenTask).toHaveBeenCalledWith(BOARD, 't1');
    view.unmount();
  });

  it('enqueues a new task on a board through the form', async () => {
    const enqueue = vi.fn(async (board: string, request: TeamEnqueueRequest) => ({
      board,
      id: 't-new',
      subject: request.subject,
      status: 'pending',
      owner: null,
      blockedBy: request.blockedBy ?? [],
      waitingOn: [],
      missing: [],
      attempts: 0,
      lastError: null,
      maxAttempts: request.maxAttempts ?? null,
      ready: true,
    }));
    const view = mount(
      <TeamBoards load={() => Promise.resolve({ boards: [baseBoard()] })} enqueue={enqueue} />,
    );
    await waitFor(() => view.container.querySelector('.team-board-toggle') !== null);
    interact(() => toggle(view).click());
    await waitFor(() => view.container.querySelector('.teams-enqueue') !== null);

    const subject = view.container.querySelector<HTMLInputElement>('.teams-enqueue-subject');
    const blocked = view.container.querySelector<HTMLInputElement>('.teams-enqueue-blocked');
    const max = view.container.querySelector<HTMLInputElement>('.teams-enqueue-max');
    if (subject === null || blocked === null || max === null) throw new Error('no enqueue inputs');
    typeInto(subject, 'write the notes');
    typeInto(blocked, 't1, t2');
    typeInto(max, '3');
    interact(() =>
      view.container.querySelector<HTMLFormElement>('.teams-enqueue')?.requestSubmit(),
    );
    await waitFor(() => enqueue.mock.calls.length > 0);
    expect(enqueue).toHaveBeenCalledWith(BOARD, {
      subject: 'write the notes',
      blockedBy: ['t1', 't2'],
      maxAttempts: 3,
    });
    view.unmount();
  });

  it('reads a board log only when asked and keeps a failure visible', async () => {
    const log = vi.fn(async (board: string) => ({
      board,
      log: 'worker one\nworker two\n',
      truncated: false,
    }));
    const view = await renderLoad(() => Promise.resolve({ boards: [baseBoard()] }));
    expect(view.container.querySelector('.team-board-log-toggle')).toBeNull();
    view.rerender(
      <TeamBoards load={() => Promise.resolve({ boards: [baseBoard()] })} log={log} />,
    );
    await waitFor(() => view.container.querySelector('.team-board-log-toggle') !== null);
    interact(() =>
      view.container.querySelector<HTMLButtonElement>('.team-board-log-toggle')?.click(),
    );
    await waitFor(() => text(view.container).includes('worker one'));
    expect(log).toHaveBeenCalledWith(BOARD);
    expect(view.container.querySelector('.team-board-log-text')?.textContent).toContain(
      'worker two',
    );
    view.unmount();

    const failed = mount(
      <TeamBoards
        load={() => Promise.resolve({ boards: [baseBoard()] })}
        log={async () => {
          throw new ApiError('not_found', 'no such log', 404);
        }}
      />,
    );
    await waitFor(() => failed.container.querySelector('.team-board-log-toggle') !== null);
    interact(() =>
      failed.container.querySelector<HTMLButtonElement>('.team-board-log-toggle')?.click(),
    );
    await waitFor(() => text(failed.container).includes('日志读取失败'));
    expect(text(failed.container)).not.toContain('worker one');
    failed.unmount();
  });
});