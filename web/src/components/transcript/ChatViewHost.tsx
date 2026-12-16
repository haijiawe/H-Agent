// DSH ChatView 的宿主：把 h 的行投影喂给原件，替掉我们自己的虚拟化转录。
//
// 分工要说清楚：滚动、锚定、贴底、回合轨、运行时钟、待提交回声都由 DSH 的
// ChatView + use-chat-scroll + use-chat-viewport 负责（那是用户抱怨没生效的那层）；
// 每一行长什么样仍由我们的 ChatFlowEntry 决定（renderSlot 的回落）。
//
// 与 DSH 的差别，以及为什么：
//   1. 没有分页。DSH 靠 loadOlder/consumeOlder + 服务端一页页取；h 的日志
//      读取是全量的，所以 hasMore 恒 false、historyLoadStatus 恒 complete。
//      这不是省事，是我们确实没有更早的一页——长会话的成本因此是「全量渲染」。
//   2. 没有整回合折叠。档位已经在行投影层（chatEntries.ts）折过一次，这里再折
//      就是双折，所以 useChatNodeProcess 恒 undefined。
//   3. 本地回声由 SessionView 的 pendingSubmissions 提供，HTTP 确认前先显示；
//      日志行到达后回声移除，由真实行接管。
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import type { ReactNode } from 'react';
import type { Row } from '../../state/transcript/rows';
import type { ProcessDetail } from '../../state/preferences/preferences';
import type { TurnChangeTurn } from '../../state/transcript/turnChanges';
import { PROCESS_DETAILS, preferencesStore } from '../../state/preferences/preferences';
import { chatFlow, entryForSeq } from '../../state/transcript/chatEntries';
import { openInWorkbench } from '../../state/workspace/openInWorkbench';
import { readChatScroll, writeChatScroll, type ChatScrollPosition } from '../../state/transcript/chatScroll';
import { ChatSnapshotSource, chatSnapshotOf } from '../../state/transcript/chatSnapshot';
import { ChatView } from '../../vendor/chat/chat/ChatView';
import { ChatFlow } from '../../vendor/chat/chat/ChatFlow';
import type {
  ChatFlowSlotProps,
  SessionSnapshot,
  UseConversation,
} from '../../vendor/chat/contract/slots';
import type { ChatStoreState } from '../../vendor/chat/contract/store';
import type { PendingSubmission } from '../../vendor/chat/shims/session-controller';
import { ChatFlowEntry } from './ChatFlow';
import { emptyStateOf } from './Transcript';
import { loadImage, renderFactorySlot, t, useGroupAction, usePresentation } from './chatSeats';
import { Markdown, setExternalLinkOpener, setFileLinkOpener } from '../ui/Markdown';
import '../../styles/chat/transcript.css';
import '../../styles/chat/chat.css';
import { collapsedProcessText, t as tx } from '../../i18n';


const DETAIL_LABEL: Record<ProcessDetail, string> = {
  brief: 'settings.process.brief.title',
  standard: 'settings.process.standard.title',
  verbose: 'settings.process.verbose.title',
};

const DETAIL_HINT: Record<ProcessDetail, string> = {
  brief: 'dyn.25a5e476e9',
  standard: 'dyn.ee4c6c750c',
  verbose: 'dyn.f07cae70ad',
};

// 折叠状态：我们没有接整回合折叠，给一份恒空的 store 与恒真的 policy。
const STORE_STATE: ChatStoreState = { turnProcesses: [] };
const USE_STORE: ChatFlowSlotProps['useStore'] = (selector) => selector(STORE_STATE);
const ACTIONS: ChatFlowSlotProps['actions'] = { setTurnProcessOpen: () => {} };
const EMPTY_PENDING: readonly PendingSubmission[] = [];


