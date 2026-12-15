// 框架缝的类型子集（h 重写，形状照 DSH dsh-client-ui-slots 裁出）。
// 原版 slots.ts 有 21KB、牵着 cordis 的 service 类型；这里只声明搬过来的组件
// 真正解构的成员。DSH 的 ChatView 把这些钩子当 props 传下去，所以我们用
// 「props 里带钩子」的同一形状，只是由适配层实现。
import type { RefObject, ReactNode } from 'react';
import type { MarkdownFileMentions } from '../shims/primitives';
import type { PendingSubmission } from '../shims/session-controller';
import type { TranscriptViewMode } from '../shims/chat-settings';
import type { FlowMotionRows } from '../chat/flow-motion';
import type { AssistantChatData, ChatNode, ChatNodeDataMap, ChatNodeKind } from './chat-nodes';
import type {
  CommandNode, CompactionSummaryNode, ConversationTurn, GroupKey, NodeReference,
  RenderEntry, TextInteractionGesture,
} from './conversation';
import type { ImageAttachment, UserContentAttachment, UserContentData, UserContentInput, UserTextFacts } from './nodes';

import type { ProcessGroupData } from './process-groups';
import type { ChatSnapshot, ChatTurnProcessPresentation } from './snapshot';
import type { ChatStoreState } from './store';

/** 读快照的订阅钩子：selector 只有它算出来的部分变了才重渲染。 */
export type UseChat = <T>(selector: (snapshot: ChatSnapshot) => T) => T;
/** 能力开关（DSH 的 access 服务）：h 目前恒为 true 或按配置。 */
export type UseAccess = (feature: string) => boolean;
/** 用量细节档位；detailed 才在回合尾挂用量面板。 */
export type PerformanceUsageMode = 'compact' | 'detailed';
export type UsePerformanceUsage = <T>(selector: (mode: PerformanceUsageMode) => T) => T;

export type ChatTranslate = (key: string, params?: Record<string, string | number>) => string;

/** 打开文件时可选的落点：宿主没有行号跳转就忽略它。 */
export interface OpenFileOptions {
  readonly line?: number;
}

/** ChatView 传给 flow 槽的宿主上下文：正在跑的流式动画。 */
export interface ChatFlowHookContext {
  readonly motion: FlowMotionRows;
}

/** 持久化的滚动位置：锚点键、锚点相对滚动区顶部的偏移、原始 scrollTop。 */
export interface ChatScrollPosition {
  readonly anchorKey: string;
  readonly anchorTop: number;
  readonly scrollTop: number;
}

/** 阅读位置的存取：宿主决定存哪里（我们存内存，DSH 存会话设置）。 */
export interface ChatScrollActions {
  /** null 表示读者在跟尾部——存位置没有意义，忘掉旧的。 */
  save(position: ChatScrollPosition | null): void;
  read(): ChatScrollPosition | null;
}

/** 文件拖入的通路：宿主没有文件面板时传空实现。 */
export type FileDragActions = Readonly<Record<string, unknown>>;

/** 会话视图快照里 ChatView 真正读到的一件事：分组后的渲染条目。 */
export interface ConversationSnapshot {
  readonly views: {
    grouped(target: 'chat'): { readonly entries: readonly RenderEntry[] } | undefined;
  };
}

export type UseConversation = <T>(selector: (snapshot: ConversationSnapshot) => T) => T;

/** 会话列表快照：只为了拿工作区根目录。 */
export interface SessionsSnapshot {
  readonly byId: Readonly<Record<string, { readonly cwd?: string } | undefined>>;
}

export type UseSessions = <T>(selector: (snapshot: SessionsSnapshot) => T) => T;

/** 宿主侧的整日志投影（轮纲、收件箱）；我们没有这两块，恒 undefined。 */
export type UseProjection = <K extends string>(key: K) => unknown;

/** 当前可用的文本交互 id 列表。 */
export type UseInteractionIds = <T>(selector: (ids: readonly string[]) => T) => T;

/** 把手势转交给已注册的交互；返回接手的那个 id，没人接手时为 null。 */
export type DispatchInteraction = (gesture: TextInteractionGesture) => string | null;

