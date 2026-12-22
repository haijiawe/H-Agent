// End-to-end check of the thing the milestone is graded on: with 5,000
// transcript rows, the DOM contains a window, not 5,000 nodes.
//
// jsdom has no layout, so clientHeight is stubbed for the scroll container. That
// is the only fake here: the virtualizer math, the row projection and the React
// tree are real.
import { act } from 'react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { AgentClient } from '../../api/core/client';
import type { EventEnvelope } from '../../api/core/events';
import { RowAccumulator, compressedBlocks, projectRows } from '../../state/transcript/rows';
import type { Row } from '../../state/transcript/rows';
import { preferencesStore } from '../../state/preferences/preferences';
import { pluginRuntime } from '../../plugins/runtime';
import { Transcript, emptyStateOf, flowGapBefore } from './Transcript';
import { interact, mount } from '../../test/render';

const VIEWPORT = 600;

function userEvent(seq: number): EventEnvelope {
  return {
    v: 1,
    seq,
    id: `evt-${String(seq)}`,
    ts: 1_700_000_000_000 + seq,
    session: 'sess-1',
    type: 'user/message',
    payload: { text: `message number ${String(seq)}` },
  };
}

function rowsOf(count: number): { rows: ReturnType<RowAccumulator['rows']['slice']>; rowKeys: string[] } {
  const accumulator = new RowAccumulator();
  for (let seq = 1; seq <= count; seq += 1) accumulator.push(userEvent(seq));
  return { rows: accumulator.rows, rowKeys: accumulator.rowKeys() };
}

beforeEach(() => {
  // Pretend this element has a viewport; jsdom reports 0 for everything.
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get(this: HTMLElement) {
      return this.classList.contains('transcript') ? VIEWPORT : 0;
    },
  });
});

describe('Transcript virtualization', () => {
  it('renders a bounded window of 5,000 rows', () => {
    const { rows, rowKeys } = rowsOf(5000);
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} />);

    const rendered = view.container.querySelectorAll('.row-wrap');
    // 600px viewport / 48px estimate = ~13 rows, plus one screen of overscan
    // above and below: bounded, and far below 5,000.
    expect(rendered.length).toBeGreaterThan(0);
    expect(rendered.length).toBeLessThan(60);

    // The scroll height still describes all 5,000 rows.
    const inner = view.container.querySelector('.transcript-inner') as HTMLElement | null;
    expect(inner).not.toBeNull();
    expect(Number.parseFloat(inner?.style.height ?? '0')).toBe(5000 * 48);
    view.unmount();
  });

  it('keeps the window bounded as the transcript grows', () => {
    const first = rowsOf(500);
    const view = mount(<Transcript rows={first.rows} rowKeys={first.rowKeys} />);
    const initial = view.container.querySelectorAll('.row-wrap').length;

    // Re-project a longer transcript and re-render: still one window.
    const grown = rowsOf(5000);
    view.rerender(<Transcript rows={grown.rows} rowKeys={grown.rowKeys} />);
    const rendered = view.container.querySelectorAll('.row-wrap').length;
    expect(rendered).toBeLessThan(60);
    expect(rendered).toBeGreaterThan(0);
    expect(initial).toBeLessThan(60);
    view.unmount();
  });

  it('shows the empty hint when there is nothing to render', () => {
    const view = mount(<Transcript rows={[]} rowKeys={[]} emptyHint="正在等待第一个事件…" />);
    expect(view.container.textContent).toContain('正在等待第一个事件…');
    view.unmount();
  });
});

// ---------------------------------------------------------------------------
// 过程可见性三档
//
// 断言的是「哪个 kind 被画出来了」，不是每一行的细节：档位改的是画不画，行本身
// 由 TranscriptRow 的测试与 rows.test.tsx 的投影测试各自守。
// ---------------------------------------------------------------------------

const BLOCK_ID = 'd'.repeat(32);