export interface ChatViewHostProps {
  sessionId: string;
  rows: Row[];
  rowKeys: readonly string[];
  /** 空态时说的那句话；三种事实的判据在 Transcript.emptyStateOf。 */
  emptyHint?: string;
  /** 过程可见性档位；不传就跟随偏好。 */
  detail?: ProcessDetail;
  running: boolean;
  connecting: boolean;
  /** Submitted input not yet confirmed by the durable log. */
  pendingSubmissions?: readonly PendingSubmission[];
  /** 会话工作区：原件用它把相对路径解析成绝对路径。 */
  cwd?: string;
  /** 每轮写过的文件；回合尾据此画「第 N 轮改动」。 */
  turnChanges?: readonly TurnChangeTurn[];
  /** 打开右栏的逐文件改动；没给时回合尾只画统计，不画可点的改动行。 */
  onOpenChanges?: (turn: number) => void;
  /** 服务端还有更早一页；顶部会出现「加载更早」。 */
  hasOlder?: boolean;
  loadingOlder?: boolean;
  /** 更早一页失败；按钮变成「重试」。 */
  historyError?: string | null;
  onLoadOlder?: () => void;
  /** 从某条消息所在回合分叉；未接线时按钮隐藏为不可用。 */
  onForkAt?: (seq: number) => void;
  /**
   * 正文里的 HTTP(S) 链接。返回 true 表示应用已经打开它（例如右栏浏览器），
   * Markdown 会阻止默认的新标签页；返回 false 或未接线时保持浏览器默认行为。
   */
  onOpenExternalLink?: (url: string) => boolean;
  /**
   * 执行页发来的一次“在聊天中查看”请求。
   *
   * `requestId` 是单调递增的请求号：同一条日志被点两次也要再定位一次，
   * 而普通的重新渲染不应把已经移开的读者拽回来。
   */
  focusSeq?: { seq: number; turn: number; callId?: string; requestId: number } | null;
}

