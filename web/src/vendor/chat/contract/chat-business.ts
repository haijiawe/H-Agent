// h 的 Chat 业务节点注册表。
// DSH 里这些 kind 由各个业务包通过 declare module 注册；我们只有一个业务模块，
// 所以集中在这里声明：user / assistant-step / tool / turn-process。
//
// 注意：declare module 块是独立作用域，看不见本文件的 import。
// 所以这里用内联 import() 类型，而不是把类型 import 到文件顶层再引用——
// 那样 TS 会报 TS6192「import 未被使用」，而代码其实是对的。

/** 用户消息：正文块 + 时间。附件直接落在正文块里。 */
export type UserChatData = import('./conversation').UserMessageNode['data'];

/** 回合触发回执：来源、时间与正文都是日志里的既有事实。 */
export type TurnTriggerChatData = import('./conversation').ContextMessageNode & {
  readonly time: number;
};

/** 回合超限收尾：只带轮号，正文由渲染层按文案说。 */
export interface TurnMaxTokensChatData {
  readonly turn: number;
}

declare module './chat-nodes' {
  interface ChatNodeDataMap {
    user: UserChatData;
    steering: import('./conversation').SteeringMessageNode['data'];
    unknown: import('./conversation').UnknownSurfaceNode;
    'assistant-step': import('./chat-nodes').AssistantChatData;
    tool: import('./chat-nodes').ToolChatData;
    'turn-process': import('./chat-nodes').TurnProcessChatData;
    'turn-tail': import('./chat-nodes').TurnTailChatData;
    'turn-trigger': TurnTriggerChatData;
    'turn-max-tokens': TurnMaxTokensChatData;
    'tool-call': import('./chat-nodes').ToolChatData;
    command: import('./conversation').CommandNode;
    'manual-compaction': import('./chat-nodes').ManualCompactionChatData;
    'model-retry': import('./chat-nodes').RetryChatData;
    'turn-error': import('./conversation').TurnErrorNode;
    compaction: import('./conversation').CompactionSummaryNode;
    context: import('./conversation').ContextMessageNode;
    /** 模型可见的系统提示词；update 表示它是历史中途替换上去的那一份。 */
    'system-prompt': { readonly text: string; readonly update?: boolean };
    /**
     * h 自己的条目：一个节点就是一格（一条消息，或者一个已经折好的过程组）。
     * DSH 把每种业务节点拆成一个 kind、各配一个渲染器；我们的渲染是同一个回落，
     * 所以用一个 kind 指回条目表就够了，data 里只放条目的 key。
     */
    entry: { readonly entryKey: string };
  }
}