/** 一份同时含九种 Row kind 的最小日志：brief 5 行、standard 7 行、verbose 10 行。 */
function mixedEvents(): EventEnvelope[] {
  const at = (seq: number, type: string, payload: unknown, turn?: number): EventEnvelope => ({
    v: 1,
    seq,
    id: `evt-${String(seq)}`,
    ts: 1_700_000_000_000 + seq,
    session: 'sess-1',
    type,
    payload,
    ...(turn === undefined ? {} : { turn }),
  });
  return [
    at(1, 'user/message', { text: 'hello' }),
    at(2, 'turn/start', { number: 1 }, 1),
    at(3, 'assistant/message', { text: 'hi' }),
    at(4, 'tool/call', { callId: 'call-1', tool: 'read_file', args: { path: 'a.ts' } }),
    at(5, 'step/start', { step: 1 }),
    at(6, 'approval/request', { approvalId: 'appr-1', callId: 'call-1', tool: 'read_file', args: { path: 'a.ts' } }),
    at(7, 'compaction/summary', { summary: 'a summary' }),
    at(8, 'context/compressed', { blockId: BLOCK_ID, from: 3, to: 3, summary: 's', messages: 1 }),
    at(9, 'error', { message: 'boom', code: 'internal' }),
    at(10, 'turn/end', {}),
  ];
}

function mixedRows(): { rows: ReturnType<RowAccumulator['rows']['slice']>; rowKeys: string[] } {
  const accumulator = new RowAccumulator();
  for (const event of mixedEvents()) accumulator.push(event);
  return { rows: accumulator.rows, rowKeys: accumulator.rowKeys() };
}

/** kind → 该 kind 的行视图的根类名。顺序就是断言里期望的顺序。 */
const KIND_SELECTORS: readonly (readonly [string, string])[] = [
  ['user', '.row-user'],
  ['assistant', '.row-assistant'],
  ['tool', '.row-tool'],
  ['approval', '.row-approval'],
  ['summary', '.row-summary'],
  ['compressed', '.row-compressed'],
  ['error', '.row-error'],
  ['turn', '.row-turn'],
  ['event', '.row-event'],
];

/**
 * 这一行是不是被收在一条收起的过程组里。
 *
 * DSH 的 ChatGroupSeat 与它自己的动效引擎一致：收起时 body 仍留在树里，
 * 只是高度收掉。我们没有搬那个引擎，用 chat.css 的一条替身规则收，所以在
 * jsdom 里（不加载样式表）能查到、在浏览器里看不见。判断「读者看得见什么」
 * 要顺着 aria-expanded 走，而不是看节点在不在 DOM 里。
 */
function insideCollapsedProcess(element: Element): boolean {
  const group = element.closest('[data-step-process]');
  if (group === null) return false;
  const head = group.querySelector('button[aria-expanded]');
  return head?.getAttribute('aria-expanded') !== 'true';
}

function kindsIn(container: HTMLElement): string[] {
  return KIND_SELECTORS.filter(([, selector]) =>
    [...container.querySelectorAll(selector)].some((element) => !insideCollapsedProcess(element)),
  ).map(([kind]) => kind);
}

function pressed(container: HTMLElement, detail: string): boolean | undefined {
  return (
    container
      .querySelector(`[data-testid="transcript-detail-${detail}"]`)
      ?.getAttribute('aria-pressed') === 'true'
  );
}

