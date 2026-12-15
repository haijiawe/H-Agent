// 检查点面板：六条判据，都是「这块面板只能做 fork」这条设计决定在界面上的投影。
//
//   * 没有完整轮次时是一句陈述（虚线空态），不是错误块；
//   * 有轮次时按轮次列出来，每行是「轮次 + 时间 + 这一轮改了什么」；
//   * 点分支先要一次确认，确认文案说清旧会话不改、新会话是副本；
//   * 确认后才真的调 fork(sessionId, atSeq)，参数就是那条 turn/end 的 seq；
//   * 读失败照抄后端原文，并且绝不画成「没有轮次」；
//   * 页面上不出现「回退」「撤销」「恢复」——那三个词承诺了 H 做不到的事。
import { describe, expect, it, vi } from 'vitest';
import {
  MorrowCheckpoints,
  branchPointTime,
  branchPointsFrom,
  turnLabel,
  type BranchPoint,
  type CheckpointApi,
} from './MorrowCheckpoints';
import { DEMO_PRIMARY_ID, demoModel } from '../shared/demo';
import type { CreateSessionResponse } from '../../api/core/types';
import type { Event } from '../../api/core/events';
import { interact, mount, waitFor } from '../../test/render';

const MODEL = demoModel(DEMO_PRIMARY_ID);
const SESSION = MODEL.activeSessionId ?? '';

/** 日志里一行的最小形状：信封 + 类型 + payload。turn 号写在信封上（契约 §2）。 */
function ev(seq: number, type: string, ts: number, payload?: unknown, turn?: number): Event {
  return {
    v: 1,
    seq,
    id: 'e' + String(seq),
    ts,
    session: SESSION,
    type,
    ...(turn === undefined ? {} : { turn }),
    ...(payload === undefined ? {} : { payload }),
  } as Event;
}

/**
 * 一份三轮的日志：每轮 turn/start → (第一轮还写了一个文件) → turn/end。
 * 切点因此是 3、6、9 三个 seq —— fork 的 atSeq 只能是这三个之一。
 */
const THREE_TURNS: Event[] = [
  ev(1, 'session/start', 1_760_000_000_000, { workspace: 'D:/w' }),
  ev(2, 'turn/start', 1_760_000_100_000, { number: 1 }, 1),
  ev(
    3,
    'tool/result',
    1_760_000_200_000,
    { callId: 'c1', tool: 'write_file', ok: true, meta: { path: 'src/app.ts', lines: { added: 4, removed: 1 } } },
    1,
  ),
  ev(4, 'turn/end', 1_760_000_300_000, { reason: 'completed', steps: 1 }, 1),
  ev(5, 'turn/start', 1_760_000_400_000, { number: 2 }, 2),
  ev(6, 'turn/end', 1_760_000_500_000, { reason: 'completed', steps: 0 }, 2),
  ev(7, 'turn/start', 1_760_000_600_000, { number: 3 }, 3),
  ev(8, 'turn/end', 1_760_000_700_000, { reason: 'cancelled' }, 3),
  // 半轮：只开了头没有结尾。它**不是**分支点（atSeq 落在轮次中间服务端回 400）。
  ev(9, 'turn/start', 1_760_000_800_000, { number: 4 }, 4),
];

/** 一份马上有答案的数据源。 */
function source(events: Event[], created = 's_child'): CheckpointApi {
  return {
    events: vi.fn(async () => ({ events, truncated: false })),
    fork: vi.fn(async (): Promise<CreateSessionResponse> => ({
      session: {
        id: created,
        createdAt: 1,
        updatedAt: 1,
        status: 'idle',
        lastSeq: 4,
        turns: 1,
        workspace: 'D:/w',
        model: 'm',
      },
      lastSeq: 4,
    })),
  };
}

/** 一个永远不回答的数据源：加载中那一态只能这样观察。 */
function pending(): CheckpointApi {
  return {
    events: vi.fn(() => new Promise<{ events: Event[]; truncated: boolean }>(() => undefined)),
    fork: vi.fn(async (): Promise<CreateSessionResponse> => {
      throw new Error('不该被调用');
    }),
  };
}

/** 按可见文字点一个按钮：面板里的动作按钮都靠文字找，最贴近用户动作。 */
function clickText(container: HTMLElement, label: string): void {
  const button = Array.from(container.querySelectorAll<HTMLButtonElement>('button')).find(
    (node) => (node.textContent ?? '').trim() === label,
  );
  if (button === undefined) throw new Error('missing button: ' + label);
  interact(() => button.click());
}

