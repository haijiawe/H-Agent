// The virtualized transcript.
//
// Per docs/02-architecture.md §10.1.1 only the viewport plus one screen of
// overscan is in the DOM, whatever the transcript length. The math lives in
// ./virtual/virtualizer.ts; this component owns the three things a DOM
// virtualizer must do for it:
//
//   1. Feed the height of every rendered row back into the measurement cache
//      after commit, and keep the scroll position still when a row above the
//      viewport changes height.
//   2. Stay pinned to the bottom while the agent streams, but stop doing that
//      the moment the user scrolls up (otherwise the view fights the reader).
//   3. Restore the reading position when older events are prepended (history
//      paging): the anchor is captured before the row set changes.
//
// 过程可见性（brief / standard / verbose）是**画不画**的问题，不是数据的问题：
// rows 一行不少地留着，过滤只发生在渲染这一侧（rowsForDetail），换档不重投影、
// 不改 key，切回 verbose 时全部行立刻回来。
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { PROCESS_DETAILS, preferencesStore } from '../../state/preferences/preferences';
import type { ProcessDetail } from '../../state/preferences/preferences';
import type { Row } from '../../state/transcript/rows';
import { chatFlow, entryFirstRow, entryLastRow, railItemsOf } from '../../state/transcript/chatEntries';
import { Virtualizer } from './virtual/virtualizer';
import { ChatFlowEntry } from './ChatFlow';
import type { TurnChangeTurn } from '../../state/transcript/turnChanges';
import { t } from './chatSeats';
import { TurnNavigator } from '../../vendor/chat/chat/TurnNavigator';
import type { TurnRailItem } from '../../vendor/chat/chat/turn-rail-items';
import '../../styles/chat/transcript.css';
import { collapsedProcessText, t as tx } from '../../i18n';


export interface TranscriptProps {
  rows: Row[];
  rowKeys: readonly string[];
  /** Shown when the transcript is empty. */
  emptyHint?: string;
  /**
   * 过程可见性档位。传了就用它，没传就读 preferencesStore() 那个单例。
   *
   * 优先级是刻意的：调用方（测试、或将来某个只读回放视图）要能钉死一档，而不被
   * 用户上次在设置页里的选择改掉；没传时才跟随用户的偏好。传了 prop 时控件仍然
   * 把点击写进偏好（用户的选择不该白丢），但画面以 prop 为准——两者都指同一件事
   * 时自然没有差别，接线时若不希望出现这个差别，就不要传固定值。
   */
  detail?: ProcessDetail;
  /** Per-turn writes; the fallback container draws the same turn-footer row. */
  turnChanges?: readonly TurnChangeTurn[];
  /** Open the dock's per-turn list; omitted when there is no dock or no room. */
  onOpenChanges?: (turn: number) => void;
}

/** 三个档位在控件上的中文名。放这里而不是 preferences.ts：那是持久化层，不配拥有文案。 */
const DETAIL_LABEL: Record<ProcessDetail, string> = {
  brief: 'settings.process.brief.title',
  standard: 'settings.process.standard.title',
  verbose: 'settings.process.verbose.title',
};

/** 悬停时说明这一档收起了什么——用户不该靠点一遍才知道。 */
const DETAIL_HINT: Record<ProcessDetail, string> = {
  brief: 'dyn.25a5e476e9',
  standard: 'dyn.ee4c6c750c',
  verbose: 'dyn.f07cae70ad',
};

/**
 * 空态分三种事实，各说各的话（任务书 fix-chatcol）：
 *   no-events      日志里一行事件都没有——会话还没开始。
 *   no-messages    有事件，但没有任何 user/assistant 消息——比如只写了
 *                  session/start。这不是「档位藏了内容」，是确实还没人说话。
 *   detail-hidden  有消息，但当前档位把它们全收起了——切到详细能看到。
 * 合成一句「没有内容」会让用户以为会话坏了，所以判据钉死这三种。
 * shownCount 是过滤后真正会画的行数；rows 是投影出的全部行。
 */
export function emptyStateOf(
  rows: readonly Row[],
  shownCount: number,
): 'no-events' | 'no-messages' | 'detail-hidden' | null {
  if (rows.length === 0) return 'no-events';
  if (shownCount > 0) return null;
  const hasMessage = rows.some((row) => row.kind === 'user' || row.kind === 'assistant');
  return hasMessage ? 'detail-hidden' : 'no-messages';
}