describe('Transcript process detail', () => {
  const ROW_HEIGHT = 48;

  beforeEach(() => {
    // 单例是模块级的：上一个用例把它推到 verbose，这一个必须从默认档开始。
    preferencesStore().reset();
    // jsdom 没有布局，getBoundingClientRect 一律是 0，而虚拟化器会把这个 0 当成
    // 真的量到了：一旦行集变了（换档就是），高度全塌成 0，窗口只剩最小 overscan
    // 的那两行。这里把行高报成与估算值一致的值，换档后"还剩几行"才是确定的
    // 数量关系；真实浏览器里这是量出来的数字。只在下面的用例里生效，用完就删。
    Object.defineProperty(HTMLElement.prototype, 'getBoundingClientRect', {
      configurable: true,
      value(this: HTMLElement) {
        const height = this.classList.contains('row-wrap') ? ROW_HEIGHT : 0;
        return {
          x: 0,
          y: 0,
          top: 0,
          left: 0,
          right: 0,
          bottom: height,
          width: 0,
          height,
          toJSON: () => ({}),
        } as DOMRect;
      },
    });
  });

  afterEach(() => {
    preferencesStore().reset();
    // HTMLElement 自己没有这个方法，删掉这一层就回到 Element 上的原实现。
    Reflect.deleteProperty(HTMLElement.prototype, 'getBoundingClientRect');
  });

  it('brief 只画正文与必须知道的行', () => {
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="brief" />);

    expect(kindsIn(view.container)).toEqual(['user', 'assistant', 'approval', 'compressed', 'error']);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(5);
    // 收起多少行要说出来，否则看起来像日志里本来就没有这些过程。
    expect(view.container.textContent).toContain('已收起 5 行过程记录');
    view.unmount();
  });

  it('standard 把工具折成一条过程，过程头可展开，turn 边界只作结构', () => {
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="standard" />);

    // 工具卡收在过程组里，读者看到的是那条过程头。
    expect(kindsIn(view.container)).toEqual(['user', 'assistant', 'approval', 'compressed', 'error']);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(6);
    const process = view.container.querySelector('[data-step-process]');
    expect(process).not.toBeNull();
    expect(process?.querySelector('button[aria-expanded]')?.textContent).toContain('读取文件');
    // turn/start、turn/end、step/start、summary 四行收起（turn 行只剩结构作用）。
    expect(view.container.textContent).toContain('已收起 4 行过程记录');

    // 工具行一直在树里（DSH 的原件不卸载 body），收起是样式层的事；
    // 展开之后它才计入「读者看得见」那一组。
    expect(kindsIn(view.container)).not.toContain('tool');
    const head = process?.querySelector<HTMLButtonElement>('button[aria-expanded]');
    interact(() => {
      head?.click();
    });
    expect(head?.getAttribute('aria-expanded')).toBe('true');
    expect(kindsIn(view.container)).toContain('tool');
    view.unmount();
  });

  it('verbose 画出全部，包括未知与步骤事件', () => {
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="verbose" />);

    expect(kindsIn(view.container)).toEqual([
      'user',
      'assistant',
      'tool',
      'approval',
      'summary',
      'compressed',
      'error',
      'turn',
      'event',
    ]);
    // 9 个条目，不是 10 行：工具卡与 step/start 折在同一条过程里。
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(9);
    expect(pressed(view.container, 'verbose')).toBe(true);
    view.unmount();
  });

  it('换档不丢行：切回详细时每一行都回来，rows 一直是同一份', () => {
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="standard" />);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(6);

    view.rerender(<Transcript rows={rows} rowKeys={rowKeys} detail="verbose" />);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(9);
    // 被收起的两种行现在都在：数据从来没离开过 rows。
    expect(view.container.querySelectorAll('.row-summary')).toHaveLength(1);
    expect(view.container.querySelectorAll('.row-event')).toHaveLength(1);

    view.rerender(<Transcript rows={rows} rowKeys={rowKeys} detail="brief" />);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(5);

    view.rerender(<Transcript rows={rows} rowKeys={rowKeys} detail="verbose" />);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(9);
    expect(rows).toHaveLength(10);
    expect(rowKeys).toHaveLength(10);
    view.unmount();
  });

  it('没传 detail 时跟随偏好单例，默认是标准档', () => {
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} />);

    expect(preferencesStore().getSnapshot().process).toBe('standard');
    expect(pressed(view.container, 'standard')).toBe(true);
    expect(pressed(view.container, 'brief')).toBe(false);
    // 标准档把工具折在过程里：过程头收起，工具行要展开才看得见。
    const head = view.container.querySelector('[data-step-process] button[aria-expanded]');
    expect(head).not.toBeNull();
    expect(head?.getAttribute('aria-expanded')).toBe('false');
    expect(kindsIn(view.container)).not.toContain('tool');
    expect(view.container.querySelector('.row-summary')).toBeNull();
    view.unmount();
  });

  it('分段控件是可聚焦的按钮，点了真的改偏好，画面跟着改档', () => {
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} />);

    const group = view.container.querySelector('[role="group"]');
    expect(group?.getAttribute('aria-label')).toBe('过程可见性');

    const verboseButton = view.container.querySelector('[data-testid="transcript-detail-verbose"]');
    expect(verboseButton?.tagName).toBe('BUTTON');
    expect(verboseButton?.getAttribute('type')).toBe('button');

    interact(() => {
      (verboseButton as HTMLElement).click();
    });
    expect(preferencesStore().getSnapshot().process).toBe('verbose');
    expect(pressed(view.container, 'verbose')).toBe(true);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(9);

    const briefButton = view.container.querySelector('[data-testid="transcript-detail-brief"]');
    interact(() => {
      (briefButton as HTMLElement).click();
    });
    expect(preferencesStore().getSnapshot().process).toBe('brief');
    expect(pressed(view.container, 'brief')).toBe(true);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(5);
    expect(view.container.querySelector('.row-tool')).toBeNull();
    view.unmount();
  });

  it('传了 detail 就以 prop 为准，没传时回落到偏好', () => {
    preferencesStore().setProcess('verbose');
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="brief" />);

    // 偏好说 verbose，prop 说 brief：画的是 brief，控件也标 brief。
    expect(preferencesStore().getSnapshot().process).toBe('verbose');
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(5);
    expect(pressed(view.container, 'brief')).toBe(true);

    // 去掉 prop 之后立刻回到偏好那一档：同一个组件、同一份 rows。
    view.rerender(<Transcript rows={rows} rowKeys={rowKeys} />);
    expect(view.container.querySelectorAll('.row-wrap')).toHaveLength(9);
    expect(pressed(view.container, 'verbose')).toBe(true);
    view.unmount();
  });

  it('有事件但还没有消息时，说的是会话还没消息，不是档位藏了内容', () => {
    const accumulator = new RowAccumulator();
    for (const event of [
      { v: 1, seq: 1, id: 'evt-1', ts: 1_700_000_000_001, session: 'sess-1', type: 'step/start', payload: { step: 1 } },
      { v: 1, seq: 2, id: 'evt-2', ts: 1_700_000_000_002, session: 'sess-1', type: 'llm/call', payload: {} },
    ] as EventEnvelope[]) {
      accumulator.push(event);
    }
    const view = mount(
      <Transcript rows={accumulator.rows} rowKeys={accumulator.rowKeys()} detail="standard" emptyHint="正在等待第一个事件…" />,
    );

    // 只有过程事件、没有任何 user/assistant：这是「还没人说话」，不是档位藏内容。
    const empty = view.container.querySelector('[data-testid="transcript-no-messages"]');
    expect(empty).not.toBeNull();
    expect(empty?.textContent).toContain('这个会话还没有消息');
    expect(view.container.querySelector('[data-testid="transcript-detail-empty"]')).toBeNull();
    // 空会话的文案不能在这里出现：那是另一件事（日志真的空）。
    expect(view.container.textContent).not.toContain('正在等待第一个事件…');
    view.unmount();
  });

  it('日志真的空时仍然说空会话，而不是档位没内容', () => {
    const view = mount(<Transcript rows={[]} rowKeys={[]} emptyHint="正在等待第一个事件…" detail="brief" />);
    expect(view.container.textContent).toContain('正在等待第一个事件…');
    expect(view.container.querySelector('[data-testid="transcript-detail-empty"]')).toBeNull();
    expect(view.container.querySelector('[data-testid="transcript-no-messages"]')).toBeNull();
    view.unmount();
  });

  it('阅读列行距落在行盒内：首行 16、响应段 12、同组 4、末行底部 16', () => {
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="verbose" />);
    const wraps = [...view.container.querySelectorAll('.row-wrap')] as HTMLElement[];
    // 9 个条目：工具与 event（step/start）折成一条过程后，行数比 10 少一。
    expect(wraps).toHaveLength(9);
    // 顺序：user turn/start assistant [tool+event] approval summary compressed error turn/end
    expect(wraps[0]?.style.paddingTop).toBe('16px'); // 首条顶部留白
    expect(wraps[2]?.style.paddingTop).toBe('16px'); // turn→assistant 取较大权重 16
    expect(wraps[3]?.style.paddingTop).toBe('12px'); // assistant→过程首行（tool）响应段 12
    expect(wraps[4]?.style.paddingTop).toBe('4px'); // 过程末行（event）→approval 同组 4
    expect(wraps[8]?.style.paddingTop).toBe('16px'); // error→turn/end 过程段 16
    expect(wraps[8]?.style.paddingBottom).toBe('16px'); // 末条底部留白
    expect(wraps[0]?.style.paddingBottom).toBe(''); // 非末行不补底部
    view.unmount();
  });

  it('data-detail 把生效档位暴露给 CSS（ToolCard 标记靠它隐藏）', () => {
    const { rows, rowKeys } = mixedRows();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="standard" />);
    expect(view.container.querySelector('.transcript-shell')?.getAttribute('data-detail')).toBe('standard');
    view.rerender(<Transcript rows={rows} rowKeys={rowKeys} detail="verbose" />);
    expect(view.container.querySelector('.transcript-shell')?.getAttribute('data-detail')).toBe('verbose');
    view.unmount();
  });

  it('精简/标准收起审批调用 id 与压缩序号，详细才画', () => {
    const { rows, rowKeys } = mixedRows();
    const verbose = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="verbose" />);
    expect(verbose.container.querySelector('.row-approval')?.textContent).toContain('call-1');
    expect(verbose.container.querySelector('.row-compressed')?.textContent).toContain('序号 3..3');
    verbose.unmount();

    const standard = mount(<Transcript rows={rows} rowKeys={rowKeys} detail="standard" />);
    // 审批行里不再有调用 id（ToolCard 的 id 是另一处，靠 CSS 隐藏，不在此断言）。
    expect(standard.container.querySelector('.row-approval')?.textContent).not.toContain('call-1');
    const compressed = standard.container.querySelector('.row-compressed')?.textContent ?? '';
    expect(compressed).not.toContain('序号');
    expect(compressed).toContain('摘要已替换（1 条记录）');
    standard.unmount();
  });
});

