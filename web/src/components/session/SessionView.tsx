// The session screen: transcript + composer + approval + status bar.
//
// The store owns all state; this component subscribes with
// useSyncExternalStore and re-renders once per published frame (the store
// batches to requestAnimationFrame, see state/session/sessionStore.ts).
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';
import type { AgentApi, OutgoingAttachment } from '../../api/core/client';
import type { CapabilityReport } from '../../api/control/capabilities';
import type { Goal } from '../../api/delivery/goal';
import { currentRound } from '../../api/delivery/goal';
import type { RecoveryPreview } from '../../api/control/recovery';
import type { ApprovalDecision } from '../../api/core/types';
import type { SubagentRow, SubagentTree } from '../../api/collaboration/subagents';
import { SessionStore } from '../../state/session/sessionStore';
import type { Row } from '../../state/transcript/rows';
import { lastFailedTurn } from '../../state/session/retryTurn';
import { dismissedTurn, dismissTurn } from '../../state/session/attention';
import { preferencesStore } from '../../state/preferences/preferences';
import type { WorkbenchesStore } from '../../state/workspace/workbenches';
import { visibleWorkbenches } from '../../state/workspace/workbenchPolicy';
import type { SessionUtilityPanel } from './SessionUtilities';
import { ApprovalDialog } from './approvals/ApprovalDialog';
import { PendingQuestions } from './approvals/PendingQuestions';
import { CapabilityPanel } from './panels/CapabilityPanel';
import { Composer } from './Composer';
import { QueueDock } from './QueueDock';
import type { PendingSubmission } from '../../vendor/chat/shims/session-controller';
import { echoAttachmentsOf } from './echoAttachments';
import { ModelChip } from '../ui/ModelChip';
import { ErrorBanner } from '../ui/ErrorBanner';
import { RetryTurnBanner, CONTINUE_TURN_PROMPT_KEY } from './RetryTurnBanner';
import { PlanPanel, PlanStrip } from '../goals/PlanPanel';
import { SessionHeader, type SessionHeaderStatus } from './SessionHeader';
import { TaskBar } from './TaskBar';
import { WorkSurfaceDetails } from './WorkSurfaceDetails';
import { sessionStatus, type SessionStatusInput } from '../../state/session/sessionStatus';
import { workspaceName } from '../nav/format';
import { StatusBar } from './StatusBar';
import { SubagentPanel } from '../collaboration/SubagentPanel';
import { SubagentWindow } from '../collaboration/SubagentWindow';
import { SessionDetails, type SessionDetailSection } from './SessionDetails';
import { TeamBoards } from '../collaboration/TeamBoards';
import { UsagePanel } from './UsagePanel';
import { DeliveryPanel } from '../delivery/DeliveryPanel';
import type {
  CiCommentRequest,
  CiMergeRequest,
  CiRerunRequest,
  CiReviewRequest,
  CiStatusQuery,
  DeliveryReport,
} from '../../api/delivery/delivery';
import { Transcript } from '../transcript/Transcript';
import { ChatViewHost } from '../transcript/ChatViewHost';
import { setExternalLinkOpener } from '../ui/Markdown';

// 容器开关：默认用 DSH 的 ChatView（外层滚动、贴底、回合轨、运行时钟都是它的），
// 老的虚拟化转录退到 'off' 后面。留这个键是因为两者代价不同：DSH 的容器没有
// 虚拟化也没有分页，长会话是整列渲染；真遇到撑不住的会话，一个键就换回去，
// 不用重新构建。带上 'off' 才回到老容器，其它值（含没写过）都走新容器。
const CHAT_VIEW_FLAG = 'h-agent.chatView';

function chatViewEnabled(): boolean {
  try {
    return window.localStorage.getItem(CHAT_VIEW_FLAG) !== 'off';
  } catch {
    // 存储被禁（隐私模式）时按默认走，而不是崩掉整个会话视图。
    return true;
  }
}
import { RunningStatus } from '../../vendor/chat/chat/RunningStatus';
import { ChatStatsBar } from '../transcript/ChatStatsBar';
import { t as chatT, setImageLoader } from '../transcript/chatSeats';
import { createSessionImageLoader } from '../../state/media/imageLoader';
import { useWideLayout } from '../ide/layout';
import '../../styles/shell/session-footer.css';
import { subscribeOpenInWorkbench } from '../../state/workspace/openInWorkbench';
import type { TerminalStore } from '../../state/workspace/terminal';
import { latestPlan } from '../../state/session/plan';
import { fileUnit, t as ui, workbenchName as localizedWorkbenchName } from '../../i18n';

// 工作台壳按需加载：Workbench 与它拉进来的 EditorPane、文件树、差异列表合计约
// 43KB 源字节，而它们只在右栏真的挂上时才需要（窄窗口、或读者从没展开过右栏，
// 就永远用不到）。Monaco 本体早就是动态 import（EditorPane 里的 ./monacoSetup），
// 所以这一步拆的是壳，拆完首屏就不再为「可能打开的编辑器」付账。
//
// 为什么只 lazy 组件、不 lazy 整个模块：useWideLayout 是 hook，必须在模块顶层
// 可用，没法塞进 lazy 边界。好在它只读 matchMedia（见 ide/Workbench.tsx），
// 与组件没有耦合，留在同步 import 里代价也只有它自己那几行。
const LazyWorkbench = lazy(async () => {
  const module = await import('../ide/Workbench');
  return { default: module.Workbench };
});