/** 右键菜单：原件从它拿触发器的属性绑定。 */
export type UseContextMenu = () => {
  readonly getTriggerProps: (resolve: () => unknown) => ContextMenuTriggerProps;
};

/** 全部 Chat 座位需要的 props：原件从这些钩子里取数据。 */
export interface ChatViewSlotProps {
  readonly useSession: UseSession;
  readonly useChat: UseChat;
  readonly useConversation: UseConversation;
  readonly useSessions: UseSessions;
  readonly renderSlot: RenderSlot;
  readonly sessionId: string;
  /** 打开文件；返回的 Promise 拒绝时 ChatView 会弹「打不开」对话框。 */
  readonly openFile: (path: string, options?: OpenFileOptions) => Promise<void>;
  readonly openExternalLink: (url: string) => void;
  readonly resolveFilePath: (path: string) => string;
  readonly useContextMenu: UseContextMenu;
  readonly loadOlder: () => void;
  readonly consumeOlder: () => boolean;
  readonly loadThrough: (seq: number) => Promise<void>;
  readonly loadImage: LoadImage;
  readonly inspectCall: (callId: string) => void;
  readonly chatScroll: ChatScrollActions;
  readonly forkAt: (seq: number) => void;
  readonly usePresentation: UsePresentation;
  readonly useProjection: UseProjection;
  readonly useInteractionIds: UseInteractionIds;
  readonly dispatchInteraction: DispatchInteraction;
  readonly t: ChatTranslate;
  readonly fileDrag: FileDragActions;
}

export type LoadImage = (attachment: ImageAttachment) => Promise<string>;

/** 一组过程节点：成员引用 + 这一组的业务数据。 */
export interface ChatGroupView {
  readonly members: readonly NodeReference[];
  readonly data: ProcessGroupData;
}

export type UseChatGroup = <T>(key: GroupKey, selector: (group: ChatGroupView | undefined) => T) => T;

/** 读一个节点；带选择器时只订阅选择器算出来的那部分。 */
export interface UseChatNode {
  (key: string): ChatNode | undefined;
  <T>(key: string, selector: (node: ChatNode | undefined) => T): T;
}

export type UseChatNodeProcess = (key: string) => ChatTurnProcessPresentation | undefined;

export type UseChatNodeBottom = (key: string) => boolean;

export type UseStore = <T>(selector: (state: Readonly<ChatStoreState>) => T) => T;

export interface ChatActions {
  setTurnProcessOpen(turn: number, answerStep: number, open: boolean): void;
}

export interface PresentationPolicy {
  settledReasoningPreview: boolean;
  /** 整个回合收进「过程」里折叠（h 不用它：我们按条目折叠）。 */
  foldCompletedTurns: boolean;
  /** 过程怎么分组：collapsed＝完成的组收成一行头；history/flat 留给将来。 */
  stepGrouping: 'collapsed' | 'history' | 'flat';
  collapseTiming: 'next-input' | 'immediate';
  /** 直播中的过程标题是否带细节文字。 */
  liveProcessDetail: boolean;
  /** 回复行是否留在折叠之外。 */
  foldedReplies: 'all' | 'final';
  /** 阅读档：compact 只留正文，full 画全部过程。 */
  mode: TranscriptViewMode;
}

export type UsePresentation = <T>(selector: (policy: PresentationPolicy) => T) => T;

/** 折叠用的 ref：原件既把它当 ref 用（.current），也当订阅点用。 */
export type UseGroupAction = (hidden: boolean, reveal: () => void) => RefObject<HTMLDivElement | null>;

/** 头部显隐（DSH 用它给「头部随折叠长出来」的动画）；h 目前只记录可见性。 */
export type UseGroupHeaderAction = (ref: RefObject<HTMLDivElement | null>, visible: boolean) => void;

export interface UseDisclosureResult {
  expanded: boolean;
  setExpanded: (open: boolean) => void;
  toggle: () => void;
}

export type UseDisclosure = () => UseDisclosureResult;