describe('branchPointsFrom', () => {
  it('takes one branch point per turn/end, keyed on that event\'s seq', () => {
    const points = branchPointsFrom(THREE_TURNS);
    // 三个完整的轮次 = 三个切点；4 号轮次只有 turn/start，不列。
    expect(points.map((point) => point.seq)).toEqual([4, 6, 8]);
    expect(points.map((point) => point.turn)).toEqual([1, 2, 3]);
    // 时间取 turn/end 的那一刻：切点就在那里。
    expect(points[0]?.endedAt).toBe(1_760_000_300_000);
    expect(points[0]?.startedAt).toBe(1_760_000_100_000);
    expect(points[2]?.reason).toBe('cancelled');
  });

  it('reads each turn\'s file writes from the same fold the transcript uses', () => {
    const points = branchPointsFrom(THREE_TURNS);
    expect(points[0]?.files.map((file) => file.path)).toEqual(['src/app.ts']);
    expect(points[0]?.added).toBe(4);
    expect(points[0]?.removed).toBe(1);
    // 「这一轮没改文件」是事实，不是「还没读」：空数组而不是 null。
    expect(points[1]?.files).toEqual([]);
  });

  it('lists nothing at all when every turn is still open', () => {
    expect(branchPointsFrom([ev(1, 'turn/start', 1_760_000_000_000, { number: 1 }, 1)])).toEqual([]);
    expect(branchPointsFrom([])).toEqual([]);
  });
});

