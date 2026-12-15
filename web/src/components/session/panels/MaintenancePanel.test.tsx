import { describe, expect, it, vi } from 'vitest';
import type { HaijiaweApi } from '../../../api/core/client';
import type { CheckpointReport, RestoreReply, WorktreeReport } from '../../../api/control/maintenance';
import { MaintenancePanel } from './MaintenancePanel';
import { interact, mount, typeInto, waitFor } from '../../../test/render';

function worktrees(overrides: Partial<WorktreeReport> = {}): WorktreeReport {
  return {
    worktrees: [
      {
        name: 'turn-1',
        path: 'C:/ws/.haijiawe/worktrees/turn-1',
        branch: 'turn-1',
        managed: false,
      },
    ],
    root: 'C:/ws/.haijiawe/worktrees',
    diagnostics: [],
    ...overrides,
  };
}

function checkpoints(overrides: Partial<CheckpointReport> = {}): CheckpointReport {
  return {
    checkpoints: [
      {
        id: '0123456789abcdef0123456789abcdef',
        createdAt: 1_794_873_600_000,
        reason: 'edit',
        source: 'fs_edit',
        files: 1,
        bytes: 12,
      },
    ],
    path: 'C:/ws/.haijiawe/checkpoints',
    diagnostics: [],
    ...overrides,
  };
}

function fakeApi(overrides: Partial<HaijiaweApi> = {}): HaijiaweApi {
  return {
    worktrees: vi.fn(async () => worktrees()),
    worktreeAction: vi.fn(async (_id: string, _action: string, name: string) =>
      worktrees({
        worktrees: [
          {
            name,
            path: `C:/ws/.haijiawe/worktrees/${name}`,
            branch: name,
            managed: false,
          },
        ],
      }),
    ),
    checkpoints: vi.fn(async () => checkpoints()),
    restoreCheckpoint: vi.fn(async (): Promise<RestoreReply> => ({
      restored: ['src/main.rs'],
      removed: [],
      partial: false,
      failed: null,
      checkpoints: checkpoints(),
    })),
    discardCheckpoint: vi.fn(async () => checkpoints({ checkpoints: [] })),
    ...overrides,
  } as unknown as HaijiaweApi;
}

describe('MaintenancePanel', () => {
  it('lists worktrees and creates one through the real action method', async () => {
    const action = vi.fn(async (_id: string, _action: string, name: string) =>
      worktrees({
        worktrees: [
          {
            name,
            path: `C:/ws/.haijiawe/worktrees/${name}`,
            branch: name,
            managed: false,
          },
        ],
      }),
    );
    const api = fakeApi({ worktreeAction: action });
    const view = mount(<MaintenancePanel api={api} sessionId="s-1" onClose={() => {}} />);

    await waitFor(() => view.container.querySelectorAll('.hs-maint-row').length === 1);
    expect(view.container.textContent).toContain('turn-1');
    expect(view.container.textContent).toContain('C:/ws/.haijiawe/worktrees');

    const input = view.container.querySelector<HTMLInputElement>('.hs-maint-field input');
    if (input === null) throw new Error('missing worktree name input');
    typeInto(input, 'turn-2');
    const create = view.container.querySelector<HTMLButtonElement>('.hs-maint-primary');
    if (create === null) throw new Error('missing create button');
    interact(() => create.click());

    await waitFor(() => action.mock.calls.length === 1);
    expect(action).toHaveBeenCalledWith('s-1', 'create', 'turn-2');
    await waitFor(() => view.container.textContent?.includes('已创建工作树 turn-2') === true);
    view.unmount();
  });

  it('shows a worktree read failure instead of staying on 读取中 and keeps checkpoints reachable', async () => {
    const api = fakeApi({
      worktrees: vi.fn(async () => {
        throw new Error('not a git repository');
      }),
    });
    const view = mount(<MaintenancePanel api={api} sessionId="s-1" onClose={() => {}} />);

    await waitFor(() => view.container.textContent?.includes('读不出来') === true);
    expect(view.container.textContent).toContain('not a git repository');
    expect(view.container.textContent).not.toContain('读取中…');

    const checkpointsTab = view.container.querySelectorAll<HTMLButtonElement>('.hs-maint-tab')[1];
    if (checkpointsTab === undefined) throw new Error('missing checkpoints tab');
    interact(() => checkpointsTab.click());
    await waitFor(() => view.container.querySelectorAll('[data-testid^="checkpoint-"]').length === 1);
    view.unmount();
  });

  it('restores a checkpoint and shows a partial failure as partial', async () => {
    const restore = vi.fn(async (): Promise<RestoreReply> => ({
      restored: ['src/main.rs'],
      removed: [],
      partial: true,
      failed: 'src/other.rs',
      checkpoints: checkpoints(),
    }));
    const api = fakeApi({ restoreCheckpoint: restore });
    const view = mount(<MaintenancePanel api={api} sessionId="s-1" onClose={() => {}} />);

    await waitFor(() => view.container.querySelectorAll('.hs-maint-tab').length === 2);
    const checkpointsTab = view.container.querySelectorAll<HTMLButtonElement>('.hs-maint-tab')[1];
    if (checkpointsTab === undefined) throw new Error('missing checkpoints tab');
    interact(() => checkpointsTab.click());
    await waitFor(() => view.container.querySelectorAll('[data-testid^="checkpoint-"]').length === 1);

    const restoreButton = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.hs-maint-action')).find(
      (button) => button.textContent === '恢复',
    );
    if (restoreButton === undefined) throw new Error('missing restore button');
    interact(() => restoreButton.click());

    await waitFor(() => restore.mock.calls.length === 1);
    await waitFor(() => view.container.textContent?.includes('部分恢复') === true);
    expect(view.container.textContent).toContain('src/other.rs');
    view.unmount();
  });

  it('requires two clicks before discarding a checkpoint', async () => {
    const discard = vi.fn(async () => checkpoints({ checkpoints: [] }));
    const api = fakeApi({ discardCheckpoint: discard });
    const view = mount(<MaintenancePanel api={api} sessionId="s-1" onClose={() => {}} />);
    await waitFor(() => view.container.querySelectorAll('.hs-maint-tab').length === 2);
    const checkpointsTab = view.container.querySelectorAll<HTMLButtonElement>('.hs-maint-tab')[1];
    if (checkpointsTab === undefined) throw new Error('missing checkpoints tab');
    interact(() => checkpointsTab.click());
    await waitFor(() => view.container.querySelectorAll('[data-testid^="checkpoint-"]').length === 1);

    const discardButton = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.hs-maint-action')).find(
      (button) => button.textContent === '丢弃',
    );
    if (discardButton === undefined) throw new Error('missing discard button');
    interact(() => discardButton.click());
    expect(discard).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain('再点一次');

    interact(() => discardButton.click());
    await waitFor(() => discard.mock.calls.length === 1);
    view.unmount();
  });
});
