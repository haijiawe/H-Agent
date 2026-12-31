// 构建台（方案 A）的接线：子代理是语义名单而非卡片，右栏可收起，
// 面板从抽屉打开，并且能在构建台与经典可停靠工作台之间切回。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AgentClient } from '../../api/core/client';
import type { SubagentRow } from '../../api/collaboration/subagents';
import { BoardTeam } from './HostBoardPanels';
import { MorrowHostShell } from './MorrowHostShell';
import { DEMO_PRIMARY_ID, demoModel } from '../shared/demo';
import { flush, interact, mount, typeInto, waitFor } from '../../test/render';

function mountBoard(model = demoModel(DEMO_PRIMARY_ID)) {
  return mount(
    <MorrowHostShell
      model={model}
      variant="board"
      onNewSession={() => {}}
      onOpenSession={() => {}}
      onOpenSettings={() => {}}
      onLeave={() => {}}
      onSend={() => Promise.resolve(true)}
      onStop={() => Promise.resolve(true)}
      onRenameSession={() => {}}
      onArchiveSession={() => {}}
      onDeleteSession={() => {}}
    />,
  );
}

afterEach(() => {
  window.localStorage.clear();
});

describe('MorrowHostShell board variant', () => {
  it('renders the board shell with a semantic subagent list', () => {
    const view = mountBoard();
    const root = view.container.querySelector('[data-testid="host-shell"]');
    expect(root?.getAttribute('data-variant')).toBe('board');
    expect(root?.querySelector('.mo-board')).not.toBeNull();

    const list = view.container.querySelector('ol.bd-team-list');
    expect(list).not.toBeNull();
    const rows = [...(list?.querySelectorAll(':scope > li.bd-team-row') ?? [])];
    expect(rows).toHaveLength(6);
    expect(rows.map((row) => row.querySelector('.bd-team-name')?.textContent)).toEqual([
      'reader',
      'stylist',
      'painter',
      'tester',
      'archivist',
      'reviewer',
    ]);
    expect(view.container.querySelector('.mo-board-worker')).toBeNull();
    const reply = view.container.querySelector('.bd-chat .mo-msg-assistant');
    expect(reply?.querySelector('.mo-assistant-name')?.textContent).toBe('H-Agent');
    expect(reply?.querySelector('.mo-assistant-bubble .mo-assistant-body')).not.toBeNull();
    expect(view.container.textContent).toContain('已完成');
    expect(view.container.textContent).toContain('等待审批');
    view.unmount();
  });

  it('renders every assistant text segment as its own chat reply', () => {
    const base = demoModel(DEMO_PRIMARY_ID);
    const model = {
      ...base,
      messages: [
        { kind: 'user' as const, id: 'u1', text: '建个计划再读 README' },
        { kind: 'assistant' as const, id: 'a1', text: '我先建一个两步计划。' },
        { kind: 'thinking' as const, id: 'th1', text: '内部推理', done: true },
        { kind: 'assistant' as const, id: 'a2', text: '计划已建好，接下来读 README.md。' },
        { kind: 'assistant' as const, id: 'a3', text: '读完了，下面是结论。' },
      ],
    };
    const view = mountBoard(model);
    const replies = [...view.container.querySelectorAll('.bd-chat .mo-msg-assistant')];
    expect(replies).toHaveLength(3);
    expect(replies.map((node) => node.querySelector('.mo-assistant-name')?.textContent)).toEqual([
      'H-Agent',
      'H-Agent',
      'H-Agent',
    ]);
    expect(replies.map((node) => node.querySelector('.mo-assistant-body')?.textContent)).toEqual([
      '我先建一个两步计划。',
      '计划已建好，接下来读 README.md。',
      '读完了，下面是结论。',
    ]);
    view.unmount();
  });

  it('toggles the right board rail', () => {
    const view = mountBoard();
    const toggle = [...view.container.querySelectorAll<HTMLButtonElement>('.bd-top-cells button')]
      .find((node) => node.textContent === '右栏');
    if (toggle === undefined) throw new Error('missing right rail toggle');
    expect(view.container.querySelector('.bd-team')).not.toBeNull();
    expect(view.container.querySelector('.bd-diff')).not.toBeNull();

    interact(() => toggle.click());
    expect(view.container.querySelector('.bd-team')).toBeNull();
    expect(view.container.querySelector('.bd-diff')).toBeNull();
    expect(view.container.querySelector('.bd-grid')?.classList.contains('is-right-closed')).toBe(true);

    interact(() => toggle.click());
    expect(view.container.querySelector('.bd-team')).not.toBeNull();
    view.unmount();
  });

  it('opens a panel from the board menu as a drawer', () => {
    const view = mountBoard();
    const opener = [...view.container.querySelectorAll<HTMLButtonElement>('.bd-chat-head button')]
      .find((node) => node.textContent === '面板');
    if (opener === undefined) throw new Error('missing board panel opener');
    interact(() => opener.click());

    const run = [...view.container.querySelectorAll<HTMLButtonElement>('.mo-host-menu-row')]
      .find((node) => node.textContent?.includes('运行'));
    if (run === undefined) throw new Error('missing run panel row');
    interact(() => run.click());

    const drawer = view.container.querySelector('.bd-drawer');
    expect(drawer).not.toBeNull();
    expect(drawer?.textContent).toContain('4 / 5');
    expect(view.container.querySelector('.mo-host-menu')).toBeNull();

    const close = [...(drawer?.querySelectorAll<HTMLButtonElement>('.bd-drawer-head button') ?? [])][0];
    interact(() => close?.click());
    expect(view.container.querySelector('.bd-drawer')).toBeNull();
    view.unmount();
  });

  it('closes the board menu and drawer with Escape', () => {
    const view = mountBoard();
    const opener = [...view.container.querySelectorAll<HTMLButtonElement>('.bd-chat-head button')]
      .find((node) => node.textContent === '面板');
    if (opener === undefined) throw new Error('missing board panel opener');
    interact(() => opener.click());
    expect(view.container.querySelector('.mo-host-menu')).not.toBeNull();
    interact(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(view.container.querySelector('.mo-host-menu')).toBeNull();

    interact(() => opener.click());
    const run = [...view.container.querySelectorAll<HTMLButtonElement>('.mo-host-menu-row')]
      .find((node) => node.textContent?.includes('运行'));
    if (run === undefined) throw new Error('missing run panel row');
    interact(() => run.click());
    expect(view.container.querySelector('.bd-drawer')).not.toBeNull();
    interact(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(view.container.querySelector('.bd-drawer')).toBeNull();
    view.unmount();
  });

  it('shows a demo notice for live-only panels instead of fetching a demo session id', () => {
    const view = mountBoard();
    const opener = [...view.container.querySelectorAll<HTMLButtonElement>('.bd-chat-head button')]
      .find((node) => node.textContent === '面板');
    interact(() => opener?.click());
    const files = [...view.container.querySelectorAll<HTMLButtonElement>('.mo-host-menu-row')]
      .find((node) => node.textContent?.includes('文件工作台'));
    if (files === undefined) throw new Error('missing files panel row');
    interact(() => files.click());
    const drawer = view.container.querySelector('.bd-drawer');
    expect(drawer?.textContent).toContain('示例会话没有后端连接');
    expect(drawer?.querySelector('.mo-host-files')).toBeNull();
    view.unmount();
  });

  it('opens the desktop preview from the board menu for a live session', async () => {
    const base = demoModel(DEMO_PRIMARY_ID);
    const liveModel = { ...base, source: 'h' as const, activeSessionId: 's_live' };
    const stateSpy = vi.spyOn(AgentClient.prototype, 'desktopState').mockResolvedValue({
      width: 1280,
      height: 720,
      monitors: [{ index: 0, primary: true, x: 0, y: 0, width: 1280, height: 720 }],
      pointer: null,
      drag: null,
    });
    const frameSpy = vi.spyOn(AgentClient.prototype, 'desktopFrame').mockResolvedValue(
      new Blob(['BM'], { type: 'image/bmp' }),
    );
    const view = mountBoard(liveModel);
    try {
      const opener = [...view.container.querySelectorAll<HTMLButtonElement>('.bd-chat-head button')]
        .find((node) => node.textContent === '面板');
      if (opener === undefined) throw new Error('missing board panel opener');
      interact(() => opener.click());
      const desktop = [...view.container.querySelectorAll<HTMLButtonElement>('.mo-host-menu-row')]
        .find((node) => node.textContent?.includes('桌面投屏'));
      if (desktop === undefined) throw new Error('missing desktop panel row');
      interact(() => desktop.click());
      const drawer = view.container.querySelector('.bd-drawer');
      expect(drawer?.querySelector('[data-testid="desktop-panel"]')).not.toBeNull();
      await waitFor(() => drawer?.querySelector('[data-testid="desktop-size"]')?.textContent === '1280 × 720');
      expect(stateSpy).toHaveBeenCalled();
      expect(frameSpy).toHaveBeenCalled();
    } finally {
      stateSpy.mockRestore();
      frameSpy.mockRestore();
      view.unmount();
    }
  });

  it('switches between board and the dockable workbench', () => {
    const view = mountBoard();
    const opener = [...view.container.querySelectorAll<HTMLButtonElement>('.bd-chat-head button')]
      .find((node) => node.textContent === '面板');
    interact(() => opener?.click());
    const classic = [...view.container.querySelectorAll<HTMLButtonElement>('.mo-host-menu-foot button')]
      .find((node) => node.textContent === '可停靠工作台');
    if (classic === undefined) throw new Error('missing workbench switch');
    interact(() => classic.click());
    expect(view.container.querySelector('.mo-board')).toBeNull();
    expect(view.container.querySelector('.mo-host')).not.toBeNull();

    const panels = [...view.container.querySelectorAll<HTMLButtonElement>('.mo-host-action.mo-host-desktop-only')]
      .find((node) => node.textContent?.startsWith('面板'));
    interact(() => panels?.click());
    const board = [...view.container.querySelectorAll<HTMLButtonElement>('.mo-host-menu-foot button')]
      .find((node) => node.textContent === '构建台');
    if (board === undefined) throw new Error('missing board switch');
    interact(() => board.click());
    expect(view.container.querySelector('.mo-board')).not.toBeNull();
    expect(view.container.querySelector('.bd-team-list')).not.toBeNull();
    view.unmount();
  });

  it('opens the layout studio from the board directly in the dockable workbench', () => {
    const view = mountBoard();
    const opener = [...view.container.querySelectorAll<HTMLButtonElement>('.bd-chat-head button')]
      .find((node) => node.textContent === '面板');
    if (opener === undefined) throw new Error('missing board panel opener');
    interact(() => opener.click());
    const studio = view.container.querySelector<HTMLButtonElement>('[data-testid="layout-studio-open"]');
    if (studio === null) throw new Error('missing layout studio opener');
    interact(() => studio.click());
    expect(view.container.querySelector('.mo-board')).toBeNull();
    expect(view.container.querySelector('.mo-host')).not.toBeNull();
    expect(view.container.querySelector('.mo-host-menu.is-layout-studio')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="panel-position-picker"]')).not.toBeNull();

    // 现在已在可停靠工作台里，放置浮动窗后布局工作台保持打开，可继续摆第二个。
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="panel-place-float"]')?.click());
    expect(view.container.querySelectorAll('[data-testid="host-floating-panel"]')).toHaveLength(1);
    expect(view.container.querySelector('[data-testid="panel-position-picker"]')).not.toBeNull();
    const planChip = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="layout-panel-chip"][data-panel="plan"]',
    );
    interact(() => planChip?.click());
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="panel-place-float"]')?.click());
    expect(view.container.querySelectorAll('[data-testid="host-floating-panel"]')).toHaveLength(2);
    view.unmount();
  });

  it('refreshes the live subagent list when a turn finishes', async () => {
    const base = demoModel(DEMO_PRIMARY_ID);
    const liveModel = {
      ...base,
      source: 'h' as const,
      activeSessionId: 's_live',
      boards: [],
      composer: { ...base.composer, running: true },
    };
    const rows: SubagentRow[] = [];
    const spy = vi.spyOn(AgentClient.prototype, 'subagents').mockImplementation(() =>
      Promise.resolve({ session: 's_live', count: rows.length, subagents: rows }),
    );
    const view = mount(<BoardTeam model={liveModel} onOpenPanel={() => {}} />);
    await waitFor(() => spy.mock.calls.length === 1);
    await flush();
    expect(view.container.querySelectorAll('ol.bd-team-list > li')).toHaveLength(0);

    rows.push({
      sessionId: '20261218-012504-098d228f',
      name: 'agent-1',
      mode: 'one-shot',
      path: 'lead/agent-1',
      depth: 1,
      timing: { settledMs: 4045, active: false, lastTurnCompleted: 1797557108888, turns: 1 },
      children: [],
    } as SubagentRow);
    view.rerender(
      <BoardTeam
        model={{ ...liveModel, composer: { ...liveModel.composer, running: false } }}
        onOpenPanel={() => {}}
      />,
    );
    await waitFor(() => view.container.querySelectorAll('ol.bd-team-list > li').length === 1);
    expect(view.container.querySelector('.bd-team-name')?.textContent).toBe('agent-1');
    expect(view.container.textContent).toContain('已完成');
    expect(view.container.textContent).toContain('最近完成于');
    expect(view.container.textContent).not.toContain('1797557108888');
    spy.mockRestore();
    view.unmount();
  });

  it('switches the centre chat to a live subagent and back without opening a panel', async () => {
    const base = demoModel(DEMO_PRIMARY_ID);
    const liveModel = {
      ...base,
      source: 'h' as const,
      activeSessionId: 's_live',
      boards: [],
    };
    const childRow: SubagentRow = {
      sessionId: 'child-live-1',
      name: 'agent-1',
      mode: 'one-shot',
      path: 'lead/agent-1',
      depth: 1,
      timing: { settledMs: 1200, active: false, turns: 1 },
      children: [],
    };
    const spySubagents = vi.spyOn(AgentClient.prototype, 'subagents').mockResolvedValue({
      session: 's_live',
      count: 1,
      subagents: [childRow],
    });
    const spyEvents = vi.spyOn(AgentClient.prototype, 'events').mockResolvedValue({
      sessionId: 'child-live-1',
      from: 1,
      to: 2,
      lastSeq: 2,
      nextAfter: 2,
      events: [
        { v: 1, seq: 1, id: 'e1', ts: 1001, session: 'child-live-1', type: 'user/message', payload: { text: '子代理任务' } },
        { v: 1, seq: 2, id: 'e2', ts: 1002, session: 'child-live-1', type: 'assistant/message', payload: { text: '子代理结果' } },
      ],
    });
    const view = mountBoard(liveModel);
    await waitFor(() => view.container.querySelector('li.bd-team-row.is-clickable') !== null);
    const row = view.container.querySelector<HTMLLIElement>('li.bd-team-row.is-clickable');
    expect(row?.getAttribute('role')).toBe('button');
    interact(() => row?.click());

    await waitFor(() => (view.container.textContent ?? '').includes('子代理结果'));
    expect(view.container.querySelector('[data-testid="board-subagent-view"]')).not.toBeNull();
    expect(view.container.querySelector('.bd-subagent-path')?.textContent).toBe('lead/agent-1');
    expect(view.container.querySelector('.subagent-window')).toBeNull();
    expect(view.container.querySelector('.bd-drawer')).toBeNull();
    expect(view.container.querySelector('.mo-host-conversation')).toBeNull();
    const back = view.container.querySelector<HTMLButtonElement>('.bd-subagent-back');
    expect(back?.textContent).toContain('返回父代理');

    interact(() => back?.click());
    await waitFor(() => view.container.querySelector('.mo-host-conversation') !== null);
    expect(view.container.querySelector('[data-testid="board-subagent-view"]')).toBeNull();
    expect(view.container.querySelector('.bd-chat-title strong')?.textContent).toBe(liveModel.title);
    spyEvents.mockRestore();
    spySubagents.mockRestore();
    view.unmount();
  });

  it('sends the chosen tools and the handoff sheet when spawning from the board', async () => {
    const base = demoModel(DEMO_PRIMARY_ID);
    const liveModel = { ...base, source: 'h' as const, activeSessionId: 's_live', boards: [] };
    const spySubagents = vi.spyOn(AgentClient.prototype, 'subagents').mockResolvedValue({
      session: 's_live',
      count: 0,
      subagents: [],
    });
    const spySpawn = vi.spyOn(AgentClient.prototype, 'spawnSubagent').mockResolvedValue({
      session: 's_live',
      child: '20261218-000000-abcdef01',
      name: 'agent-1',
      accepted: true,
      log: 'C:/data/subagents/x.log',
    });
    const view = mount(<BoardTeam model={liveModel} onOpenPanel={() => {}} />);
    await waitFor(() => spySubagents.mock.calls.length === 1);
    await flush();
    const open = [...view.container.querySelectorAll<HTMLButtonElement>('.bd-team-foot button')]
      .find((node) => node.textContent?.includes('新建子代理'));
    if (open === undefined) throw new Error('missing new subagent button');
    interact(() => open.click());
    typeInto(view.container.querySelector<HTMLInputElement>('.bd-spawn-input')!, '列出顶层目录');
    const select = view.container.querySelector<HTMLSelectElement>('.bd-spawn-select');
    if (select === null) throw new Error('missing tools select');
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set;
      setter?.call(select, 'all');
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    const toggle = view.container.querySelector<HTMLButtonElement>('.bd-spawn-brief-toggle');
    if (toggle === null) throw new Error('missing brief toggle');
    interact(() => toggle.click());
    const fields = [...view.container.querySelectorAll<HTMLInputElement>('.bd-spawn-field input')];
    expect(fields).toHaveLength(5);
    typeInto(fields[0]!, '列出顶层目录');
    typeInto(view.container.querySelector<HTMLTextAreaElement>('.bd-spawn-field textarea')!, '已经看过 README');
    typeInto(fields[1]!, 'Cargo.toml, crates/');
    typeInto(fields[2]!, '只读');
    typeInto(fields[4]!, '给出目录清单');
    const form = view.container.querySelector<HTMLFormElement>('.bd-spawn');
    if (form === null) throw new Error('missing spawn form');
    interact(() => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    await waitFor(() => spySpawn.mock.calls.length === 1);
    expect(spySpawn.mock.calls[0]?.[1]).toEqual({
      prompt: '列出顶层目录',
      mode: 'continuable',
      tools: ['all'],
      brief: {
        goal: '列出顶层目录',
        context: '已经看过 README',
        files: ['Cargo.toml', 'crates/'],
        constraints: ['只读'],
        done: '给出目录清单',
      },
    });
    await waitFor(() => view.container.querySelector('.bd-spawn') === null);
    spySpawn.mockRestore();
    spySubagents.mockRestore();
    view.unmount();
  });
});