export interface ChatNodeHookContext {
  readonly turnData: unknown;
  readonly disclosureReset: { getSnapshot(): number; set(next: number): void };
  readonly useGroupAction: UseGroupAction;
}

/** 正文文件提及通路：把已结束回合里的路径变成可点链接。 */
export interface ChatFileMentions {
  forClosing(
    owner: TurnTailOwnerProps,
    sessionId: string,
    getFileTriggerProps?: (path: string) => ContextMenuTriggerProps,
  ): MarkdownFileMentions | undefined;
}

/** 呈现策略注入（原件按折叠策略决定开合）。 */
export interface PresentationInjected {
  readonly usePresentation: UsePresentation;
}

/** 助手节点额外需要的两个钩子。 */
export interface AssistantNodeInjected {
  readonly useDisclosure: UseDisclosure;
  readonly useGroupAction: UseGroupAction;
  readonly useTurnData: <T>(selector: (data: unknown) => T) => T;
  readonly usePresentation: UsePresentation;
  readonly sessionId: string;
  readonly useContextMenu: (target: unknown) => unknown;
}

/** 命令行的宿主 props。 */
export interface CommandRowOwnerProps {
  readonly node: CommandNode;
  /** 手动压缩事务的摘要标记；只有 /compact 这类命令带。 */
  readonly compaction?: CompactionSummaryNode;
}

export interface ChatNodeOwnerProps {
  /** 会话授权的图片加载器。 */
  loadImage: LoadImage;
  groupPart?: 'reasoning' | 'response';
  cwd?: string;
  /** 打开文件（宿主没有文件面板时传空实现）。 */
  openFile: (path: string, options?: { readonly line?: number }) => void;
  /** 跳到某次工具调用；没有该面板时传空实现。 */
  inspectCall: (callId: string) => void;
  /** 从某个序号分叉。 */
  forkAt: (seq: number) => void;
  /** 这个节点所属回合的过程展开态（宿主没接整回合折叠时不给）。 */
  turnProcess?: TurnProcessOwnerProps;
}

/** 渲染一个业务节点。第三个参数带上「未知节点」的兜底与钩子上下文。 */
export type ChatNodeRenderOptions = {
  readonly entryKey: string;
  readonly hookContext: ChatNodeHookContext;
  readonly fallback: ReactNode;
};

export type SlotCall =
  | { key: 'conversation.chat.reasoning.body'; rawText: string; text: string; running: boolean }
  | { key: 'conversation.chat.message.images'; images: readonly { attachment: ImageAttachment }[]; loadImage: LoadImage; align: 'start' | 'end'; compact?: boolean }
  | ({ key: 'conversation.chat.turnTail' } & TurnTailOwnerProps)
  | { key: 'conversation.chat.assistant-actions'; messageId: string }
  | { key: 'conversation.chat.commandview'; node: ChatNode }
  | { key: 'conversation.chat.user.content'; node: ChatNode }
  | { key: 'conversation.chat.user.images'; images: readonly ImageAttachment[]; loadImage: LoadImage; align: 'start' | 'end'; compact?: boolean };

/**
 * 渲染一个宿主槽。
 *
 * DSH 有 20 多个槽键，每个都有自己的 props；我们只实现其中几个，剩下的由宿主
 * 填 null。为了不让「搬下一件」变成「再补一个联合成员」，这里放宽到任意键与任意
 * 参数——SlotCall 保留作文档，指出我们确实实现过哪些键。
 */
export type RenderSlot = (key: string, ...rest: readonly unknown[]) => ReactNode;

export type FactoryCall =
  | {
    key: 'conversation.user.text';
    text: string;
    facts: UserTextFacts;
    interactive: boolean;
    ellipsis: boolean;
  }
  | {
    /** 用户正文：气泡里的正文与附件，宿主决定用哪套渲染。 */
    key: 'conversation.chat.user.content';
    content: UserContentData;
    loadImage: LoadImage;
    facts?: UserTextFacts;
    interactive?: boolean;
  }
  | {
    /** 推理正文：显示文本 + 是否仍在流式 + 可选的本地化标签。 */
    key: 'conversation.chat.reasoning.content';
    text: string;
    running: boolean;
    labels?: unknown;
    /** 工厂自己决定要不要用本地化；默认实现会退回 Chat 的默认标签。 */
    t?: ChatTranslate;
  };

