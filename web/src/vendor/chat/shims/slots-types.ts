import type * as React from 'react';
// DSH 的 slots 包把「组件需要哪些框架插槽」编码成类型；h 没有 cordis，
// 所以这两个类型直接列出切片组件解构出来的 props（形状与原版调用点一致）。
// 泛型 K 保留原版的调用写法（PropsRenderSlots<'a' | 'b'>），用 keys 成员承载，
// 再 Pick 掉——组件只读 renderSlot / 内容 props，不读 keys。
import type {
  ChatTranslate, ContextMenuTriggerProps, LoadImage,
  RenderFactorySlot, RenderSlot, UseChat, UseDisclosure, UseGroupAction, UsePresentation,
} from '../contract/slots';
import type { ChatNodeDataMap, ChatNodeKind } from '../contract/chat-nodes';
import type { MarkdownLabels } from './primitives';
import type { UserContentData, UserTextFacts } from '../contract/nodes';

interface SlotBundle<K extends string> {
  renderSlot: RenderSlot;
  /**
   * 插槽链：按顺序问每个插件要不要占这一格，第一个回答非 null 的胜出。
   * h 没有插件宿主，宿主侧实现它时就是把 fallback 原样交回去。
   */
  renderSlotChain: (key: K, props: unknown, options?: { readonly fallback?: React.ReactNode }) => React.ReactNode;
  keys: K;
}

export type PropsRenderSlots<K extends string = string> = Pick<SlotBundle<K>, 'renderSlot' | 'renderSlotChain'>;

interface FactoryBundle<K extends string> {
  content: UserContentData;
  loadImage: LoadImage;
  facts: UserTextFacts;
  interactive?: boolean;
  ellipsis?: boolean;
  renderSlot: RenderSlot;
  renderFactorySlot: RenderFactorySlot;
  t: ChatTranslate;
  keys: K;
}

type FactoryPropsFor<K extends string> = K extends 'conversation.chat.reasoning.content'
  ? { text: string; running: boolean; labels?: MarkdownLabels | undefined; t: ChatTranslate }
  : Omit<FactoryBundle<K>, 'keys'>;

/** 工厂槽 props：用户正文用完整 bundle，推理正文只用文本/流式/标签。 */
export type FactoryComponentPropsOf<K extends string = string> = FactoryPropsFor<K>;

// DSH 的 Translate 是按键集窄化的翻译函数；h 的 t 接受任意键，
// 协变地满足任何窄键集（message-chrome 的 ClockTranslate / RunDurationTranslate）。
export type Translate<K extends string = string> = (
  key: K,
  params?: Readonly<Record<string, string | number>>,
) => string;

// DSH 的注入面是一张 cordis service 表；h 直接把它摊成 props 成员，
// 所以 InjectFace 就是恒等——组件解构出来的成员名不变。
export type InjectFace<T> = T;

/** 只订阅一个快照的某个派生值：选择器必须返回稳定值，否则每帧都算新对象。 */
export type SnapshotSelectorHook<T> = <U>(selector: (value: T) => U) => U;

/** 槽运行时：原件的插件宿主会给它；我们没有任何插件宿主，所以只留形状。 */
/** 已知槽位的运行时注入面。原件从各业务包合并声明，本树按槽键手写。 */
export interface SlotRuntimeProps {
  /** 审批详情：身份 + 会话标准 Chat 选择器。 */
  'conversation.approval.detail': { readonly callId: string; readonly useChat: UseChat };
  /** 推理正文槽：显示文本 + 是否流式（渲染器由工厂提供）。 */
  'conversation.chat.reasoning.body': { readonly text: string; readonly running: boolean };
  /** 节点渲染器拿到的钩子与身份。 */
  'conversation.chat.node': {
    readonly sessionId: string;
    readonly useDisclosure: UseDisclosure;
    readonly useGroupAction: UseGroupAction;
    readonly useTurnData: <Kind extends ChatNodeKind>(kind: Kind) => ChatNodeDataMap[Kind] | undefined;
    readonly usePresentation: UsePresentation;
    readonly useContextMenu: () => {
      readonly getTriggerProps: (resolve: () => unknown) => ContextMenuTriggerProps;
    };
  };
}

/** 槽位运行时按槽键泛化：原件用它把 hook 与身份一起注入。 */
export type PropsRuntime<K extends string = string> = K extends keyof SlotRuntimeProps
  ? SlotRuntimeProps[K]
  : Record<string, unknown>;

/** 工厂槽集合：原件在这里给的是「按工厂键渲染一次」的函数。 */
export interface PropsRenderFactories<K extends string = string> {
  readonly renderFactorySlot: RenderFactorySlot;
  readonly keys?: K;
}