// The three promoted Morrow panels are one lazy chunk: search, memory and the
// schedule registry are all "open on demand" surfaces, and none of them belongs
// in the first-screen bundle. The overlay wrapper imports their CSS only when
// this chunk is requested.
const SessionUtilities = lazy(async () => {
  const module = await import('./SessionUtilities');
  return { default: module.SessionUtilities };
});

// 加载期间占住右栏的那一块。它复用 Workbench 停靠时的外框类（.wb-shell.wb-dock）
// 与停靠面板自己的说明文字类（.dock-note），所以底色、高度、内边距都与加载完成后
// 的那一屏一致：右栏是一条一直画着的轨道，读者刚展开时若先闪一块白底、或高度塌成
// 0 再撑开，会看到一次跳动。这里只报一句状态，不画骨架——骨架会假装自己知道
// 里面有几个面板。
function workbenchLoading(): React.ReactElement {
  return (
    <div className="wb-shell wb-dock" role="status">
      <p className="dock-note">{ui('ui.f950213ab7')}</p>
    </div>
  );
}


export interface SessionViewProps {
  api: AgentApi;
  sessionId: string;
  token: string;
  baseUrl?: string;
  onBack: () => void;
  /** Owned by App so the header picker and the new-session cards agree. */
  workbenches: WorkbenchesStore;
  rightOpen: boolean;
  onToggleRight: () => void;
  /**
   * 停靠套件里「文件」页的常驻容器，窄屏或还没挂载时是 null。
   *
   * IDE 用 portal 放进去而不是包在转录外面：关右栏只是改一条网格轨道，
   * 标签页与草稿都还在。它由 App 拥有，所以换会话时这个容器不会跟着重挂载。
   */
  filesSlot: HTMLElement | null;
  /** 本会话唯一的终端；工作区的改动双区和终端页共用这一份。 */
  terminalStore?: TerminalStore;
  /** 停靠套件里「计划」页的容器；计划来自本会话日志里的 `todo_write` 调用。 */
  planSlot: HTMLElement | null;
  /** 停靠套件里计划摘要条的容器；它在工作区/终端页上方常驻。 */
  planSummarySlot: HTMLElement | null;
  /** 停靠套件里「会话详情」页的容器；工具、子代理、交付、成本、团队都从这里进右栏。 */
  detailsSlot?: HTMLElement | null;
  /** 点会话头「工作台」时打开可停靠宿主，并保留当前会话。 */
  onOpenHost?: () => void;
  /** 点会话头「详情」时由 App 打开右栏并切到详情页。 */
  onOpenDetails?: () => void;
  /** 点计划摘要条时打开整页计划；由 App 改停靠页签并回收焦点。 */
  onOpenPlan(): void;
  /** 点回合尾的「本轮改动」时打开右栏的逐文件改动；由 App 改停靠页签。 */
  onOpenChanges?: () => void;
  /** 正文里的 HTTP(S) 链接交给 App；返回 true 表示已由右栏浏览器接管。 */
  onOpenExternalLink?: (url: string) => boolean;
  /** 从某条消息分叉成功后，由 App 把路由切到新会话。 */
  onForked?: (sessionId: string) => void;
  /**
   * 详情读回来后把「这个会话跑在哪个包下」报给 App。
   *
   * 为什么由这里报：会话列表（SessionSummary）没有 workbench 字段，只有详情有；
   * 而按包的 dock 自动开页是 App 的几何决定。null 表示日志从没记录过包。
   */
  onWorkbenchKnown?: (slug: string | null) => void;
}

/** The header's four words live in state/session/sessionStatus.ts so the Morrow shell shares them. */
function headerStatus(state: SessionStatusInput): SessionHeaderStatus {
  return sessionStatus(state);
}

