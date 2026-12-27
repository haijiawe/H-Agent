import { afterEach, describe, expect, it } from 'vitest';
import type { Event } from '../../../api/core/events';
import { buildExecutionGraph } from '../../../state/execution/graph';
import { interact, mount, type Mounted } from '../../../test/render';
import { ExecutionPanel } from './ExecutionPanel';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

function ev(seq: number, type: string, payload: unknown, turn = 1, step = 0): Event {
  return {
    v: 1,
    seq,
    id: `e${String(seq)}`,
    ts: 1_700_000_000_000 + seq,
    session: 's_test',
    turn,
    step,
    type,
    payload,
  } as Event;
}

function events(): Event[] {
  return [
    ev(1, 'turn/start', { number: 1 }, 1),
    ev(2, 'step/start', { index: 0 }, 1, 0),
    ev(3, 'llm/call', { model: 'm', messages: 2 }, 1, 0),
    ev(4, 'tool/call', { callId: 'c1', tool: 'fs.read', args: { path: 'a.txt' } }, 1, 0),
    ev(5, 'approval/request', { approvalId: 'a1', callId: 'c1', tool: 'fs.read', reason: '读文件' }, 1, 0),
    ev(6, 'approval/decision', { approvalId: 'a1', decision: 'deny', note: '不许' }, 1, 0),
    ev(7, 'tool/result', { callId: 'c1', ok: false, output: 'denied' }, 1, 0),
    ev(8, 'step/end', { index: 0, reason: 'tool_use' }, 1, 0),
    ev(9, 'turn/end', { reason: 'completed' }, 1),
  ];
}

function repeatedEvents(): Event[] {
  const out = [
    ev(1, 'turn/start', { number: 1 }, 1),
    ev(2, 'step/start', { index: 0 }, 1, 0),
  ];
  for (let index = 0; index < 5; index += 1) {
    const seq = 3 + index * 2;
    out.push(ev(seq, 'tool/call', { callId: `c${String(index)}`, tool: 'repo_map', args: { path: 'crates' } }, 1, 0));
    out.push(
      ev(
        seq + 1,
        'tool/result',
        { callId: `c${String(index)}`, tool: 'repo_map', ok: true, output: 'ok', meta: { durationMs: 20 } },
        1,
        0,
      ),
    );
  }
  out.push(ev(14, 'step/end', { index: 0, reason: 'tool_use' }, 1, 0));
  out.push(ev(15, 'step/start', { index: 1 }, 1, 1));
  out.push(ev(16, 'tool/call', { callId: 'r1', tool: 'fs.read', args: { path: 'x' } }, 1, 1));
  out.push(ev(17, 'tool/result', { callId: 'r1', tool: 'fs.read', ok: true, output: 'ok' }, 1, 1));
  out.push(ev(18, 'step/end', { index: 1, reason: 'end_turn' }, 1, 1));
  out.push(ev(19, 'turn/end', { reason: 'completed' }, 1));
  return out;
}

function outcomeEvents(): Event[] {
  return [
    ev(1, 'turn/start', { number: 1 }, 1),
    ev(2, 'step/start', { index: 0 }, 1, 0),
    ev(3, 'tool/call', { callId: 'w1', tool: 'fs.write', args: { path: 'src/a.ts', content: 'x' } }, 1, 0),
    ev(4, 'tool/result', { callId: 'w1', tool: 'fs.write', ok: true, output: 'ok' }, 1, 0),
    ev(5, 'tool/call', { callId: 's1', tool: 'shell', args: { command: 'npm test' } }, 1, 0),
    ev(6, 'tool/result', { callId: 's1', tool: 'shell', ok: true, output: 'pass' }, 1, 0),
    ev(7, 'step/end', { index: 0, reason: 'tool_use' }, 1, 0),
    ev(8, 'turn/end', { reason: 'completed' }, 1),
  ];
}

