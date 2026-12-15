// h 侧的「会话节点」类型子集（形状照 DSH dsh-client-ui-conversation 裁出，MIT）。
// DSH 的这些类型由会话控制器从实时事件流投影而来；h 的投影在我们自己的
// state 层（rows.ts → chatEntries.ts），所以这里只声明原件真正读到的成员：
// 一个节点有 key/kind/data/anchorSeq/location/groupTree，位置能指出它属于哪一轮。
// 没有生产者的字段一律不声明——补一个没人写的字段只会是谎。

import type { AssistantBlock, UserContentFile } from './nodes';
export type { UserContentFile };

export type { AssistantBlock } from './nodes';
export type { AssistantBlock as AssistantContentBlock } from './nodes';

/** 稳定分组键：Chat 的 group 引用以此在 store 里定位一组过程节点。 */
export type GroupKey = string;

/** 组内成员引用；groupPart 区分同一个 assistant-step 的推理行与回复行。 */
export interface NodeReference {
  /** 成员就是一条节点引用，渲染键按 'node' 形态算（chatRenderKey 读的就是它）。 */
  readonly kind: 'node';
  readonly key: string;
  readonly groupPart?: 'reasoning' | 'response';
}

/** 图片附件引用：h 的日志里还没有图片块，先按 DSH 的形状声明，供插槽类型收敛。 */
export interface ImageAttachment {
  /** Blob id in the session log; the loader fetches it from the attachment route. */
  readonly id?: string;
  /** Already-resolved URL, when a host has one (not written by this log). */
  readonly url?: string;
  readonly mimeType: string;
  readonly name?: string;
  readonly size?: number;
}

/** Chat 流的渲染条目：单节点或过程组。 */
export type RenderEntry =
  | { readonly kind: 'node'; readonly key: string; readonly groupPart?: 'reasoning' | 'response' }
  | { readonly kind: 'group'; readonly key: string };

/** 位置数据仓库：一轮/一步各自挂自己的业务数据。 */
export interface ConversationLocationDataStore<Map extends object> {
  get<Kind extends keyof Map>(kind: Kind): Map[Kind] | undefined;
}

export interface ConversationTurnDataMap {}
export interface ConversationStepDataMap {}

export interface ConversationTurnEnd {
  readonly time: number;
  readonly data: { readonly reason: { readonly kind: string } };
}

/** 一轮的结构事实。end 只在轮结束时存在——这就是「是否结束」的判据。 */
export interface ConversationTurn {
  readonly turn: number;
  readonly status: 'open' | 'closed';
  readonly start?: { readonly time: number };
  readonly end?: ConversationTurnEnd;
  readonly data: ConversationLocationDataStore<ConversationTurnDataMap>;
}

export interface ConversationStep {
  readonly turn: number;
  readonly step: number;
  readonly data: ConversationLocationDataStore<ConversationStepDataMap>;
}

/** 节点所属位置。h 只产出 turn / step 两种；其余留给将来的上下文节点。 */
export type ConversationLocation =
  | { readonly kind: 'turn'; readonly turn: ConversationTurn }
  | { readonly kind: 'step'; readonly turn: ConversationTurn; readonly step: ConversationStep }
  | { readonly kind: 'session' };

/** 投影后的节点外壳；Chat 层在 chat-nodes.ts 里补 target/anchorSeq/visibility。 */
export interface ConversationViewNode {
  readonly key: string;
  readonly kind: string;
  readonly data: unknown;
}

/** 时间线快照：轮顺序与按轮取。 */
export interface ConversationTimelineSnapshot {
  readonly turnOrder: readonly number[];
  readonly turns: ReadonlyMap<number, ConversationTurn>;
}

export interface ConversationNode {
  readonly key: string;
  readonly kind: string;
}