export function SessionView({
  api,
  sessionId,
  token,
  baseUrl,
  onBack,
  workbenches,
  rightOpen,
  onToggleRight,
  filesSlot,
  terminalStore,
  planSlot,
  planSummarySlot,
  detailsSlot,
  onOpenHost,
  onOpenDetails,
  onOpenPlan,
  onOpenChanges,
  onOpenExternalLink,
  onForked,
  onWorkbenchKnown,
}: SessionViewProps) {
  // 只读一次：开关不是响应式的，改完要刷新页面（真机探针就是这么用的）。
  const [chatView] = useState(chatViewEnabled);
  const store = useMemo(() => {
    const options = {
      api,
      sessionId,
      token,
      ...(baseUrl === undefined ? {} : { baseUrl }),
      initialHistory: chatView ? ('tail' as const) : ('all' as const),
      ...(onForked === undefined ? {} : { onForked }),
    };
    return new SessionStore(options);
  }, [api, sessionId, token, baseUrl, onForked, chatView]);

  // 图片插槽是模块级函数（DSH 的形状），没有 props 可以传 loader。这里在渲染期
  // 就把本会话的 loader 装上，保证子组件第一次 passive effect 时已经能取图；
  // 真正的清理在下面的 effect 里做，换会话/卸载时撤销 object URL。
  const imageLoader = useMemo(() => {
    const created = createSessionImageLoader({
      sessionId,
      token,
      ...(baseUrl === undefined ? {} : { baseUrl }),
    });
    setImageLoader(created.load);
    return created;
  }, [sessionId, token, baseUrl]);

  useEffect(() => {
    setImageLoader(imageLoader.load);
    return () => {
      setImageLoader(null);
      imageLoader.dispose();
    };
  }, [imageLoader]);

  useEffect(() => {
    store.start();
    return () => {
      store.stop();
    };
  }, [store]);

  const state = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  const preferences = preferencesStore();
  const prefs = useSyncExternalStore(preferences.subscribe, preferences.getSnapshot, preferences.getSnapshot);
  const wb = useSyncExternalStore(
    workbenches.subscribe,
    workbenches.getSnapshot,
    workbenches.getSnapshot,
  );

  // 两种转录容器（DSH 的 ChatViewHost 与旧虚拟化列表）都渲染 Markdown；
  // 链接去向要在会话这一层注册，不能只挂在其中一个容器上。
  useEffect(() => {
    setExternalLinkOpener(onOpenExternalLink ?? null);
    return () => { setExternalLinkOpener(null); };
  }, [onOpenExternalLink]);
  const switchPack = useCallback(
    (slug: string) => {
      void workbenches.switchTo(sessionId, slug);
    },
    [workbenches, sessionId],
  );

  // One GET at mount. Configuration does not change while the process runs --
  // plugins are loaded once, before the server binds -- so there is nothing to
  // poll for, and a failure here must leave the pane quiet rather than break
  // the session screen.
  const [report, setReport] = useState<CapabilityReport | null>(null);
  const [reportError, setReportError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    api.capabilities().then(
      (value) => {
        if (live) setReport(value);
      },
      (error: unknown) => {
        if (!live) return;
        setReportError(error instanceof Error ? error.message : ui("dyn.21f7e17dc9"));
      },
    );
    return () => {
      live = false;
    };
  }, [api]);

  // The goal is three lines in the log, and only a turn writes them, so the read
  // is rare and cheap: once when the stream is settled and again after every
  // finished turn. `settled` is that trigger -- it is null while a turn is in
  // flight, and the effect re-runs each time it turns from null back into a
  // status word.
  const settled =
    state.status === 'idle' || state.status === 'ended' ? state.status : null;
  const [goal, setGoal] = useState<Goal | null>(null);
  const [goalError, setGoalError] = useState<string | null>(null);

  // The subagent tree moves exactly when a turn ends -- a child is started by a
  // `subagent` tool call and settles inside the turn that started it, or a
  // later one -- so it is read on the same trigger as the goal. Reading it per
  // frame would re-walk every child log for numbers that cannot have changed.
  const [subagents, setSubagents] = useState<SubagentTree | null>(null);
  const [subagentError, setSubagentError] = useState<string | null>(null);
  const [subagentAttempt, setSubagentAttempt] = useState(0);
  // The child whose own log is open in the right-hand window. This is a view,
  // not a route: the parent transcript stays mounted and keeps its scroll.
  const [watchingSubagent, setWatchingSubagent] = useState<SubagentRow | null>(null);
  const openSubagentWindow = useCallback((row: SubagentRow) => {
    setWatchingSubagent(row);
  }, []);
  const closeSubagentWindow = useCallback(() => {
    setWatchingSubagent(null);
  }, []);
  useEffect(() => {
    if (settled === null) return;
    let live = true;
    api.subagents(sessionId).then(
      (value) => {
        if (!live) return;
        setSubagents(value);
        setSubagentError(null);
      },
      (error: unknown) => {
        if (!live) return;
        setSubagentError(
          error instanceof Error ? error.message : ui("dyn.944418c580"),
        );
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId, settled, subagentAttempt]);

  // The delivery report is a cache written by `h-agent verify --session` and
  // `h-agent pr`; it changes when a person runs one of those commands, never
  // during a turn. Read it on the same settle trigger as the subagent tree and
  // let a page reload be the only retry.
  const [delivery, setDelivery] = useState<DeliveryReport | null>(null);
  const [deliveryError, setDeliveryError] = useState<string | null>(null);
  // 右栏详情页内当前分面。默认工具：那里最先回答「这个会话能做什么」。
  const [detailsSection, setDetailsSection] = useState<SessionDetailSection>('tools');
  useEffect(() => {
    if (settled === null) return;
    let live = true;
    api.delivery(sessionId).then(
      (value) => {
        if (!live) return;
        setDelivery(value);
        setDeliveryError(null);
      },
      (error: unknown) => {
        if (!live) return;
        setDelivery(null);
        setDeliveryError(error instanceof Error ? error.message : '交付报告读取失败');
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId, settled]);

  useEffect(() => {
    if (settled === null) return;
    let live = true;
    let retry: ReturnType<typeof setTimeout> | null = null;
    // One retry before the failure is shown. The first read can race the load of
    // the document itself -- in the desktop shell the window navigates into this
    // session while the page is still settling -- and a red sentence in the
    // toolbar for a request that succeeds 400 ms later is a lie the reader has
    // no way to check.
    const read = (attempt: number): void => {
      api.getGoal(sessionId).then(
        (value) => {
          if (!live) return;
          setGoal(value);
          setGoalError(null);
        },
        // A goal that cannot be read must not take the turn controls with it:
        // the session still works, so the pill carries the failure and nothing
        // else changes.
        (error: unknown) => {
          if (!live) return;
          if (attempt === 0) {
            retry = setTimeout(() => {
              read(1);
            }, 400);
            return;
          }
          setGoalError(error instanceof Error ? error.message : ui("dyn.3744a9a833"));
        },
      );
    };
    read(0);
    return () => {
      live = false;
      if (retry !== null) clearTimeout(retry);
    };
  }, [api, sessionId, settled]);

  const [pendingSubmissions, setPendingSubmissions] = useState<readonly PendingSubmission[]>([]);
  const pendingSeq = useRef(0);
  const withEcho = useCallback(
    async <T,>(
      text: string,
      attachments: readonly OutgoingAttachment[],
      placement: PendingSubmission['placement'],
      run: () => Promise<T>,
    ): Promise<T> => {
      pendingSeq.current += 1;
      const requestId = `local-${String(pendingSeq.current)}-${String(Date.now())}`;
      const echoAttachments = echoAttachmentsOf(attachments);
      setPendingSubmissions((previous) => [
        ...previous,
        { requestId, text, attachments: echoAttachments, placement, time: Date.now() },
      ]);
      try {
        return await run();
      } finally {
        setPendingSubmissions((previous) =>
          previous.filter((item) => item.requestId !== requestId),
        );
      }
    },
    [],
  );
  const send = useCallback(
    (text: string, attachments: readonly OutgoingAttachment[], plan: boolean) =>
      withEcho(text, attachments, 'transcript', () =>
        store.sendMessage(text, attachments, plan),
      ),
    [store, withEcho],
  );
  const steer = useCallback(
    (text: string) => withEcho(text, [], 'steering', () => store.steerTurn(text)),
    [store, withEcho],
  );
  const stop = useCallback(() => store.cancelTurn(), [store]);

  // 忙碌时 Enter 走 durable next-turn inbox；队列行由 QueueDock 从日志投影读取，
  // 刷新、切页、其他客户端都能看到，也能编辑、撤回、转插话。
  const queueSend = useCallback(
    (text: string, attachments: OutgoingAttachment[], plan: boolean) =>
      withEcho(text, attachments, 'queue', () =>
        store.queueMessage(text, attachments, plan),
      ),
    [store, withEcho],
  );
  const retryTarget = useMemo(() => lastFailedTurn(state.rows), [state.rows]);
  // "Abandon" is a browser-local decision: the turn is already closed, so this
  // only remembers that this reader does not want the banner for it again.
  const [dismissed, setDismissed] = useState<number | null>(() => dismissedTurn(sessionId));
  useEffect(() => {
    setDismissed(dismissedTurn(sessionId));
  }, [sessionId]);
  const attentionTarget = useMemo(
    () => (retryTarget !== null && retryTarget.turn !== dismissed ? retryTarget : null),
    [retryTarget, dismissed],
  );
  // A ref, not only state: two clicks in the same tick both run before React
  // commits `disabled`, and each action would otherwise POST twice.
  const attentionRef = useRef(false);
  const [attention, setAttention] = useState<'retry' | 'continue' | null>(null);
  const runAttention = useCallback(
    async (kind: 'retry' | 'continue', action: () => Promise<unknown>) => {
      if (attentionRef.current) return;
      attentionRef.current = true;
      setAttention(kind);
      try {
        await action();
      } finally {
        attentionRef.current = false;
        setAttention(null);
      }
    },
    [],
  );
  const retryLastTurn = useCallback(
    () => runAttention('retry', () => store.retryLastTurn()),
    [runAttention, store],
  );
  const continueTurn = useCallback(
    () =>
      runAttention('continue', () =>
        store.sendMessage(
          ui(CONTINUE_TURN_PROMPT_KEY),
          [],
          false,
        ),
      ),
    [runAttention, store],
  );
  const abandonTurn = useCallback(() => {
    if (attentionTarget === null) return;
    dismissTurn(sessionId, attentionTarget.turn);
    setDismissed(attentionTarget.turn);
  }, [attentionTarget, sessionId]);
  // What the server says the last turn left unfinished, shown inside the
  // interrupted-turn banner. Read only while that banner is on screen; a host
  // API without `recovery` (or a failed read) leaves the banner exactly as it
  // was before the preview existed.
  const [recovery, setRecovery] = useState<RecoveryPreview | null>(null);
  const attentionTurn = attentionTarget?.turn ?? null;
  const recoveryWanted = attentionTurn !== null && state.status === 'idle';
  useEffect(() => {
    const load = api.recovery;
    if (!recoveryWanted || attentionTurn === null || load === undefined) {
      setRecovery(null);
      return;
    }
    let live = true;
    load.call(api, sessionId).then(
      (value) => {
        if (live) setRecovery(value);
      },
      () => {
        if (live) setRecovery(null);
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId, recoveryWanted, attentionTurn]);
  const runCommand = useCallback(
    (command: Parameters<typeof store.runCommand>[0]) => store.runCommand(command),
    [store],
  );
  const decide = useCallback(
    async (decision: ApprovalDecision, note?: string): Promise<void> => {
      await store.decide(decision, note);
    },
    [store],
  );
  const holdApproval = useCallback(
    (approvalId: string) => store.holdApproval(approvalId),
    [store],
  );
  const answerPendingQuestion = useCallback(
    async (approvalId: string, text: string): Promise<void> => {
      await store.decide('allow', text, approvalId);
    },
    [store],
  );
  const dismissPendingQuestion = useCallback(
    async (approvalId: string): Promise<void> => {
      await store.decide('deny', undefined, approvalId);
    },
    [store],
  );
  const dismiss = useCallback(() => store.clearActionError(), [store]);

  const running = state.status === 'running';
  // The turn is open while it waits for an approval too, so stopping stays
  // available there; only input closes, because the dialog owns the decision.
  const turnActive = running || state.status === 'awaiting_approval';

  // 运行时钟的起点取自投影里最后一个 turn/start，不另存一份状态；
  // 连接断开时 paused，时钟冻住而不是假装还在走。
  const runStart = useMemo(() => {
    if (!turnActive) return undefined;
    for (let i = state.rows.length - 1; i >= 0; i -= 1) {
      const row = state.rows[i];
      if (row !== undefined && row.kind === 'turn' && row.phase === 'start') return row.ts;
    }
    return undefined;
  }, [turnActive, state.rows]);
  // Counted from the projection, not stored twice: `blocks` is what the log
  // wrote, and the marks in `rows` are what those blocks hid.
  const blocksLabel = ui("dyn.6860e3146f", { v1: String(state.blocks.length) });

  // The centre column is always this one column. The IDE used to wrap the
  // transcript on a wide window; it is now the frame's right-hand dock, so the
  // transcript keeps its width when the dock opens and closes. `useWideLayout`
  // answers false where matchMedia does not exist, so a window that cannot be
  // measured never gets a dock it has no room for.
  const wide = useWideLayout();
  // 回合尾的改动行只负责「把右栏切到逐文件列表」；具体打开哪一页由 App 决定。
  // request 是本地递增信号：Workbench 可能还没挂载（右栏刚被打开），它一挂上就
  // 读到这个非零值并切到「本轮改动」，而不是先闪一下编辑器。
  const [changesRequest, setChangesRequest] = useState(0);
  const [changesTurn, setChangesTurn] = useState<number | null>(null);
  const openChanges = useCallback((turn: number) => {
    onOpenChanges?.();
    setChangesTurn(turn);
    setChangesRequest((current) => current + 1);
  }, [onOpenChanges]);
  const changeOpener = filesSlot !== null && onOpenChanges !== undefined ? openChanges : undefined;

  // Which promoted Morrow panel is open, if any. It is local to this session
  // screen: switching sessions closes it rather than leaving the previous
  // session's memory or schedule registry floating over a new transcript.
  const [utility, setUtility] = useState<SessionUtilityPanel | null>(null);
  useEffect(() => {
    setUtility(null);
  }, [sessionId]);

  // 聊天正文里点一个路径，要真的看得见它。右栏是一条 0px 宽的轨道：文件面板
  // 一直挂在里面（标签与草稿不能因为收起而丢掉），所以「打开文件」在收起状态
  // 下也会成功，只是打开在一个看不见的列里——那等于点击没反应。这里补上另一半：
  // 有请求进来时把右栏展开；窄屏展开成滑出层，桌面展开成第三列。
  useEffect(() => {
    if (filesSlot === null) return;
    return subscribeOpenInWorkbench(sessionId, () => {
      if (!rightOpen) onToggleRight();
    });
  }, [filesSlot, sessionId, rightOpen, onToggleRight]);

  // A 201 answer is a fact, not a guess: until the detail is re-read it is the
  // newest statement about which pack this session runs. Absent from both means
  // the log never recorded one, and the picker then says 未记录 — never general.
  const recorded = state.session?.workbench ?? '';
  const workbench =
    wb.lastSwitch !== null && wb.lastSwitch.sessionId === sessionId
      ? wb.lastSwitch.workbench
      : recorded === ''
        ? null
        : recorded;

  // 详情还没读回来（而且不是读失败）时，头部那两处事实都写「读取中…」。
  // 读失败时不写读取中：错误横幅已经把理由说清楚了，再写读取中是第二句谎。
  const detailLoading = state.session === null && state.loadError === null;

  // 画布抬头只复述日志已经写下的事实：哪个工作台、目标是什么、上一轮写了几个文件。
  // 不在这里新算「计划完成度」——那会把任务的进展说成一个界面猜出来的数字。
  const canvasPack = workbench === null ? null : (wb.packs.find((pack) => pack.slug === workbench) ?? null);
  const workbenchLabel = canvasPack === null
    ? (workbench === '' || workbench === null ? ui("dyn.62a11f7e31") : workbench)
    : canvasPack.builtin
      ? localizedWorkbenchName(canvasPack.slug, canvasPack.name)
      : canvasPack.name;
  const lastTurn = state.turnChanges[state.turnChanges.length - 1];
  const lastTurnEnd = state.rows.reduce<Extract<Row, { kind: 'turn' }> | null>(
    (found, row) => (row.kind === 'turn' && row.phase === 'end' ? row : found),
    null,
  );
  const lastTurnReason = lastTurnEnd?.reason ?? null;
  const changedFiles = lastTurn?.files.length ?? 0;
  const addedLines = lastTurn?.added ?? 0;
  const removedLines = lastTurn?.removed ?? 0;
  const taskChangeOpener =
    changeOpener !== undefined && lastTurn !== undefined
      ? () => {
          changeOpener(lastTurn.turn);
        }
      : undefined;
  // `state.version` moves on every published frame, including a frame that only
  // merged a tool result into an existing row. The rows array can then keep its
  // identity while its contents change; keying the memo on the version is what
  // makes a live `todo_write` reach the task bar without a reload.
  const plan = useMemo(() => latestPlan(state.rows), [state.rows, state.version]);
  // The credential box reads its status once per mount; a fresh object on every
  // streaming frame would turn that into one GET per frame.
  const credentialApi = useMemo(
    () => ({
      load: () => api.githubCredential(),
      save: (token: string) => api.saveGithubCredential(token),
      remove: () => api.removeGithubCredential(),
    }),
    [api],
  );
  const ciApi = useMemo(
    () => ({
      load: (id: string, query?: CiStatusQuery) => api.ciStatus(id, query),
      rerun: (id: string, request: CiRerunRequest) => api.rerunCi(id, request),
      review: (id: string, request: CiReviewRequest) => api.reviewCi(id, request),
      comment: (id: string, request: CiCommentRequest) => api.commentCi(id, request),
      merge: (id: string, request: CiMergeRequest) => api.mergeCi(id, request),
    }),
    [api],
  );
  const stateWord = state.connecting
    ? ui("status.connecting")
    : state.needsResync
      ? ui("status.resync")
      : state.status === 'awaiting_approval'
        ? ui("dyn.1d4631e011")
        : state.status === 'running'
          ? ui("status.running")
          : state.status === 'ended'
            ? ui("status.ended")
            : state.status === 'aborted'
              ? ui("status.aborted")
              : ui("status.live");
  const stateTone = state.connecting || state.needsResync
    ? 'muted'
    : state.status === 'awaiting_approval'
      ? 'wait'
      : state.status === 'running'
        ? 'busy'
        : state.status === 'ended' || state.status === 'aborted'
          ? 'muted'
          : 'good';
  // The connection tone and the task tone are different facts. A failed turn
  // leaves the stream idle, so only `turn/end` can make the task dot red.
  const taskTone =
    stateTone === 'good' && lastTurnReason === 'error'
      ? 'bad'
      : stateTone === 'good' &&
          (lastTurnReason === 'cancelled' ||
            lastTurnReason === 'blocked' ||
            lastTurnReason === 'interrupted' ||
            (lastTurnReason === 'completed' &&
              plan !== null &&
              plan.items.some((item) => item.status !== 'completed')))
        ? 'muted'
        : stateTone;
  const headerTitle = detailLoading
    ? ui("ui.f950213ab7")
    : state.session === null || (state.session.title ?? '').trim() === ''
      ? ui("dyn.16abc19987")
      : (state.session.title ?? '');
  const canvasHead = (
    <header className="cv-head" data-testid="workbench-canvas-head">
      <div className="cv-head-top">
        <span className="cv-kicker">{ui('ui.1569160c6e')}</span>
        <span className="cv-workbench" title={workbench ?? undefined}>
          {workbenchLabel}
        </span>
        <span className="cv-state">
          <span className={`cv-state-dot cv-state-dot-${stateTone}`} aria-hidden="true" />
          {stateWord}
        </span>
      </div>
      <div className="cv-metrics">
        <span className="cv-metrics-label">{ui('ui.3d32e0a3a6')}</span>
        <span>
          <b>{String(changedFiles)}</b>{fileUnit(changedFiles)}</span>
        <span className="cv-add">{`+${String(addedLines)}`}</span>
        <span className="cv-del">{`−${String(removedLines)}`}</span>
        {goal !== null && (
          <span>{ui("dyn.8df4dd3b28", { v1: String(currentRound(goal)), v2: String(goal.maxRounds) })}</span>
        )}
        {state.session?.model !== undefined && state.session.model !== '' && (
          <span>{state.session.model}</span>
        )}
      </div>
      <WorkSurfaceDetails
        plan={plan}
        files={lastTurn?.files ?? []}
        addedLines={addedLines}
        removedLines={removedLines}
        workspace={state.session === null ? '' : workspaceName(state.session.workspace)}
        workspacePath={state.session?.workspace ?? ''}
        workbench={workbenchLabel}
        model={state.session?.model ?? ''}
        blocksLabel={state.blocks.length > 0 ? blocksLabel : null}
      />
    </header>
  );

  // 包一旦确定就报上去（详情落地、或切换拿到 201）。App 拿它决定右栏开哪一页。
  useEffect(() => {
    onWorkbenchKnown?.(workbench);
  }, [workbench, onWorkbenchKnown]);

  const agent = (
    <>
      {state.loadError !== null && (
        <ErrorBanner
          title={ui('ui.971868dbae')}
          detail={state.loadError}
          action={{ label: ui("retry"), onClick: () => store.reload() }}
        />
      )}

      {state.actionError !== null && (
        <ErrorBanner detail={state.actionError} action={{ label: ui("close"), onClick: dismiss }} />
      )}

      {state.needsResync && (
        <p className="banner banner-warn">{ui('ui.c4865f4478')}</p>
      )}

      {chatView ? (
        // DSH 的 ChatView 自带滚动、贴底、回合轨与运行时钟，所以上面那条
        // RunningStatus 不能再画一遍（会同时出现两个「正在思考」）。
        <ChatViewHost
          sessionId={sessionId}
          rows={state.rows}
          rowKeys={state.rowKeys}
          emptyHint={ui('ui.5e236e8a56')}
          running={state.status === 'running'}
          connecting={state.connecting}
          cwd={state.session?.workspace ?? undefined}
          turnChanges={state.turnChanges}
          pendingSubmissions={pendingSubmissions}
          hasOlder={state.hasOlder}
          loadingOlder={state.loadingOlder}
          historyError={state.historyError}
          onLoadOlder={() => void store.loadOlder()}
          onForkAt={(seq) => void store.forkAt(seq)}
          {...(onOpenExternalLink === undefined ? {} : { onOpenExternalLink })}
          {...(changeOpener === undefined ? {} : { onOpenChanges: changeOpener })}
        />
      ) : (
        <>
          <Transcript
            rows={state.rows}
            rowKeys={state.rowKeys}
            emptyHint={ui('ui.5e236e8a56')}
            turnChanges={state.turnChanges}
            {...(changeOpener === undefined ? {} : { onOpenChanges: changeOpener })}
          />

          {/* 运行时钟放在虚拟化列表之外：它不是日志里的一行，不该进高度缓存。 */}
          {turnActive && <RunningStatus startTime={runStart} paused={state.connecting} t={chatT} />}
        </>
      )}

      {state.pendingApproval !== null && (
        <ApprovalDialog pending={state.pendingApproval} onDecide={decide} onHold={holdApproval} />
      )}

      {(state.session?.pendingQuestions ?? []).length > 0 && (
        <PendingQuestions
          questions={state.session?.pendingQuestions ?? []}
          onAnswer={answerPendingQuestion}
          onDismiss={dismissPendingQuestion}
        />
      )}

      {/* The newest turn failed, or the operator stopped it: offer the three
          honest choices and only when no turn is open. Continue sends a new
          instruction, retry re-sends the logged prompt, abandon only hides
          this banner in this browser. The server still decides what it accepts. */}
      {attentionTarget !== null && state.status === 'idle' && (
        <RetryTurnBanner
          target={attentionTarget}
          busy={attention}
          recovery={recovery}
          onContinue={() => void continueTurn()}
          onRetry={() => void retryLastTurn()}
          onAbandon={abandonTurn}
        />
      )}

      {/* 统计条在 composer 上方（DSH 的 dock 位置）；它只报日志里记下的事。 */}
      <ChatStatsBar rows={state.rows} rowKeys={state.rowKeys} />

      <QueueDock
        api={api}
        sessionId={sessionId}
        running={running}
        refreshKey={state.inboxSeq}
      />

      <Composer
        disabled={state.status === 'awaiting_approval'}
        disabledReason={ui('ui.3b475c8a63')}
        onSend={send}
        running={turnActive}
        {...(prefs.busyEnter === 'queue' ? { onQueue: queueSend } : { onSteer: steer })}
        onStop={stop}
        onCommand={runCommand}
        modelSlot={
          <ModelChip
            api={api}
            persist={(model) => api.selectModel(model).then((reply) => ({ model: reply.model }))}
            className="composer-model"
            testId="composer-model"
          />
        }
      />

      <StatusBar
        session={state.session}
        status={state.status}
        sessionId={state.session?.id ?? sessionId}
        lastSeq={state.lastSeq}
        connecting={state.connecting}
        needsResync={state.needsResync}
        streamError={state.streamError}
      />
    </>
  );

  const dock =
    filesSlot !== null
      ? createPortal(
          // Suspense 贴着 lazy 组件放，而不是包住整个会话视图：只有右栏在等，
          // 转录、输入框与状态栏照旧可用。fallback 见 workbenchLoading。
          <Suspense fallback={workbenchLoading()}>
            <LazyWorkbench
              dock
              compact={!wide}
              head={canvasHead}
              sessionId={sessionId}
              connecting={state.connecting}
              needsResync={state.needsResync}
              turnChanges={state.turnChanges}
              agentWrite={state.agentWrite}
              terminal={terminalStore}
              changesRequest={changesRequest}
              changesTurn={changesTurn}
            />
          </Suspense>,
          filesSlot,
        )
      : null;

  // 计划页与工作区页一样用 portal 进 App 拥有的槽位：切换页签或收起右栏都不
  // 重挂载，读者滚到哪、面板读到哪，再打开时还在。
  const planDock =
    planSlot !== null
      ? createPortal(<PlanPanel plan={plan} />, planSlot)
      : null;

  // 摘要条和整页计划用不同的槽：摘要常驻在工作区/终端页上方，只有打开计划页
  // 才让位。没有计划时不画空条，而不是留一块等着未来填。
  const planSummary =
    planSummarySlot !== null && plan !== null
      ? createPortal(<PlanStrip plan={plan} onOpen={onOpenPlan} />, planSummarySlot)
      : null;

  // 会话详情页。它和计划页一样 portal 进 App 持有的槽位：切页签或收起右栏
  // 都不重挂载，交付表单里的草稿和成本面板刚读到的数字都还在。五个分面在
  // SessionDetails 内按访问懒挂载，打开「工具」不会顺手发五个请求。
  const detailSections: Record<SessionDetailSection, React.ReactNode> = {
    tools: <CapabilityPanel names={state.toolNames} report={report} reportError={reportError} defaultOpen />,
    subagents: (
      <SubagentPanel
        tree={subagents}
        error={subagentError}
        onPrompt={async (child, text) => {
          await api.promptSubagent(sessionId, child, text);
          setSubagentAttempt((previous) => previous + 1);
        }}
        onInterrupt={async (child) => {
          await api.interruptSubagent(sessionId, child);
          setSubagentAttempt((previous) => previous + 1);
        }}
        onSpawn={async (prompt) => {
          await api.spawnSubagent(sessionId, { prompt });
          setSubagentAttempt((previous) => previous + 1);
        }}
        onRetry={async (child) => {
          await api.retrySubagent(sessionId, child);
          setSubagentAttempt((previous) => previous + 1);
        }}
        onOpen={openSubagentWindow}
      />
    ),
    delivery: (
      <DeliveryPanel
        report={delivery}
        error={deliveryError}
        sessionId={sessionId}
        publish={(id, request) => api.publishPr(id, request)}
        credential={credentialApi}
        ci={ciApi}
        defaultOpen
      />
    ),
    usage: <UsagePanel session={sessionId} load={(id) => api.usage(id)} />,
    teams: (
      <TeamBoards
        load={() => api.teams()}
        roster={() => api.teamRoster()}
        dispatch={(team, maxParallel) => api.dispatchTeam(team, maxParallel)}
        log={(board) => api.teamLog(board)}
        stop={(board) => api.stopTeam(board)}
        retry={(board, team) => api.retryTeam(board, team)}
        enqueue={(board, request) => api.enqueueTask(board, request)}
        retryTask={(board, id) => api.retryTeamTask(board, id)}
        reopenTask={(board, id) => api.reopenTeamTask(board, id)}
      />
    ),
  };
  const detailsDock =
    detailsSlot !== null && detailsSlot !== undefined
      ? createPortal(
          <SessionDetails
            section={detailsSection}
            onSection={setDetailsSection}
            sections={detailSections}
          />,
          detailsSlot,
        )
      : null;

  // The child transcript is a window over the right dock, not a replacement
  // for the parent. It portals to <body> so the dock's overflow and width
  // cannot clip it; the parent column underneath is untouched.
  const subagentWindow =
    watchingSubagent === null
      ? null
      : createPortal(
          <SubagentWindow
            api={api}
            child={watchingSubagent}
            live={watchingSubagent.timing?.active === true}
            onClose={closeSubagentWindow}
          />,
          document.body,
        );

  return (
    <main className="screen screen-session">
      {/* 标题是会话的第一句话，不是它的编号。还没发过消息的会话没有标题，
          写「未命名会话」，不把内部 id 抬到标题位置。 */}
      <SessionHeader
        title={headerTitle}
        status={headerStatus(state)}
        workbench={workbench}
        packs={visibleWorkbenches(wb.packs)}
        model={state.session?.model ?? ''}
        loading={detailLoading}
        switching={wb.switching}
        switchError={wb.switchError}
        rightOpen={rightOpen}
        rightAvailable
        onToggleRight={onToggleRight}
        onSwitch={switchPack}
        onRename={(title) => void store.rename(title)}
        onRegenerateTitle={() => void store.regenerateTitle()}
        onOpenSearch={() => setUtility('search')}
        onOpenHost={onOpenHost}
        onOpenDetails={onOpenDetails}
        onOpenMemory={
          state.session === null ? undefined : () => setUtility('memory')
        }
        onOpenSchedules={() => setUtility('schedules')}
        onOpenGoal={() => setUtility('goal')}
        onOpenInbox={() => setUtility('inbox')}
        onOpenMaintenance={() => setUtility('maintenance')}
        onOpenGuard={() => setUtility('guard')}
        onOpenInspector={() => setUtility('inspector')}
        onBack={onBack}
      />
      <TaskBar
        goal={goal}
        goalError={goalError}
        status={state.status}
        lastTurnReason={lastTurnReason}
        tone={taskTone}
        plan={plan}
        changedFiles={changedFiles}
        addedLines={addedLines}
        removedLines={removedLines}
        workspace={state.session === null ? '' : workspaceName(state.session.workspace)}
        workspacePath={state.session?.workspace}
        blocksLabel={state.blocks.length > 0 ? blocksLabel : null}
        blocksTitle={
          state.blocks.length > 0
            ? ui("dyn.429c843950", { v1: state.blocks.map((block) => block.blockId).join(', ') })
            : null
        }
        rightAvailable
        onOpenPlan={onOpenPlan}
        onOpenChanges={taskChangeOpener}
      />
      {agent}
      {dock}
      {planSummary}
      {planDock}
      {detailsDock}
      {subagentWindow}
      {utility !== null && (
        <Suspense fallback={null}>
          <SessionUtilities
            api={api}
            sessionId={sessionId}
            workspace={state.session?.workspace ?? ''}
            running={running}
            inboxSeq={state.inboxSeq}
            panel={utility}
            goal={goal}
            onGoalChanged={setGoal}
            onClose={() => setUtility(null)}
          />
        </Suspense>
      )}
    </main>
  );
}