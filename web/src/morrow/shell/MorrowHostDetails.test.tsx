// 宿主详情页的只读数据面：五个分面都在，工具分面用 model 的 toolNames，
// 其余三个 GET 失败不把已经读到的工具清单擦掉。
import { describe, expect, it, vi } from 'vitest';
import { MorrowHostDetails } from './MorrowHostDetails';
import type { HostDetailsSource } from './MorrowHostDetails';
import { interact, mount, waitFor } from '../../test/render';

function source(overrides: Partial<HostDetailsSource> = {}): HostDetailsSource {
  return {
    capabilities: () => Promise.resolve({
      mode: 'general',
      workspace: 'demo',
      model: 'deepseek',
      plugins: [],
      experts: [],
      teams: [],
      bundles: [],
      skills: [],
      mcp: [],
    }),
    subagents: (id) => Promise.resolve({ session: id, count: 0, subagents: [] }),
    delivery: (id) => Promise.resolve({ session: id }),
    usage: () => Promise.resolve({} as never),
    teams: () => Promise.resolve({ boards: [] } as never),
    ...overrides,
  };
}

describe('MorrowHostDetails', () => {
  it('renders the five old detail tabs and the session tool names', async () => {
    const view = mount(
      <MorrowHostDetails
        sessionId="s_1"
        toolNames={['fs_read', 'fs_edit']}
        source={source()}
      />,
    );
    await waitFor(() => view.container.textContent?.includes('工具') === true);
    const tabs = Array.from(view.container.querySelectorAll('.session-details-tab')).map((node) => node.textContent);
    expect(tabs).toEqual(['工具', '子代理', '交付', '成本', '团队']);
    await waitFor(() => view.container.textContent?.includes('fs_read') === true);
    expect(view.container.textContent).toContain('上次请求共 2 个');
    view.unmount();
  });

  it('wires the team board write actions when the source provides them', async () => {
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
      <MorrowHostDetails
        sessionId="s_1"
        toolNames={[]}
        source={source({
          teams: () => Promise.resolve({
            boards: [
              {
                board: 'b1',
                team: 'ops',
                createdAt: '2026-12-30T00:00:00Z',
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
                workers: [],
                diagnostics: [],
              },
            ],
          } as never),
          reopenTeamTask: reopenTask,
        })}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('.session-details-tab').length === 5);
    const teamsTab = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.session-details-tab'))[4];
    if (teamsTab === undefined) throw new Error('no teams tab');
    interact(() => teamsTab.click());
    await waitFor(() => view.container.querySelector('.team-board-toggle') !== null);
    const toggle = view.container.querySelector<HTMLButtonElement>('.team-board-toggle');
    if (toggle === null) throw new Error('no board toggle');
    interact(() => toggle.click());
    await waitFor(() => view.container.querySelector('.team-task-reopen-button') !== null);
    const button = view.container.querySelector<HTMLButtonElement>('.team-task-reopen-button');
    if (button === null) throw new Error('no reopen button');
    interact(() => button.click());
    await waitFor(() => reopenTask.mock.calls.length > 0);
    expect(reopenTask).toHaveBeenCalledWith('b1', 't1');
    view.unmount();
  });

  it('keeps the tools pane when the configured snapshot fails', async () => {
    const view = mount(
      <MorrowHostDetails
        sessionId="s_1"
        toolNames={['fs_read']}
        source={source({ capabilities: () => Promise.reject(new Error('snapshot offline')) })}
      />,
    );
    await waitFor(() => view.container.textContent?.includes('snapshot offline') === true);
    expect(view.container.textContent).toContain('fs_read');
    view.unmount();
  });
});
