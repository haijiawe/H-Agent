// 只读面板的四态与「没有写按钮」这条硬约束。
// 数据形状取自 docs/contracts/api.md §4.13/§4.16，不猜字段：成员用 sessionId/name/
// mode/children，任务用 id/subject/status/owner。
import { describe, expect, it, vi } from 'vitest';
import { MorrowSuperAgent, type SuperAgentApi } from './MorrowSuperAgent';
import { interact, mount, waitFor } from '../../test/render';

function api(overrides: Partial<SuperAgentApi> = {}): SuperAgentApi {
  return {
    subagents: vi.fn(async () => ({ session: 's1', count: 0, subagents: [] })),
    teams: vi.fn(async () => ({ boards: [] })),
    ...overrides,
  };
}

describe('MorrowSuperAgent', () => {
  it('空态是一句陈述，不冒充错误', async () => {
    const view = mount(<MorrowSuperAgent sessionId="s1" source={api()} onClose={() => undefined} />);
    await waitFor(() => (view.container.textContent ?? '').includes('没有成员，也没有看板任务'));
    expect(view.container.querySelector('.mo-sa-error')).toBeNull();
    view.unmount();
  });

  it('有子代理时按成员列出，名字和模式都来自数据', async () => {
    const source = api({
      subagents: vi.fn(async () => ({
        session: 's1',
        count: 2,
        subagents: [
          {
            sessionId: 'child-a', name: 'agent-1', mode: 'one-shot', path: 'lead/agent-1', depth: 1,
            children: [{
              sessionId: 'child-b', label: 'researcher', mode: 'continuable',
              path: 'lead/agent-1/researcher', depth: 2, children: [],
            }],
          },
        ],
      })),
    });
    const view = mount(<MorrowSuperAgent sessionId="s1" source={source} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-sa-member').length === 2);
    const text = view.container.textContent ?? '';
    expect(text).toContain('agent-1');
    expect(text).toContain('researcher');
    expect(text).toContain('one-shot');
    expect(text).toContain('continuable');
    expect(text).toContain('成员 2 · 任务 0');
    // 点一行才展开详情；不展开时保持紧凑。
    expect(view.container.querySelector('.mo-sa-detail')).toBeNull();
    const row = view.container.querySelector<HTMLButtonElement>('.mo-sa-member .mo-sa-row');
    if (row === null) throw new Error('missing member row');
    interact(() => row.click());
    expect(view.container.querySelector('.mo-sa-detail')?.textContent).toContain('child-a');
    view.unmount();
  });

  it('有看板时按任务状态列出，四种状态用类名区分', async () => {
    const source = api({
      teams: vi.fn(async () => ({
        boards: [{
          board: 'demo-20260101-000000', team: 'demo', parallel: null,
          createdAt: null, diagnostics: [], workers: [],
          tasks: [
            { id: '1', subject: '先做这个', status: 'pending', owner: null, blockedBy: [], waitingOn: [], missing: [], attempts: 0, lastError: null, maxAttempts: null, ready: true },
            { id: '2', subject: '正在做', status: 'in_progress', owner: 'agent-1', blockedBy: [], waitingOn: [], missing: [], attempts: 1, lastError: null, maxAttempts: null, ready: true },
            { id: '3', subject: '已交付', status: 'completed', owner: 'agent-2', blockedBy: [], waitingOn: [], missing: [], attempts: 1, lastError: null, maxAttempts: null, ready: true },
            { id: '4', subject: '未来状态', status: 'blocked', owner: null, blockedBy: [], waitingOn: [], missing: [], attempts: 0, lastError: null, maxAttempts: null, ready: false },
          ],
        }],
      })),
    });
    const view = mount(<MorrowSuperAgent sessionId="s1" source={source} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-sa-task').length === 4);
    const text = view.container.textContent ?? '';
    expect(text).toContain('就绪');
    expect(text).toContain('运行中');
    expect(text).toContain('已完成');
    expect(text).toContain('blocked');
    expect(text).toContain('任务 4 · 已完成 1');
    for (const cls of ['is-ready', 'is-running', 'is-done', 'is-blocked']) {
      expect(view.container.querySelector('.mo-sa-status.' + cls)).not.toBeNull();
    }
    view.unmount();
  });

  it('读失败时原文照贴，且不会退化成空态', async () => {
    const source = api({
      subagents: vi.fn(async () => { throw new Error('subagent log is corrupt: bad envelope'); }),
      teams: vi.fn(async () => { throw new Error('the teams directory is not readable'); }),
    });
    const view = mount(<MorrowSuperAgent sessionId="s1" source={source} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-sa-error').length === 2);
    const text = view.container.textContent ?? '';
    expect(text).toContain('subagent log is corrupt: bad envelope');
    expect(text).toContain('the teams directory is not readable');
    expect(view.container.querySelector('.mo-sa-empty')).toBeNull();
    view.unmount();
  });

  it('页面上没有 stop / retry / 启用 / 禁用 / 插话这类写按钮', async () => {
    const source = api({
      subagents: vi.fn(async () => ({
        session: 's1', count: 1,
        subagents: [{ sessionId: 'child-a', name: 'agent-1', mode: 'one-shot', path: 'lead/agent-1', depth: 1, children: [] }],
      })),
      teams: vi.fn(async () => ({
        boards: [{ board: 'b', team: 'b', parallel: null, createdAt: null, diagnostics: [], workers: [],
          tasks: [{ id: '1', subject: '任务', status: 'pending', owner: null, blockedBy: [], waitingOn: [], missing: [], attempts: 0, lastError: null, maxAttempts: null, ready: true }] }],
      })),
    });
    const view = mount(<MorrowSuperAgent sessionId="s1" source={source} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-sa-task').length === 1);
    const text = (view.container.textContent ?? '').toLowerCase();
    for (const forbidden of ['stop', 'retry', '重试', '启用', '禁用', '插话', 'reactivate', '验收']) {
      expect(text).not.toContain(forbidden);
    }
    // 展开后也不许出现写按钮。
    const row = view.container.querySelector<HTMLButtonElement>('.mo-sa-task .mo-sa-row');
    if (row === null) throw new Error('missing task row');
    interact(() => row.click());
    const expanded = (view.container.textContent ?? '').toLowerCase();
    for (const forbidden of ['stop', 'retry', '重试', '启用', '禁用', '插话', 'reactivate', '验收']) {
      expect(expanded).not.toContain(forbidden);
    }
    view.unmount();
  });
});