export function ChatViewHost({
  sessionId, rows, rowKeys, emptyHint, detail, running, connecting, cwd, turnChanges, onOpenChanges,
  hasOlder = false, loadingOlder = false, historyError = null, onLoadOlder, onForkAt, focusSeq,
  onOpenExternalLink, pendingSubmissions = EMPTY_PENDING,
}: ChatViewHostProps) {
  const store = preferencesStore();
  const preferred = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot).process;
  const effective = detail ?? preferred;

  // rowKeys 是新鲜度信号（rows 身份不变、内容是 push 进去的），与 Transcript 同理。
  const flow = useMemo(() => chatFlow(rows, effective), [rows, rowKeys, effective]);
  const entries = flow.entries;
  const changeByTurn = useMemo(
    () => new Map((turnChanges ?? []).map((turn) => [turn.turn, turn] as const)),
    [turnChanges],
  );
  // 三种空是三种事实（日志没事件 / 有事件没消息 / 档位藏了消息），容器换了
  // 判据也不能丢：合成一句「没有内容」会让人以为会话坏了。
  const empty = emptyStateOf(rows, entries.length);
  const bundle = useMemo(() => chatSnapshotOf(entries), [entries]);
  // A log seq can point at a row the current detail hides (step/start,
  // llm/call). Keep the turn as the fallback anchor instead of inventing a row.
  const focusEntry = useMemo(() => {
    if (focusSeq === null || focusSeq === undefined) return null;
    const callId = focusSeq.callId;
    const exact = callId === undefined ? '' : `tool:${callId}`;
    const hasExact = callId !== undefined && rows.some((row) => row.kind === 'tool' && row.callId === callId);
    const entry = entryForSeq(entries, focusSeq.seq, focusSeq.turn);
    return { key: hasExact ? exact : (entry?.key ?? ''), turn: focusSeq.turn, requestId: focusSeq.requestId };
  }, [entries, focusSeq, rows]);

  const sessionSnapshot = useMemo<SessionSnapshot>(() => ({
    running,
    openState: 'open',
    openError: null,
    hasMore: hasOlder,
    loadingOlder,
    historyLoadStatus: historyError === null ? (hasOlder ? 'idle' : 'complete') : 'error',
    historyWasPartial: hasOlder,
    pendingSubmissions,
  }), [running, hasOlder, loadingOlder, historyError, pendingSubmissions]);

  const sourceRef = useRef<ChatSnapshotSource | null>(null);
  if (sourceRef.current === null) sourceRef.current = new ChatSnapshotSource(bundle.snapshot, sessionSnapshot);
  const source = sourceRef.current;
  // 在**渲染期**就把新快照换上去，不能等到 layout effect。
  //
  // 这是真机抓到的缺陷（不是洁癖）：子组件的 layout effect 先于父组件的跑。
  // ChatView 第一次挂载时会在自己的 layout effect 里恢复阅读位置，那时它读到的
  // 若还是初始的空快照，列里一行都没有、scrollHeight 等于视口 ⇒ 它把「没内容」
  // 当成「读者就在底部」，于是 commit 里 store.save(null)，把读者存下的位置删掉。
  // 渲染期赋值之后，子组件第一次渲染看见的就是这一份，恢复时锚点在 DOM 里。
  source.update(bundle.snapshot, sessionSnapshot);
  // 提交后广播一次：座位是 memo 的，没有这一次通知，新内容不会进到已经挂着的座位里。
  useLayoutEffect(() => {
    source.announce();
  });

  // 正文里的相对路径链接交给右栏。订阅占着这条钩子直到这个宿主卸载；没有它，
  // 那些链接保持成纯文本（这是原来就有的行为，不是回归）。
  useEffect(() => {
    setFileLinkOpener((path) => openInWorkbench({ sessionId, path }));
    return () => { setFileLinkOpener(null); };
  }, [sessionId]);

  // 外链的去向是用户偏好，由 App 决定；这里只把 Markdown 的点击接过去。
  useEffect(() => {
    setExternalLinkOpener(onOpenExternalLink ?? null);
    return () => { setExternalLinkOpener(null); };
  }, [onOpenExternalLink]);

  const scroll = useMemo(() => ({
    save: (position: ChatScrollPosition | null) => { writeChatScroll(sessionId, position); },
    read: () => readChatScroll(sessionId),
  }), [sessionId]);

  const noop = useCallback(() => {}, []);
  // 消息里的文件引用交给右栏的编辑器。右栏没开（窄窗口，或那个面板还没挂载）时
  // 必须拒绝：ChatView 会把拒绝原因弹成「打不开这个文件」，比静默吞掉一次点击诚实。
  const openFile = useCallback((path: string, options?: { line?: number }): Promise<void> => {
    const opened = openInWorkbench({ sessionId, path, line: options?.line });
    if (opened) return Promise.resolve();
    return Promise.reject(new Error(tx("dyn.48e05fdf78")));
  }, [sessionId]);
  const useConnectionState: ChatFlowSlotProps['useConnectionState'] = (selector) =>
    selector(connecting ? 'connecting' : 'connected');
  const useChatGroup: ChatFlowSlotProps['useChatGroup'] = (_key, selector) => selector(undefined);
  const useChatNodeProcess: ChatFlowSlotProps['useChatNodeProcess'] = () => undefined;
  const useChatNodeBottom: ChatFlowSlotProps['useChatNodeBottom'] = () => false;
  const useGroupHeaderAction: ChatFlowSlotProps['useGroupHeaderAction'] = () => {};
  // 不提供分组树：原件的回退是「order 里每个 key 都是一条 node」，正是我们要的。
  const useConversation: UseConversation = () => undefined as never;

  // 两级插槽：flow 交回原件自己（它再按 kind 派发 node），node 落回我们的条目渲染。
  const renderSlot: ChatFlowSlotProps['renderSlot'] = (key, ...rest): ReactNode => {
    if (key === 'conversation.chat.flow') {
      const data = rest[0] as Omit<ChatFlowSlotProps, 'useSession' | 'useChat' | 'useChatNode'>;
      // 插槽锚点必须是 display:contents：DSH 的间距/动效规则挂在
      // [data-slot="conversation.chat.flow"] 上，且靠它保住「子元素就是行」的层级；
      // 加一层真盒子会同时破坏两者。
      return (
        <div data-slot="conversation.chat.flow" style={{ display: 'contents' }}>
        <ChatFlow
          {...data}
          useSession={source.useSession}
          useChat={source.useChat}
          useChatNode={source.useChatNode}
          useChatNodeProcess={useChatNodeProcess}
          useChatNodeBottom={useChatNodeBottom}
          useChatGroup={useChatGroup}
          useConnectionState={useConnectionState}
          usePresentation={usePresentation}
          useStore={USE_STORE}
          actions={ACTIONS}
          renderSlot={renderSlot}
          renderFactorySlot={renderFactorySlot}
          loadImage={loadImage}
          t={t}
          useGroupAction={useGroupAction}
          useGroupHeaderAction={useGroupHeaderAction}
        />
        </div>
      );
    }
    const options = rest[1] as { fallback?: ReactNode } | undefined;
    if (key === 'conversation.chat.node') {
      const owner = rest[0] as { node?: { data?: { entryKey?: string } } } | undefined;
      const entryKey = owner?.node?.data?.entryKey;
      const entry = entryKey === undefined ? undefined : bundle.entries.get(entryKey);
      if (entry === undefined) return options?.fallback ?? null;
      return (
        <div data-slot="conversation.chat.node" style={{ display: 'contents' }}>
          <ChatFlowEntry
            entry={entry}
            detail={effective}
            entries={entries}
            change={entry.turn === null ? null : (changeByTurn.get(entry.turn) ?? null)}
            onOpenChanges={onOpenChanges}
            {...(onForkAt === undefined ? {} : { onForkAt })}
          />
        </div>
      );
    }
    if (key === 'conversation.chat.reasoning.body') {
      const body = rest[0] as { text?: string } | undefined;
      return <Markdown text={body?.text ?? ''} />;
    }
    // 其余槽（fence 图层、图片等）一律回到原件给的兜底：返回 null 会把一段
    // 本该显示的内容变成空白。
    return options?.fallback ?? null;
  };

  return (
    <div className="chatview-host" data-chatview-host>
      <div className="transcript-detail-bar">
        <span className="transcript-detail-label">{t('ui.842cce9148')}</span>
        <div className="transcript-detail" role="group" aria-label={t('ui.8bfc07941b')}>
          {PROCESS_DETAILS.map((option) => (
            <button
              key={option}
              type="button"
              className="transcript-detail-option"
              aria-pressed={option === effective}
              data-testid={`transcript-detail-${option}`}
              title={tx(DETAIL_HINT[option])}
              onClick={() => { store.setProcess(option); }}
            >
              {tx(DETAIL_LABEL[option])}
            </button>
          ))}
        </div>
        {flow.hidden > 0 && <span className="transcript-detail-hidden">{collapsedProcessText(flow.hidden)}</span>}
      </div>
      <div className="chatview-stage" data-chat-stage>
        {/* 有内容才挂 ChatView。它第一次打开时会 restore() 存下的阅读位置；如果那一
            刻列里还是空的（会话详情还没回来），锚点找不到，它就按「贴底」结算并把
            存下的位置删掉——刷新之后位置就再也回不来了。所以让它等第一行。 */}
        {entries.length > 0 && <ChatView
          sessionId={sessionId}
          useSession={source.useSession}
          useChat={source.useChat}
          useConversation={useConversation}
          useSessions={(selector) => selector({ byId: { [sessionId]: { cwd: cwd ?? '' } } })}
          renderSlot={renderSlot}
          openFile={openFile}
          openExternalLink={(url) => { window.open(url, '_blank', 'noopener'); }}
          resolveFilePath={(path) => path}
          useContextMenu={() => ({ getTriggerProps: () => ({}) })}
          {...(focusEntry === null ? {} : { focusEntry })}
          loadOlder={onLoadOlder ?? noop}
          consumeOlder={() => false}
          loadThrough={() => Promise.resolve()}
          loadImage={loadImage}
          inspectCall={noop}
          chatScroll={scroll}
          forkAt={onForkAt ?? noop}
          usePresentation={usePresentation}
          useProjection={() => undefined}
          useInteractionIds={(selector) => selector([])}
          dispatchInteraction={() => null}
          t={t}
          fileDrag={{}}
        />}
        {empty === 'no-events' && (
          <p className="transcript-empty chatview-empty">{emptyHint ?? tx("dyn.7459e4e9de")}</p>
        )}
        {empty === 'no-messages' && (
          <p className="transcript-empty chatview-empty" data-testid="chatview-no-messages">{t('ui.a916fd2dba')}</p>
        )}
        {empty === 'detail-hidden' && (
          <p className="transcript-empty chatview-empty" data-testid="chatview-detail-empty">{t('ui.61b38770a5')}{rows.length}{t('ui.f234233bb4')}</p>
        )}
      </div>
    </div>
  );
}