/**
 * 阅读列的分级行距权重（px），取自 DSH chat 的 flow gap：同组过程行 4，
 * 响应段（assistant）12，过程段/轮边界（turn）与用户新请求 16。
 */
function gapWeight(row: Row): number {
  switch (row.kind) {
    case 'user':
      return 16;
    case 'assistant':
      return 12;
    case 'turn':
      return 16;
    default:
      return 4;
  }
}

/**
 * 两行之间取较大权重：响应段前后都是 12、轮边界前后都是 16、同组过程行 4。
 * 首行没有前驱，返回 16 当作阅读列顶部留白。
 *
 * 这个值必须落在 .row-wrap 的 padding 上（border-box 内），虚拟化器量行高时
 * 才量得到；用 margin 会塌出盒外，测高与贴底/锚定就会算错。steering 批次的
 * 44px 在 h 没有对应的 row kind，无挂点，见交接 open。
 */
export function flowGapBefore(prev: Row | undefined, cur: Row): number {
  if (prev === undefined) return 16;
  return Math.max(gapWeight(prev), gapWeight(cur));
}

export function Transcript({ rows, rowKeys, emptyHint, detail, turnChanges, onOpenChanges }: TranscriptProps) {
  // 行的 key 不再直接喂给虚拟化器：分组后虚拟化的单位是条目，key 由 chatFlow
  // 生成（过程条目的 key 由本轮第一条工具决定，追加工具不换 key）。但 rowKeys
  // 仍然被用着——它是上面那个 memo 的新鲜度信号。
  const store = preferencesStore();
  // 订阅而不是读一次：设置页与顶部控件都在改同一份偏好，改完必须立刻反映到这里。
  const preferred = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot).process;
  const effective = detail ?? preferred;

  // 只在这里过滤与分组。
  //
  // 虚拟化的单位是**条目**而不是行：一轮的工具调用折成一条可展开的过程，读者
  // 看到的是「过程 → 回答」。分组逻辑在 state/transcript/chatEntries.ts，那里也负责算出
  // 「这一档收起了几行」，所以这里的 hidden 不再自己数。
  //
  // 依赖里的 rowKeys 是**新鲜度信号**，不是数据：rows 本身是 RowAccumulator 内部
  // 那个数组，新事件是 push 进去的，数组身份永远不变（真机实测过：会话跑完、日志
  // 17 行，画面却停在空态，因为 memo 认为 rows 没变）。rowKeys 每次 accumulator
  // 发生变化都会重建（push/setDeltas 清掉 composedKeys），所以它的身份恰好就是
  // 「行集变过一次」的计数器；漏掉它，直播中的会话就永远画不出第一条消息。
  const flow = useMemo(() => chatFlow(rows, effective), [rows, rowKeys, effective]);
  const changeByTurn = useMemo(
    () => new Map((turnChanges ?? []).map((turn) => [turn.turn, turn] as const)),
    [turnChanges],
  );
  const entryKeys = useMemo(() => flow.entries.map((entry) => entry.key), [flow]);
  const hidden = flow.hidden;

  const scrollRef = useRef<HTMLDivElement | null>(null);
  // 轨道量的是 .transcript-stage 的高度——它和滚动区完全重合，所以量一次
  // 就够，不必再减标题条或输入框。
  const stageRef = useRef<HTMLDivElement | null>(null);
  const nodesRef = useRef(new Map<string, HTMLElement>());
  const virtualizerRef = useRef<Virtualizer | null>(null);
  if (virtualizerRef.current === null) {
    virtualizerRef.current = new Virtualizer({ estimateRowHeight: 48, overscanScreens: 1 });
  }
  const virtualizer = virtualizerRef.current;
  const [, forceRender] = useState(0);
  const [stuck, setStuck] = useState(true);

  // 轨道（DSH TurnNavigator）不知道自己在多高的容器里，它读两个 CSS 变量：
  // --chat-conversation-viewport-height 与 --chat-composer-height。DSH 由
  // use-chat-viewport 发布这两个数，我们只搬了轨道、没搬那套钩子，所以在这里
  // 量一次真实高度写进去。写入用 CSS 变量而不是 React state：改一个几何数字
  // 不该让整条转录重渲染。
  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (stage === null) return;
    const sync = (): void => {
      stage.style.setProperty('--chat-conversation-viewport-height', `${String(stage.clientHeight)}px`);
      // 输入框不在这一层里，被减数是 0——轨道的中线就该是滚动区的中线。
      stage.style.setProperty('--chat-composer-height', '0px');
    };
    sync();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(sync);
    observer.observe(stage);
    return () => { observer.disconnect(); };
  }, []);

  // The viewport is the scroll container; a window resize changes it.
  useEffect(() => {
    const element = scrollRef.current;
    if (element === null) return;
    virtualizer.setViewport(element.clientHeight);
    // The first render computed the window against a viewport of 0, so it had
    // no rows to show; re-render once the real height is known.
    forceRender((value) => value + 1);
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      virtualizer.setViewport(element.clientHeight);
      forceRender((value) => value + 1);
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
    };
  }, [virtualizer]);

  const onScroll = useCallback(() => {
    const element = scrollRef.current;
    if (element === null) return;
    virtualizer.setScrollTop(element.scrollTop);
    setStuck(virtualizer.isStuckToBottom());
  }, [virtualizer]);

  // Feed the entry set in, restore the anchor / bottom, then measure what landed.
  // 依赖 entryKeys（分组后的 key 列表）而不是 rows：换档就是换一次条目集，虚拟化器
  // 按 none/append/prepend/reset 处理它，key 全部沿用输入字符串，所以同一条目不会
  // 被当成新的，量过的高度也不会丢。
  useLayoutEffect(() => {
    const element = scrollRef.current;
    if (element === null) return;
    virtualizer.setViewport(element.clientHeight);
    const wasStuck = virtualizer.isStuckToBottom();
    const anchor = virtualizer.anchor();
    const change = virtualizer.setRows(entryKeys);

    if (change.kind === 'prepend' && anchor !== null) {
      element.scrollTop = virtualizer.scrollTopForAnchor(anchor);
      virtualizer.setScrollTop(element.scrollTop);
    } else if (wasStuck) {
      element.scrollTop = virtualizer.bottomScrollTop();
      virtualizer.setScrollTop(element.scrollTop);
    } else {
      element.scrollTop = Math.min(virtualizer.top(), virtualizer.maxScrollTop());
    }

    setStuck(virtualizer.isStuckToBottom());
    // range() 是在这次提交之前读的，那时虚拟化器还拿着上一份 key：行集一变（换档、
    // 历史补齐都算），这一帧画的还是旧窗口。这里补一次渲染，让新窗口立刻落地——
    // 否则换到「详细」要等下一次有事件进来才看得见那些行。
    if (change.kind !== 'none') forceRender((value) => value + 1);
  }, [entryKeys, virtualizer]);

  // 量高必须在**每次提交之后**都做，不能只放在上面那个「条目集变了」的 effect 里。
  //
  // 真机实测过的形状：rows 一次性到达 → 这一帧 entryKeys 已经是 6 条，但 range()
  // 在提交前算，虚拟化器手里还是上一份（空）key，所以一行都没渲染、没有一个节点
  // 可量；setRows 在 effect 里把 key 填进去、补一次渲染，第二帧行才出现——而第二帧
  // 不会重跑那个 effect（依赖没变）。结果行高永远停在估计值 48：总高 288 比视口
  // 727 还小，maxScrollTop() 算成 0，点轨道刻度不动、「↓ 最新」也贴不到底，可内容
  // 其实溢出了 912px。
  //
  // 所以量高单独一个「每次提交后都跑」的 effect：只有真的量出变化才补渲染，
  // 不会自激。
  useLayoutEffect(() => {
    const element = scrollRef.current;
    if (element === null) return;
    let changed = false;
    let shift = 0;
    for (const [key, node] of nodesRef.current) {
      if (!node.isConnected) continue;
      const height = node.getBoundingClientRect().height;
      // 量到 0 不是「这行很矮」，是「量不出来」：jsdom 里所有盒子的高度都是 0，把它
      // 当真实高度喂给虚拟化器，窗口会以为每行都不占地方而无限扩大（测试直接炸成
      // Maximum update depth exceeded）。真浏览器里也是同理——0 高的行给不出信息，
      // 保留估计值比采信 0 安全。
      if (!(height > 0)) continue;
      const result = virtualizer.measure(key, height);
      changed = changed || result.changed;
      shift += result.scrollShift;
    }
    if (!changed) return;
    // 贴底时行变高要跟着重新贴底；读旧内容时只有上方的行变高才需要补偿（measure
    // 已经把 scrollShift 算好了）。
    if (virtualizer.isStuckToBottom()) element.scrollTop = virtualizer.bottomScrollTop();
    else if (shift !== 0) element.scrollTop = virtualizer.top();
    setStuck(virtualizer.isStuckToBottom());
    forceRender((value) => value + 1);
  });

  // 右侧回合轨（DSH TurnNavigator 原件）。刻度只认这个档位画得出的轮——
  // 档位把某轮全收起来时，点一个刻度只能滚到一个空位置，那不是导航。
  const rail = useMemo(() => railItemsOf(flow.entries), [flow]);
  const railItems = useMemo<TurnRailItem[]>(() => rail.map((item) => ({
    turn: item.turn,
    prompt: item.prompt,
    response: item.response,
    anchor: { kind: 'loaded' as const, key: item.key },
  })), [rail]);

  const range = virtualizer.range();
  const visible = flow.entries.slice(range.start, Math.min(range.end, flow.entries.length));
  const empty = emptyStateOf(rows, flow.entries.length);
  // 轨道上高亮的那一轮：取窗口顶端那条所在轮。跟着滚动走，而不是跟着最新一条——
  // 读者滚上去读旧内容时，高亮要说的正是「你现在看的是哪一轮」。
  const activeEntry = flow.entries[range.start];
  const activeTurn = activeEntry === undefined ? null : activeEntry.turn;

  // 点刻度：条目 key → 虚拟化器的偏移。条目 key 在档位之间会变（换档就是换一次
  // 条目集），所以每次点击都按当前 entryKeys 现查，而不是在渲染期缓存下标。
  const onNavigate = useCallback((item: TurnRailItem) => {
    const element = scrollRef.current;
    if (element === null) return;
    const key = item.anchor.kind === 'loaded' ? item.anchor.key : undefined;
    if (key === undefined) return;
    const index = entryKeys.indexOf(key);
    if (index < 0) return;
    element.scrollTop = Math.min(virtualizer.offsetOf(index), virtualizer.maxScrollTop());
    virtualizer.setScrollTop(element.scrollTop);
    setStuck(virtualizer.isStuckToBottom());
  }, [entryKeys, virtualizer]);

  return (
    // 外层是新的 flex 项（原来是 .transcript 自己当项）。分段控件要一直留在
    // 滚动区外面：它跟着行一起滚走的话，用户滚到中间就换不了档。
    // data-detail 把当前档位暴露给 CSS：ToolCard 不在本任务改动范围，它的
    // 调用 id 标记靠 chat.css 按这个属性隐藏，而不是改它的 JSX。
    <div className="transcript-shell" data-detail={effective}>
      <div className="transcript-detail-bar">
        <span className="transcript-detail-label">{t('ui.842cce9148')}</span>
        {/* 用一组 aria-pressed 按钮而不是 radiogroup：三段是同一种动作（改偏好），
            不是表单里的互斥选项，按钮的 Tab/Enter/空格行为也不需要自己实现。 */}
        <div className="transcript-detail" role="group" aria-label={t('ui.8bfc07941b')}>
          {PROCESS_DETAILS.map((option) => (
            <button
              key={option}
              type="button"
              className="transcript-detail-option"
              aria-pressed={option === effective}
              data-testid={`transcript-detail-${option}`}
              title={tx(DETAIL_HINT[option])}
              onClick={() => {
                store.setProcess(option);
              }}
            >
              {tx(DETAIL_LABEL[option])}
            </button>
          ))}
        </div>
        {/* 收起了多少行要说出来：不然 standard 看起来像是"本来就没有这些过程"，
            而事实是日志里有、只是这一档不画。 */}
        {hidden > 0 && <span className="transcript-detail-hidden">{collapsedProcessText(hidden)}</span>}
      </div>

      {/* 轨道要贴着滚动区定位，但不能是它的后代（后代会被一起滚走）。这一层
          只做两件事：当轨道的定位含块、把滚动区的真实高度写成轨道要的两个变量
          （DSH 由 use-chat-viewport 发布，我们这里只测一个数）。 */}
      <div className="transcript-stage" ref={stageRef}>
        <div className="transcript" ref={scrollRef} onScroll={onScroll}>
          <div className="transcript-inner" style={{ height: `${String(range.totalHeight)}px` }}>
            {range.offsetTop > 0 && <div className="spacer" style={{ height: `${String(range.offsetTop)}px` }} aria-hidden="true" />}
            {/* A row the model was not sent is marked here, on the wrapper, rather
                than in each row view: one place to mark, one place to style, and a
                row kind added later cannot forget to mark itself. The block id goes
                into `title` (and `data-folded-by`) so the operator can correlate the
                row with the note above it. */}
            {visible.map((entry, i) => {
              // 前驱取完整条目集里窗口上方的那一条，而不是 visible[i-1]：
              // 否则窗口首条的行距会和它在窗口中部时不一致，高度缓存来回抖。
              const index = range.start + i;
              const prev = index > 0 ? flow.entries[index - 1] : undefined;
              const gap = flowGapBefore(
                prev === undefined ? undefined : entryLastRow(prev),
                entryFirstRow(entry),
              );
              // 末条补底部留白，同样落在盒内（量得到），不靠容器 padding——
              // 容器 padding 在 totalHeight 之外，会把贴底/锚定的算术算错。
              const isLast = index === flow.entries.length - 1;
              // 被压缩块藏起的行在**行**条目上标记；过程条目里逐行标，标记太多反而
              // 读不出哪一段被藏了，所以过程条目只在展开体里由 TranscriptRow 自己画。
              const foldedBy = entry.kind === 'row' ? entry.row.foldedBy : undefined;
              return (
                <div
                  key={entry.key}
                  className={foldedBy === undefined ? 'row-wrap' : 'row-wrap row-folded'}
                  style={{
                    paddingTop: `${String(gap)}px`,
                    ...(isLast ? { paddingBottom: '16px' } : {}),
                  }}
                  {...(foldedBy === undefined
                    ? {}
                    : { title: tx("dyn.7145caa6c1", { v1: foldedBy }), 'data-folded-by': foldedBy })}
                  ref={(node) => {
                    if (node === null) nodesRef.current.delete(entry.key);
                    else nodesRef.current.set(entry.key, node);
                  }}
                >
                  <ChatFlowEntry
                    entry={entry}
                    detail={effective}
                    entries={flow.entries}
                    change={entry.turn === null ? null : (changeByTurn.get(entry.turn) ?? null)}
                    onOpenChanges={onOpenChanges}
                  />
                </div>
              );
            })}
          </div>

          {/* 三种空是三种不同的事实，所以是三句话（emptyStateOf）：日志没有事件、
              有事件但还没有消息、有消息但这一档全收起了。合成一句「没有内容」会让
              用户以为会话坏了；把「还没人说话」说成「档位藏了内容」更是误导。 */}
          {empty === 'no-events' && <p className="transcript-empty">{emptyHint ?? tx("dyn.7459e4e9de")}</p>}
          {empty === 'no-messages' && (
            <p className="transcript-empty" data-testid="transcript-no-messages">{t('ui.a916fd2dba')}</p>
          )}
          {empty === 'detail-hidden' && (
            <p className="transcript-empty" data-testid="transcript-detail-empty">{t('ui.61b38770a5')}{rows.length}{t('ui.f234233bb4')}</p>
          )}

          {!stuck && flow.entries.length > 0 && (
            <button
              type="button"
              className="jump-latest"
              onClick={() => {
                const element = scrollRef.current;
                if (element === null) return;
                element.scrollTop = virtualizer.bottomScrollTop();
                virtualizer.setScrollTop(element.scrollTop);
                setStuck(true);
              }}
            >{t('ui.89a6b364a7')}</button>
          )}
        </div>

      {/* 轨道是滚动区的兄弟而不是后代（组件自己的 CSS 第一行就写着这句）：
          放在滚动区里它会跟着内容滚走。两条以上的轮才出现——一条轮没有可跳的
          地方，DSH 原件也是这么判的（items.length < 2 时返回 null）。 */}
      {railItems.length >= 2 && (
        <TurnNavigator
          items={railItems}
          activeTurn={activeTurn}
          busyTurn={null}
          onNavigate={onNavigate}
          t={t}
        />
      )}
      </div>
    </div>
  );
}