describe('Transcript folded rows', () => {
  const BLOCK = 'c'.repeat(32);

  function rowsWithBlock(): ReturnType<typeof rowsOf> {
    const events: EventEnvelope[] = [
      userEvent(1),
      userEvent(2),
      userEvent(3),
      {
        v: 1,
        seq: 4,
        id: 'evt-4',
        ts: 1_700_000_000_004,
        session: 'sess-1',
        type: 'context/compressed',
        payload: { blockId: BLOCK, from: 2, to: 2, summary: 'a summary', messages: 1 },
      },
    ];
    // The same two steps the store runs per flush: push the new events, then
    // hand the accumulator the block list it derives from the whole log.
    const accumulator = new RowAccumulator();
    for (const event of events) accumulator.push(event);
    accumulator.setBlocks(compressedBlocks(events));
    return { rows: accumulator.rows, rowKeys: accumulator.rowKeys() };
  }

  it('marks the rows the model cannot see and names the block on the wrapper', () => {
    const { rows, rowKeys } = rowsWithBlock();
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} />);

    const folded = [...view.container.querySelectorAll('.row-wrap.row-folded')];
    expect(folded).toHaveLength(1);
    expect(folded[0]?.getAttribute('data-folded-by')).toBe(BLOCK);
    expect(folded[0]?.getAttribute('title')).toBe(`该行被块 ${BLOCK} 从模型中隐藏`);

    // The neighbouring rows, and the note describing the block, are untouched.
    const wrappers = [...view.container.querySelectorAll('.row-wrap')];
    const unfolded = wrappers.filter((node) => !node.classList.contains('row-folded'));
    expect(unfolded.map((node) => node.getAttribute('title'))).toEqual(unfolded.map(() => null));
    expect(view.container.querySelector('.row-compressed')?.closest('.row-wrap')?.classList.contains('row-folded')).toBe(false);
    view.unmount();
  });
});