export type RenderFactorySlot = <Key extends FactoryCall['key']>(
  key: Key,
  props: Omit<Extract<FactoryCall, { key: Key }>, 'key'>,
) => ReactNode;

/** 一条节点所属回合的过程展开态：原件用它决定「这一行现在算不算被折起来」。 */
export interface TurnProcessOwnerProps {
  readonly foldable: boolean;
  /** 这一轮里有可折叠的过程内容。 */
  readonly hasContent: boolean;
  readonly open: boolean;
  readonly setOpen: (open: boolean) => void;
  readonly spec: ChatNodeDataMap['turn-process'];
}

/** 右键菜单的手势绑定：本树没有菜单，只透传形状。 */
export interface ContextMenuTriggerProps {
  readonly [key: string]: unknown;
}

/** 配额提示的稳定失败码（两种都会抬出同一个全局提示）。 */
export type QuotaNoticeCode = 'QUOTA' | 'ACCOUNT_QUOTA';

/** 正在展示的提示；seq 用来重挂，让后来的提示重新计时。 */
export interface QuotaNoticeState {
  readonly code: QuotaNoticeCode;
  readonly seq: number;
}

/** 配额提示所有者的数据：文案 + 关闭 + 保持打开。 */
export interface QuotaNoticeOwnerProps {
  readonly code: QuotaNoticeCode;
  readonly message: string;
  readonly dismiss: () => void;
  /** 取得一个 hold；返回幂等的释放函数。 */
  readonly keepOpen: () => () => void;
}

/** 配额提示宿主需要的注入面：当前提示 + 关闭。 */
export interface QuotaNoticeInjected {
  readonly useNotice: <T>(selector: (state: QuotaNoticeState | null) => T) => T;
  readonly dismissNotice: () => void;
  /** 持有提示不让后来的替换；返回释放函数。 */
  readonly keepNoticeOpen: () => () => void;
  /** 槽链渲染：命中插件槽就用插件，否则用 fallback。 */
  readonly renderSlotChain: (key: string, owner: unknown, options: { fallback: ReactNode }) => ReactNode;
}

export type QuotaNoticeHostProps = QuotaNoticeInjected & {
  readonly t: ChatTranslate;
};

/** 会话打开的状态：还在读历史、读好了、或者读失败。 */
export type SessionOpenState = 'loading' | 'open' | 'error';

/** 历史分页的状态：这一屏之前还有没有、加载中、失败。 */
/**
 * 历史分页的六种状态。`idle` 与 `pendingConsumption` 是 DSH 滚动控制器自己用的
 * 中间态：`pendingConsumption` = 旧页已插入、但视口还没消费完（此时不能再取下一页，
 * 否则会重复插入）。少了这两个值，tsc 会把两个真实分支判成「不可能」。
 */
export type HistoryLoadStatus =
  | 'idle'
  | 'loading'
  | 'processing'
  | 'pendingConsumption'
  | 'complete'
  | 'error';

/** 打开会话失败的事实：错误码与原文，界面照实显示。 */
export interface SessionOpenError {
  readonly message: string;
  readonly code: string;
}

/**
 * 宿主会话快照：ChatView 与 flow 读的会话事实。
 *
 * 字段都是必需的——「没有更多历史」和「还不知道有没有」是两件事，用 undefined
 * 表示后者会让重试按钮按错分支。宿主必须明确回答。
 */
export interface SessionSnapshot {
  readonly running: boolean;
  readonly openState: SessionOpenState;
  readonly openError: SessionOpenError | null;
  readonly hasMore: boolean;
  readonly loadingOlder: boolean;
  readonly historyLoadStatus: HistoryLoadStatus;
  readonly historyWasPartial: boolean;
  /** 已提交但还没有落进日志的输入（本地回声）。 */
  readonly pendingSubmissions: readonly PendingSubmission[];
}

