// 会话控制器在 DSH 里是服务；h 没有它，只有「本地已提交、还没被日志确认」
// 这一种回声要画。形状照原件的 PendingSubmission 裁出（MIT，见 ../LICENSE）。

import type { ImageAttachment, UserContentFile } from '../contract/conversation';
import type { TokenUsageProjection } from '../contract/token-meter';

/** 提交附件：图片带本地预览地址，文件带名字与字节数。 */
export type PendingAttachment =
  | {
    readonly type: 'image';
    readonly value: {
      readonly previewUrl: string;
      readonly name?: string;
      readonly width?: number;
      readonly height?: number;
    };
  }
  | { readonly type: 'file'; readonly value: UserContentFile };

/** 一次已经提交、但日志里还没有对应 user/message 的本地回声。 */
export interface PendingSubmission {
  /** 这次提交的请求 id：同一次提交的回声与后到的持久消息靠它配对。 */
  readonly requestId: string;
  readonly text: string;
  readonly attachments: readonly PendingAttachment[];
  /** steering 是「插到当前回合里」，其余是排队等下一个回合。 */
  readonly placement: 'steering' | 'queue' | 'transcript';
  readonly time: number;
}

/**
 * 宿主侧整日志投影的读取口。
 *
 * DSH 的投影由服务端会话控制器算好送达；h 没有那层，所以这个类型只是
 * 让原件编译得过去。真正接线时它必须返回 undefined（= 没有投影），
 * 组件会退到自己的 window 折叠路径，而不是凭空造数值。
 */
/** 整日志统计投影的形状；与 StatsPills 的 deriveStats 返回同一批字段。 */
export interface SessionStatsProjection {
  readonly turns: number;
  readonly steps: number;
  readonly llmMs: number;
  readonly toolMs: number;
  readonly ttftMs: number;
  readonly ttftSteps: number;
  readonly decodeMs: number;
  readonly decodeTokens: number;
}

export interface ProjectionMap {
  readonly sessionStats: SessionStatsProjection;
  readonly tokenUsage: TokenUsageProjection;
  readonly turnOutline: unknown;
  readonly inbox: unknown;
}

export type UseProjection = <K extends keyof ProjectionMap>(key: K) => ProjectionMap[K] | undefined;

export type { ImageAttachment };