function plannedEvents(): Event[] {
  return [
    ev(1, 'turn/start', { number: 1 }, 1),
    ev(2, 'step/start', { index: 0 }, 1, 0),
    ev(
      3,
      'tool/call',
      {
        callId: 'todo-1',
        tool: 'todo_write',
        args: { items: [{ text: '检查仓库结构', status: 'in_progress' }] },
      },
      1,
      0,
    ),
    ev(4, 'tool/result', { callId: 'todo-1', tool: 'todo_write', ok: true, output: 'updated' }, 1, 0),
    ev(5, 'step/end', { index: 0, reason: 'tool_use' }, 1, 0),
    ev(6, 'step/start', { index: 1 }, 1, 1),
    ev(7, 'tool/call', { callId: 'r1', tool: 'repo_map', args: { path: 'crates' } }, 1, 1),
    ev(8, 'tool/result', { callId: 'r1', tool: 'repo_map', ok: true, output: 'ok' }, 1, 1),
    ev(9, 'step/end', { index: 1, reason: 'end_turn' }, 1, 1),
    ev(10, 'turn/end', { reason: 'completed' }, 1),
  ];
}

function replyEvents(): Event[] {
  return [
    ev(1, 'turn/start', { number: 1 }, 1),
    ev(2, 'step/start', { index: 0 }, 1, 0),
    ev(3, 'llm/call', { model: 'm', messages: 2 }, 1, 0),
    ev(4, 'assistant/message', { text: '读完了 a.txt，没有发现问题。', stopReason: 'end_turn' }, 1, 0),
    ev(5, 'step/end', { index: 0, reason: 'end_turn' }, 1, 0),
    ev(6, 'turn/end', { reason: 'completed' }, 1),
  ];
}

function buttonByText(container: HTMLElement, text: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll<HTMLButtonElement>('button')].find((button) =>
    button.textContent?.includes(text),
  );
}