export interface AssistantMessageNode {
  readonly key: string;
  readonly kind: 'assistant-message';
  /** 日志序号：回合尾用它判断「后面还有没有内容」。 */
  readonly seq: number;
  /** 持久化消息 id；中断冻结的 partial 没有它。 */
  readonly messageId?: string;
  /** 这次请求的计费事实；日志没记就是没有，不编 0。 */
  readonly usage?: unknown;
  /** 步骤耗时事实；日志没记的字段是 null。 */
  readonly timing?: {
    readonly stepStartTime: number | null;
    readonly firstTokenTime: number | null;
    readonly completedTime: number;
  };
  readonly data: {
    readonly blocks: readonly AssistantBlock[];
    readonly time: number;
    /** 持久化消息 id；中断冻结的 partial 没有它。 */
    readonly messageId?: string;
    /** 该消息在日志里的序号。 */
    readonly seq: number;
  };
}

/** 压缩标记的数据。h 的投影有摘要与条数、没有 token 计数，所以 token 恒 null。 */
export interface CompactionSummaryNode {
  readonly summary: string | null;
  readonly shadowedItemCount: number | null;
  readonly shadowedTokenCount: number | null;
}

/** 一条斜杠命令的生命周期。原件把它当节点数据（外壳另有 key），这里照抄同样的字段。 */
export interface CommandNode {
  readonly kind: 'command';
  readonly seq: number;
  readonly time: number;
  readonly commandId: string;
  /** 命令名；日志里先有 run 后有 done，done 可能仍然没有名字。 */
  readonly name: string | null;
  readonly args: unknown;
  /** null 表示还在跑；否则是结束状态。 */
  readonly outcome: {
    readonly kind: string;
    readonly text?: string;
    /** 该结果对应的日志事件序号，用于跳转。 */
    readonly sourceEventSeq?: number;
  } | null;
}

export interface ModelRetryNode {
  readonly key: string;
  readonly kind: 'model-retry';
  /** 第几次重试尝试（从 1 起）；没有重试语义的日志不带它。 */
  readonly seq?: number;
  /** 该次尝试的退避时长。 */
  readonly delayMs: number;
  /** 重试策略：原件只用来选文案。 */
  readonly mode: string;
  /** 策略允许的上限，用于「第 2/5 次」这种说法。 */
  readonly maxRetries: number;
  /** 该次尝试的当前状态。 */
  readonly retryState: string;
  /** 这是第几次重试（从 1 起）。 */
  readonly retry: number;
  /** 触发重试的失败；文案层只读 message 与 code。 */
  readonly failure: { readonly message: string; readonly code?: unknown };
}

export interface RunningToolCall {
  readonly callId: string;
  readonly name: string;
  readonly args?: unknown;
  /** 原始参数 JSON 文本；审批页要从它里面抠命令。日志里有，投影可以不给。 */
  readonly argsRaw?: string;
  /** 'start' 表示这条调用还没结果。 */
  readonly phase?: 'start' | 'end';
}

export type ToolCallBlock = RunningToolCall | {
  readonly kind: 'tool-result';
  readonly callId: string;
  readonly name: string;
  readonly result: unknown;
};

export interface PartialAssistant {
  readonly blocks: readonly AssistantBlock[];
}

export type AssistantProviderMetadataView = Readonly<Record<string, unknown>>;
export type AssistantRequestConfig = Readonly<Record<string, unknown>>;
export type AssistantTiming = Readonly<Record<string, unknown>>;
/** 上下文正文里的一块。只有 text 是这个名字；其余一律当不可读块原样落盘。 */
export type ContextContentBlock =
  | { readonly type: 'text'; readonly text: string }
  | { readonly type: 'image'; readonly attachment?: unknown }
  | { readonly type: 'tool-addition'; readonly toolName: string }
  | { readonly type: 'tool-removal'; readonly toolName: string }
  | { readonly type: 'unknown'; readonly block?: unknown };