// ---------------------------------------------------------------------------
// 空态判据与行距是纯函数：单独钉住，不依赖虚拟化窗口或 jsdom 布局。
// ---------------------------------------------------------------------------

function pureEnvelope(seq: number, type: string, payload: unknown): EventEnvelope {
  return { v: 1, seq, id: `evt-${String(seq)}`, ts: 1_700_000_000_000 + seq, session: 'sess-1', type, payload };
}

describe('emptyStateOf', () => {
  it('日志没有事件 → no-events', () => {
    expect(emptyStateOf([], 0)).toBe('no-events');
  });

  it('有事件但没有 user/assistant → no-messages', () => {
    const rows = projectRows([pureEnvelope(1, 'step/start', { step: 1 }), pureEnvelope(2, 'llm/call', {})], []);
    expect(emptyStateOf(rows, 0)).toBe('no-messages');
  });

  it('有消息但当前档位全收起 → detail-hidden（钉住语义，即便三档下不可达）', () => {
    const rows = projectRows([pureEnvelope(1, 'user/message', { text: 'hi' })], []);
    // user/assistant 三档都可见，真实组件里 shownCount 不会为 0；这里合成 0
    // 只为钉住「有消息却被全藏」该说哪句话。
    expect(emptyStateOf(rows, 0)).toBe('detail-hidden');
  });

  it('有要画的行 → null（不是空态）', () => {
    const rows = projectRows([pureEnvelope(1, 'user/message', { text: 'hi' })], []);
    expect(emptyStateOf(rows, 1)).toBeNull();
  });
});