describe('ExecutionPanel', () => {
  it('says so when there is nothing to draw yet', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph([])} live={false} />);
    const empty = live.container.querySelector('[data-testid="execution-empty"]');
    expect(empty).not.toBeNull();
    expect(empty?.textContent).toContain('还没有可画的执行记录');
  });

  it('counts the turn, tools and problems, and shows the lane', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph(events())} live={false} />);
    const summary = live.container.querySelector('[data-testid="execution-summary"]');
    expect(summary?.textContent).toContain('1');
    expect(summary?.textContent).toContain('次工具');
    expect(summary?.textContent).toContain('个异常');
    expect(live.container.querySelectorAll('.exec-turn')).toHaveLength(1);
    expect(live.container.querySelectorAll('.exec-node-tool')).toHaveLength(1);
    expect(live.container.querySelectorAll('.exec-node-approval')).toHaveLength(1);
  });

  it('opens the selected node in the inspect strip', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph(events())} live={false} />);
    const card = live.container.querySelector<HTMLButtonElement>('.exec-node-tool .exec-node-card');
    expect(card).not.toBeNull();
    interact(() => {
      card?.click();
    });
    const inspect = live.container.querySelector('[data-testid="execution-inspect"]');
    expect(inspect).not.toBeNull();
    expect(inspect?.textContent).toContain('fs.read');
    expect(inspect?.textContent).toContain('tool/call');
  });

  it('offers to reveal the selected node in the chat transcript', () => {
    let jumped: { seq: number; turn: number; kind: string } | null = null;
    live = mount(
      <ExecutionPanel
        graph={buildExecutionGraph(events())}
        live={false}
        onJumpToNode={(node) => {
          jumped = { seq: node.seq, turn: node.turn, kind: node.kind };
        }}
      />,
    );
    const card = live.container.querySelector<HTMLButtonElement>('.exec-node-tool .exec-node-card');
    expect(card).not.toBeNull();
    interact(() => {
      card?.click();
    });
    const jump = live.container.querySelector<HTMLButtonElement>('.exec-jump');
    expect(jump).not.toBeNull();
    expect(jump?.textContent).toContain('在聊天中查看');
    interact(() => {
      jump?.click();
    });
    expect(jumped).toEqual({ seq: 4, turn: 1, kind: 'tool' });
  });

  it('offers to open the selected node raw event', () => {
    let opened: { seq: number; eventType: string } | null = null;
    live = mount(
      <ExecutionPanel
        graph={buildExecutionGraph(events())}
        live={false}
        onOpenEvent={(node) => {
          opened = { seq: node.seq, eventType: node.eventType };
        }}
      />,
    );
    const card = live.container.querySelector<HTMLButtonElement>('.exec-node-tool .exec-node-card');
    expect(card).not.toBeNull();
    interact(() => {
      card?.click();
    });
    const open = live.container.querySelector<HTMLButtonElement>('.exec-open-event');
    expect(open).not.toBeNull();
    expect(open?.textContent).toContain('查看原始事件 #4');
    interact(() => {
      open?.click();
    });
    expect(opened).toEqual({ seq: 4, eventType: 'tool/call' });
  });

  it('filters to turns with problems and offers the way back', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph(events())} live={false} />);
    const only = [...live.container.querySelectorAll<HTMLButtonElement>('.exec-button')].find((button) =>
      button.textContent?.includes('只看异常'),
    );
    expect(only).not.toBeUndefined();
    interact(() => {
      only?.click();
    });
    expect(live.container.querySelectorAll('.exec-turn')).toHaveLength(1);

    const clean = [
      ev(10, 'turn/start', { number: 1 }, 1),
      ev(11, 'step/start', { index: 0 }, 1, 0),
      ev(12, 'step/end', { index: 0, reason: 'end_turn' }, 1, 0),
      ev(13, 'turn/end', { reason: 'completed' }, 1),
    ];
    live.rerender(<ExecutionPanel graph={buildExecutionGraph(clean)} live={false} />);
    expect(live.container.querySelectorAll('.exec-turn')).toHaveLength(0);
    const filtered = live.container.querySelector('[data-testid="execution-filtered"]');
    expect(filtered).not.toBeNull();
  });

  it('opens a subagent child from the inspect strip', () => {
    let opened: string | null = null;
    const sub = [
      ev(1, 'turn/start', { number: 1 }, 1),
      ev(2, 'step/start', { index: 0 }, 1, 0),
      ev(3, 'tool/call', { callId: 'c1', tool: 'subagent', args: {} }, 1, 0),
      ev(4, 'subagent/catalog', { childId: 's_child', name: 'reviewer', mode: 'read-only' }, 1, 0),
      ev(5, 'tool/result', { callId: 'c1', ok: true, output: 'done' }, 1, 0),
      ev(6, 'turn/end', { reason: 'completed' }, 1),
    ];
    live = mount(
      <ExecutionPanel
        graph={buildExecutionGraph(sub)}
        live={false}
        onOpenSubagent={(childId) => {
          opened = childId;
        }}
      />,
    );
    const card = live.container.querySelector<HTMLButtonElement>('.exec-node-subagent .exec-node-card');
    expect(card).not.toBeNull();
    interact(() => {
      card?.click();
    });
    const open = live.container.querySelector<HTMLButtonElement>('.exec-open-child');
    expect(open).not.toBeNull();
    interact(() => {
      open?.click();
    });
    expect(opened).toBe('s_child');
  });

  it('folds repeated same-tool calls and expands them on demand', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph(repeatedEvents())} live={false} />);
    const group = live.container.querySelector<HTMLButtonElement>('.exec-group-card');
    expect(group).not.toBeNull();
    expect(group?.textContent).toContain('repo_map × 5');
    interact(() => {
      group?.click();
    });
    expect(live.container.querySelectorAll('.exec-group-children .exec-node-tool')).toHaveLength(5);
  });

  it('switches between trajectory, timeline and structure views', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph(repeatedEvents())} live={false} />);
    expect(live.container.querySelector('[data-testid="execution-mini-timeline"]')).not.toBeNull();

    const timeline = buttonByText(live.container, '时间线');
    expect(timeline).not.toBeUndefined();
    interact(() => {
      timeline?.click();
    });
    expect(live.container.querySelector('[data-view="timeline"]')).not.toBeNull();
    expect(live.container.querySelector('[data-testid="execution-timeline"]')).not.toBeNull();

    const structure = buttonByText(live.container, '结构');
    expect(structure).not.toBeUndefined();
    interact(() => {
      structure?.click();
    });
    expect(live.container.querySelector('[data-view="structure"]')).not.toBeNull();
    expect(live.container.querySelector('[data-testid="execution-structure"]')).not.toBeNull();
  });

  it('shows the latest assistant reply under the summary and jumps to it', () => {
    let jumped: { seq: number; kind: string } | null = null;
    live = mount(
      <ExecutionPanel
        graph={buildExecutionGraph(replyEvents())}
        live={false}
        onJumpToNode={(node) => {
          jumped = { seq: node.seq, kind: node.kind };
        }}
      />,
    );
    const digest = live.container.querySelector<HTMLButtonElement>('.exec-digest');
    expect(digest).not.toBeNull();
    expect(digest?.textContent).toContain('读完了 a.txt');
    interact(() => {
      digest?.click();
    });
    expect(jumped).toEqual({ seq: 4, kind: 'llm' });
  });

  it('uses the step plan item as its title in every view', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph(plannedEvents())} live={false} />);
    expect(live.container.textContent).toContain('计划：检查仓库结构');

    const timeline = buttonByText(live.container, '时间线');
    interact(() => {
      timeline?.click();
    });
    expect(live.container.textContent).toContain('计划：检查仓库结构');

    const structure = buttonByText(live.container, '结构');
    interact(() => {
      structure?.click();
    });
    expect(live.container.textContent).toContain('计划：检查仓库结构');
  });

  it('reveals a step from the mini timeline', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph(repeatedEvents())} live={false} />);
    const bars = live.container.querySelectorAll<HTMLButtonElement>('.exec-mini-bar');
    expect(bars).toHaveLength(2);
    interact(() => {
      bars[1]?.click();
    });
    expect(live.container.querySelector('.exec-node-card-selected')).not.toBeNull();
  });

  it('puts node details in a sheet with inputs and outputs', () => {
    live = mount(<ExecutionPanel graph={buildExecutionGraph(outcomeEvents())} live={false} />);
    const card = live.container.querySelector<HTMLButtonElement>('.exec-node-tool .exec-node-card');
    expect(card).not.toBeNull();
    interact(() => {
      card?.click();
    });
    const inspect = live.container.querySelector('[data-testid="execution-inspect"]');
    expect(inspect?.classList.contains('exec-inspect-sheet')).toBe(true);
    expect(inspect?.textContent).toContain('src/a.ts');
    expect(inspect?.textContent).toContain('输入');
    expect(inspect?.textContent).toContain('输出');
  });

  it('shows a turn outcome with files and checks, plus plan context', () => {
    let openedPlan = false;
    let openedChanges: number | null = null;
    live = mount(
      <ExecutionPanel
        graph={buildExecutionGraph(outcomeEvents())}
        live={false}
        plan={{ seq: 1, items: [{ text: '实现执行页', status: 'in_progress' }] }}
        onOpenPlan={() => {
          openedPlan = true;
        }}
        onOpenChanges={(turn) => {
          openedChanges = turn;
        }}
      />,
    );
    const outcome = live.container.querySelector('[data-testid="execution-outcome-1"]');
    expect(outcome?.textContent).toContain('src/a.ts');
    expect(outcome?.textContent).toContain('npm test');
    const changes = buttonByText(live.container, '查看改动');
    expect(changes).not.toBeUndefined();
    interact(() => {
      changes?.click();
    });
    expect(openedChanges).toBe(1);
    const plan = buttonByText(live.container, '实现执行页');
    expect(plan).not.toBeUndefined();
    interact(() => {
      plan?.click();
    });
    expect(openedPlan).toBe(true);
  });
});
