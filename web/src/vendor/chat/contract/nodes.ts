// h 侧的节点契约子集：只定义搬过来的三个组件真正读到的成员。
// 形状照 DSH dsh-client-ui-conversation 的节点 union 裁出（MIT，见 ../LICENSE）；
// tool-call 的 args/result、image 的 blob 地址等成员等搬对应组件时再补，
// 现在补了也没有生产者，只会是谎。

/** 图片附件描述：宿主只需认得出是哪一张（名字/地址），字节由授权加载器取。 */
export interface ImageAttachment {
  readonly id?: string;
  readonly mimeType?: string;
  readonly name?: string;
  readonly url?: string;
  readonly attachment?: unknown;
  readonly preview?: unknown;
  readonly width?: number;
  readonly height?: number;
}

export type AssistantBlock =
  | { readonly kind: 'text'; readonly text: string }
  | { readonly kind: 'reasoning'; readonly text: string }
  | { readonly kind: 'image'; readonly attachment: ImageAttachment }
  | { readonly kind: 'tool-call'; readonly callId: string }
  | { readonly kind: 'other'; readonly block: unknown };

export interface UserContentFile {
  readonly name: string;
  readonly bytes: number;
}

export type UserContentAttachment =
  | { readonly type: 'image'; readonly image: ImageAttachment }
  | { readonly type: 'file'; readonly file: UserContentFile };

export interface UserContentData {
  readonly text: string;
  readonly attachments: readonly UserContentAttachment[];
  readonly extraBlocks: readonly unknown[];
  readonly referenceLabels?: readonly string[];
}

export type UserTextFacts = Readonly<Record<string, unknown>>;

/**
 * 压缩标记节点。h 的投影有摘要与条数、没有 token 计数，所以
 * shadowedTokenCount 恒为 null——CompactionItem 会因此走 fallback 文案，
 * 不假装有 token 账。summary 为 null 表示不可展开（摘要缺失）。
 */
export interface CompactionSummaryNode {
  readonly summary: string | null;
  readonly shadowedItemCount: number | null;
  readonly shadowedTokenCount: number | null;
}

/** 用户输入的形状（原件用于编辑态回填）；本树只读，故保持宽松。 */
/** 正文是否可交互（用户消息可交互，回声不可）。 */
export interface UserContentInput {
  readonly interactive?: boolean;
}