describe('MorrowCheckpoints', () => {
  it('says "no complete turn yet" as a statement instead of an error block', async () => {
    const api = source([ev(1, 'turn/start', 1_760_000_000_000, { number: 1 }, 1)]);
    const view = mount(<MorrowCheckpoints model={MODEL} source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-ckpt-none') !== null);

    expect(api.events).toHaveBeenCalledWith(SESSION);
    const text = view.container.textContent ?? '';
    expect(text).toContain('这个会话还没有完整的轮次');
    // 陈述与故障必须是两个画面：画进错误块，读者会去找一个不存在的 bug。
    expect(view.container.querySelector('.mo-ckpt-error')).toBeNull();
    expect(text).not.toContain('读不到');
    view.unmount();
  });

  it('lists every complete turn, oldest first', async () => {
    const view = mount(<MorrowCheckpoints model={MODEL} source={source(THREE_TURNS)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-ckpt-row').length === 3);

    const turns = Array.from(view.container.querySelectorAll('.mo-ckpt-turn')).map(
      (node) => node.textContent ?? '',
    );
    expect(turns).toEqual(['第 1 轮', '第 2 轮', '第 3 轮']);
    const first = view.container.querySelectorAll('.mo-ckpt-row')[0]?.textContent ?? '';
    expect(first).toContain('1 个文件');
    expect(first).toContain('+4');
    // 切点是一个可以核对的数字：它必须出现在行上，读者才能对上服务端回的那一条。
    expect(first).toContain('#4');
    view.unmount();
  });

  it('asks for a confirmation before it creates anything', async () => {
    const api = source(THREE_TURNS);
    const view = mount(<MorrowCheckpoints model={MODEL} source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-ckpt-row').length === 3);

    interact(() => (view.container.querySelectorAll('.mo-ckpt-point')[1] as HTMLButtonElement).click());
    clickText(view.container, '从这里开新分支');

    // 确认条出现，而 fork 一次都还没被调 —— 这一步就是这个测试的全部意义。
    expect(view.container.querySelector('.mo-ckpt-confirm')).not.toBeNull();
    expect((api.fork as ReturnType<typeof vi.fn>).mock.calls.length).toBe(0);
    const confirmText = view.container.querySelector('.mo-ckpt-confirm-text')?.textContent ?? '';
    expect(confirmText).toContain('旧会话不会被修改');
    expect(confirmText).toContain('副本');
    view.unmount();
  });

  it('calls fork(sessionId, atSeq) with the seq of the chosen turn/end', async () => {
    const api = source(THREE_TURNS);
    const view = mount(<MorrowCheckpoints model={MODEL} source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-ckpt-row').length === 3);

    interact(() => (view.container.querySelectorAll('.mo-ckpt-point')[1] as HTMLButtonElement).click());
    clickText(view.container, '从这里开新分支');
    clickText(view.container, '确认开新分支');
    await waitFor(() => (view.container.textContent ?? '').includes('已创建'));

    // 第 2 轮那条 turn/end 的 seq 是 6：既不是轮次号，也不是列表下标。
    expect(api.fork).toHaveBeenCalledWith(SESSION, 6);
    expect((api.fork as ReturnType<typeof vi.fn>).mock.calls.length).toBe(1);
    // 分支成功必须看得见结果：点了没反应和建好了是两件事。
    expect(view.container.textContent ?? '').toContain('已创建 s_child');
    expect(view.container.querySelector('.mo-ckpt-notice')).not.toBeNull();
    view.unmount();
  });

  it('copies the backend原文 when the read fails, and never calls it "no turns"', async () => {
    const api: CheckpointApi = {
      events: vi.fn(async () => {
        throw new Error('log_read_failed: 会话日志读坏了');
      }),
      fork: vi.fn(async (): Promise<CreateSessionResponse> => {
        throw new Error('不该被调用');
      }),
    };
    const view = mount(<MorrowCheckpoints model={MODEL} source={api} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelector('.mo-ckpt-error') !== null);

    const text = view.container.textContent ?? '';
    expect(text).toContain('读不到这个会话的轮次');
    expect(text).toContain('log_read_failed: 会话日志读坏了');
    // 读失败不许画成空态：那会把「没读到」读成「没有轮次」。
    expect(view.container.querySelector('.mo-ckpt-none')).toBeNull();
    expect(text).not.toContain('还没有完整的轮次');
    view.unmount();
  });

  it('says something different while loading than when there is no turn', async () => {
    const loading = mount(<MorrowCheckpoints model={MODEL} source={pending()} onClose={() => undefined} />);
    const loadingText = loading.container.textContent ?? '';
    expect(loading.container.querySelector('.mo-ckpt-loading')?.textContent).toContain('正在读取轮次');
    expect(loading.container.querySelector('.mo-ckpt-none')).toBeNull();
    expect(loadingText).not.toContain('还没有完整的轮次');
    loading.unmount();

    const none = mount(<MorrowCheckpoints model={MODEL} source={source([])} onClose={() => undefined} />);
    await waitFor(() => none.container.querySelector('.mo-ckpt-none') !== null);
    expect(none.container.querySelector('.mo-ckpt-loading')).toBeNull();
    none.unmount();
  });

  it('never says 回退 / 撤销 / 恢复 anywhere on the page', async () => {
    // 这三个词承诺了删掉后面的轮次、把文件改回旧内容 —— H 两件都不做。
    const view = mount(<MorrowCheckpoints model={MODEL} source={source(THREE_TURNS)} onClose={() => undefined} />);
    await waitFor(() => view.container.querySelectorAll('.mo-ckpt-row').length === 3);
    interact(() => (view.container.querySelectorAll('.mo-ckpt-point')[0] as HTMLButtonElement).click());
    clickText(view.container, '从这里开新分支');
    const text = view.container.textContent ?? '';
    for (const word of ['回退', '撤销', '恢复']) {
      expect(text).not.toContain(word);
    }
    // 正面的一句话必须在：措辞是「开新分支」，不是「回到某一轮」。
    expect(text).toContain('开新分支');
    view.unmount();
  });

  it('has nothing to read without an active session, and asks nobody', () => {
    const api = source(THREE_TURNS);
    const view = mount(
      <MorrowCheckpoints model={{ ...MODEL, activeSessionId: null }} source={api} onClose={() => undefined} />,
    );
    // 没有会话就没有日志：一个请求也不发。
    expect((api.events as ReturnType<typeof vi.fn>).mock.calls.length).toBe(0);
    expect(view.container.textContent ?? '').toContain('没有选中的会话');
    view.unmount();
  });

  it('keeps the panel root in the shape every non-canvas panel uses', () => {
    let closed = 0;
    const view = mount(
      <MorrowCheckpoints
        model={MODEL}
        source={source(THREE_TURNS)}
        onClose={() => {
          closed += 1;
        }}
      />,
    );
    expect(view.container.querySelector('section.mo-canvas-track')?.getAttribute('aria-label')).toBe('检查点');
    interact(() => (view.container.querySelector('.mo-canvas-close') as HTMLButtonElement).click());
    expect(closed).toBe(1);
    view.unmount();
  });
});

describe('checkpoint labels', () => {
  it('names a turn the way the transcript does', () => {
    expect(turnLabel(1)).toBe('第 1 轮');
    expect(turnLabel(12)).toBe('第 12 轮');
  });

  it('puts the end of the turn on the row, because the cut is made there', () => {
    const point: BranchPoint = {
      turn: 2,
      seq: 6,
      startedAt: 1_760_000_400_000,
      endedAt: 1_760_000_500_000,
      reason: 'completed',
      files: [],
      added: 0,
      removed: 0,
    };
    // 有结束时刻就用它；没有（半轮的日志）才退回开始时刻 —— 切点跟着结束走。
    expect(branchPointTime(point)).not.toBe('');
    expect(branchPointTime({ ...point, endedAt: null })).not.toBe('');
    // 两个时刻都没有时给空串而不是「Invalid Date」。
    expect(branchPointTime({ ...point, endedAt: null, startedAt: null })).toBe('');
  });
});
