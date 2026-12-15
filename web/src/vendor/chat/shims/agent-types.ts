// DSH 的托管收件箱（InboxState）子集。
//
// 原件里它是服务端算出的「还没落进日志的输入」：ChatView 拿它过滤本地提交回声、
// 并把待提交的引导消息排在流末尾。h 没有这条投影（我们的提交回声走
// session-controller 的 PendingSubmission），所以这里只声明形状，生产者为空数组——
// 「没有待提交的引导消息」是事实，不是假装。
import type { PendingSubmission } from './session-controller';

/** 收件箱里的一条待输入（原件形状：id + 来源 + 正文块）。 */
export interface InboxSteeringItem {
  readonly id?: string;
  readonly source: {
    readonly kind: string;
    readonly rpcId?: string;
  } & Readonly<Record<string, unknown>>;
  readonly content?: readonly unknown[];
  readonly time?: number;
}

/** 收件箱快照：只有 'next-step' 这一个桶被 ChatView 读到。 */
export interface InboxState {
  readonly 'next-step': readonly InboxSteeringItem[];
}

/** 待提交输入的联合：本地回声或收件箱条目。 */
export type PendingInput = PendingSubmission | InboxSteeringItem;