export type UseSession = <T>(selector: (snapshot: SessionSnapshot) => T) => T;

/** 连接状态：原件只用来判断「断开时运行时钟要暂停」。 */
export type UseConnectionState = <T>(selector: (state: string) => T) => T;

/** 宿主待处理的引导消息（还没有落进日志的那一条）。 */
export interface ChatPendingSteering {
  readonly id: string;
  readonly content: readonly unknown[];
  readonly time?: number;
}

export interface ChatFlowSlotProps {
  /** 这一屏的条目：节点与过程组，顺序就是日志顺序。 */
  readonly entries: readonly import('./conversation').RenderEntry[];
  /** 还没落盘的输入：本地提交回声与宿主待处理引导。 */
  readonly pendingInputs: readonly (PendingSubmission | ChatPendingSteering)[];
  /** 最近一次用户输入所在的回合号；流程用它判断空过程头该落在哪。 */
  readonly lastInputTurn?: number;
  readonly useSession: UseSession;
  readonly useChat: UseChat;
  readonly useConnectionState: UseConnectionState;
  readonly t: ChatTranslate;
  readonly useChatGroup: UseChatGroup;
  readonly useChatNode: UseChatNode;
  readonly useChatNodeProcess: UseChatNodeProcess;
  readonly useChatNodeBottom: UseChatNodeBottom;
  readonly usePresentation: UsePresentation;
  readonly useStore: UseStore;
  readonly actions: ChatActions;
  readonly useGroupAction: UseGroupAction;
  readonly useGroupHeaderAction: UseGroupHeaderAction;
  readonly renderSlot: RenderSlot;
  readonly renderFactorySlot: RenderFactorySlot;
  readonly loadImage: LoadImage;
  readonly deferCollapse: boolean;
  readonly cwd?: string;
  readonly openFile: (path: string, options?: { readonly line?: number }) => void;
  readonly inspectCall: (callId: string) => void;
  readonly forkAt: (seq: number) => void;
}

/** 节点座位从框架注入的两只钩子。 */
export interface ChatNodeInjected {
  readonly useChat: UseChat;
  readonly useAccess: UseAccess;
}

/** 用量注入面：只有需要它的座位才声明。 */
export interface PerformanceUsageInjected {
  readonly usePerformanceUsage: UsePerformanceUsage;
}

/** 回合尾插槽的 owner：告诉宿主「这一轮、这个序号」可以在哪里落额外动作。 */
export interface TurnTailOwnerProps {
  /** 回合对象本身：宿主据此知道这一轮起止。 */
  readonly turn: ConversationTurn;
  readonly seq: number;
  readonly openFile?: (path: string, options?: { readonly line?: number }) => void;
}

/** 一个业务节点视图拿到的 props：节点本体、翻译、宿主钩子。 */
export type ChatNodeViewProps<Kind extends ChatNodeKind = ChatNodeKind> = ChatNodeOwnerProps
  & ChatNodeInjected
  & ChatNodeSlotInjected
  & {
    readonly node: ChatNode<Kind>;
    readonly t: ChatTranslate;
  };

/** 节点渲染器从框架注入的钩子与身份。 */
export interface ChatNodeSlotInjected {
  /** 工厂槽渲染器：正文这类可替换片段由宿主的注册表决定画什么。 */
  readonly renderFactorySlot: RenderFactorySlot;
  readonly sessionId: string;
  readonly useDisclosure: UseDisclosure;
  readonly useGroupAction: UseGroupAction;
  /** 取某个种类的回合数据节点（例如 'turn-tail'）。 */
  readonly useTurnData: <Kind extends ChatNodeKind>(kind: Kind) => ChatNodeDataMap[Kind] | undefined;
  readonly usePresentation: UsePresentation;
  readonly useContextMenu: () => {
    readonly getTriggerProps: (resolve: () => unknown) => ContextMenuTriggerProps;
  };
}

export type { UserContentAttachment, UserContentData, UserContentInput, UserTextFacts };
export type { AssistantChatData };