describe('flowGapBefore', () => {
  const rows = projectRows(
    [
      pureEnvelope(1, 'user/message', { text: 'hi' }),
      pureEnvelope(2, 'assistant/message', { text: 'yo' }),
      pureEnvelope(3, 'tool/call', { callId: 'c1', tool: 'read_file', args: {} }),
      pureEnvelope(4, 'turn/end', {}),
      pureEnvelope(5, 'step/start', { step: 1 }),
    ],
    [],
  );
  const of = (kind: Row['kind']): Row => {
    const row = rows.find((r) => r.kind === kind);
    if (row === undefined) throw new Error(`missing ${kind}`);
    return row;
  };

  it('首行没有前驱 → 16（顶部留白）', () => {
    expect(flowGapBefore(undefined, of('user'))).toBe(16);
  });

  it('同组过程行 → 4', () => {
    expect(flowGapBefore(of('tool'), of('event'))).toBe(4);
  });

  it('响应段前后 → 12', () => {
    expect(flowGapBefore(of('assistant'), of('tool'))).toBe(12);
    expect(flowGapBefore(of('tool'), of('assistant'))).toBe(12);
    expect(flowGapBefore(of('assistant'), of('assistant'))).toBe(12);
  });

  it('用户新请求与轮边界 → 16，取两侧较大权重', () => {
    expect(flowGapBefore(of('user'), of('assistant'))).toBe(16);
    expect(flowGapBefore(of('turn'), of('tool'))).toBe(16);
    expect(flowGapBefore(of('tool'), of('turn'))).toBe(16);
  });
});

// ---------------------------------------------------------------------------
// 直播中的会话（真机抓到的缺陷）：store 发布的是 RowAccumulator 内部那个数组，
// 新事件 push 进去，数组身份不变。分组结果如果只按 rows 的身份记忆，画面就永远
// 停在空态——日志 17 行、界面一句「都收在更细的档位里」。这条钉住的是新鲜度信号
// rowKeys：同一次 rows 身份、只换 rowKeys，也必须画出刚到的消息。
// ---------------------------------------------------------------------------
describe('直播中的会话', () => {
  it('就地追加后，同一次 rows 身份也立刻画出新行', () => {
    const accumulator = new RowAccumulator();
    const rows = accumulator.rows;
    const view = mount(<Transcript rows={rows} rowKeys={accumulator.rowKeys()} />);
    expect(view.container.querySelector('.row-user')).toBeNull();

    accumulator.push(userEvent(1));
    // 这就是 store 每次 flush 发布的东西：同一个数组，新的 key 列表。
    expect(accumulator.rows).toBe(rows);

    view.rerender(<Transcript rows={rows} rowKeys={accumulator.rowKeys()} />);
    expect(view.container.querySelector('.row-user')).not.toBeNull();
    expect(view.container.textContent).toContain('message number 1');
    view.unmount();
  });

  it('原生插件可通过 conversation.user.text 接管用户正文渲染', async () => {
    let dispose: (() => void) | undefined;
    await pluginRuntime.registerModule(
      { id: 'user-text-demo', name: 'User text demo', version: '1.0.0' },
      { baseUrl: 'http://127.0.0.1:1' } as unknown as AgentClient,
      {
        activate(ctx) {
          dispose = ctx.registerSlot('conversation.user.text', {
            id: 'takeover',
            render(props) {
              return <span className="plugin-user-text">plugin:{String(props.text)}</span>;
            },
          });
        },
      },
    );
    const { rows, rowKeys } = rowsOf(1);
    const view = mount(<Transcript rows={rows} rowKeys={rowKeys} />);
    expect(view.container.querySelector('.plugin-slot-conversation-user-text')).not.toBeNull();
    expect(view.container.querySelector('.plugin-user-text')?.textContent).toBe('plugin:message number 1');
    expect(view.container.textContent).not.toContain('message number 1message number 1');
    act(() => {
      dispose?.();
    });
    view.unmount();
  });
});