export interface ContextMessageNode {
  readonly key: string;
  readonly kind: 'context';
  /** 生产者声明的 form；null/未知都按不透明正文渲染。 */
  readonly form: KnownContextForm | null;
  /** 谁产出这条上下文：角色的本地化键 + 生产者标签，标题上显示。 */
  readonly producer: { readonly role: string; readonly label: string };
  /** 触发这一轮的那条非人类消息的来源描述；缺省由消费者按未知处理。 */
  readonly source?: unknown;
  /** 正文块；空数组是合法事实（例如一次没有附言的重试）。 */
  readonly content: readonly ContextContentBlock[];
}
export type PreparingToolCall = { readonly callId: string; readonly name: string };
export type StartedToolCall = { readonly callId: string; readonly name: string };
export type SteeringMessageNode = {
  readonly key: string;
  readonly kind: 'steering';
  readonly data: UserMessageFacts & {
    /** 本条是否这一批引导的第一条。 */
    readonly batchStart?: boolean;
  };
};
export type TodoItem = { readonly text: string; readonly done?: boolean };
export type ToolArgs = Readonly<Record<string, unknown>>;
export type ToolResultNode = { readonly key: string; readonly kind: 'tool-result' };
/** 回合终止错误的正文；渲染层只读这两个成员。 */
export type TurnErrorNode = {
  readonly code?: string;
  readonly message: string;
};
export type TurnMaxTokensNode = { readonly key: string; readonly kind: 'turn-max-tokens' };
/** 认不出来的节点：原样落在界面上，别假装读懂了。 */
export type UnknownSurfaceNode = {
  readonly type: string;
  readonly data: unknown;
};
/** 用户消息共有的正文事实：用户消息与引导消息都长这样。 */
export interface UserMessageFacts {
  readonly content: readonly UserMessageBlock[];
  readonly time?: number;
  readonly source?: unknown;
  readonly referenceLabels?: readonly string[];
  readonly skillNames?: readonly string[];
}

/** 用户消息正文的一节。图片与文件都带附件描述，具体字节由宿主授权后加载。 */
export type UserMessageBlock =
  | { readonly type: 'text'; readonly text: string }
  | { readonly type: 'image'; readonly attachment: ImageAttachment }
  | { readonly type: 'file'; readonly attachment: UserContentFile };

export type UserMessageNode = {
  readonly key: string;
  readonly kind: 'user';
  /** 正文块；气泡就画这些。 */
  readonly content: readonly UserMessageBlock[];
  /** 日志序号：动作条与回合尾都靠它定位。 */
  readonly seq?: number;
  readonly data: UserMessageFacts & { readonly time: number };
};

/** 组数据注册表：业务模块（process-groups.ts）往这里并声明。 */
export interface ConversationGroupDataMap {}
/** 视图快照注册表：snapshot.ts 往这里并声明。 */
export interface ConversationViewSnapshotMap {}

/** 上下文消息生产者声明的 form；未知 form 一律按不透明正文渲染。 */
export type KnownContextForm = 'instructions' | 'catalog' | 'snapshot' | 'notice' | 'relay' | 'recall';

/**
 * 节点在投影里的稳定键。
 *
 * 原件是品牌类型（branded string），用来挡住「拿日志序号当键」这类错误；h
 * 的键就是我们的行键（字符串），品牌化只会让每个构造点都要断言一次，所以这里
 * 是普通字符串别名，语义靠命名守。
 */
export type NodeKey = string;

/** 文本交互由什么手势触发：选中一段文字，还是右键。 */
export type TextInteractionTrigger = 'selection' | 'contextmenu';

/** 宿主转交出去的手势：正文选区 + 关闭默认菜单的机会。 */
export interface TextInteractionGesture {
  readonly trigger: TextInteractionTrigger;
  readonly hasSelection: boolean;
  /** 当前选区文本；没有选区时是 null。 */
  readText(): string | null;
  /** 调用它表示宿主接手了这个手势（不再走浏览器默认菜单）。 */
  preventDefault(): void;
}

/** 一条已注册的交互定义收到的手势：附上会话与「打开面」回调。 */
export interface TextInteractionRequest extends TextInteractionGesture {
  readonly sessionId: string;
  open(): void;
}

/** 插件注册的文本交互：命中手势就回调。 */
export interface TextInteractionDefinition {
  readonly id: string;
  onInteraction(request: TextInteractionRequest): void;
}

/** 选区上方那条交互面自己要暴露的能力。 */
export interface TextInteractionSurface {
  readonly trigger: TextInteractionTrigger;
  dismiss(): void;
  readText(): string | null;
  clearSelection(): void;
}

