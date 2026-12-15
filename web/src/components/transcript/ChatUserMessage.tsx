// 把 h 的用户行接上 DSH 的 UserMessageNodeView（vendor/chat/chat/MessageItem）。
// 这一层只做「行 → 节点 + 宿主缝」的翻译：气泡、动作条、时间都由原件画，
// 与之前手写的那一版相比少了两套时钟口径。
import { memo, useMemo } from 'react';
import type { UserRow } from '../../state/transcript/rows';
import type { ChatNode } from '../../vendor/chat/contract/chat-nodes';
import type {
  ChatNodeOwnerProps,
  ChatNodeSlotInjected,
  ChatTranslate,
  RenderSlot,
} from '../../vendor/chat/contract/slots';
import type { UserMessageBlock, UserMessageFacts } from '../../vendor/chat/contract/conversation';
import { UserMessageNodeView } from '../../vendor/chat/chat/MessageItem';
import {
  loadImage, renderFactorySlot, t, useDisclosure, useGroupAction, usePresentation,
} from './chatSeats';
import '../../styles/chat/chat-user-images.css';
import { t as tx } from '../../i18n';


/** 附件不再只剩标签：图片有 blob id 时走真的图片块，其余仍画文件卡。 */
function blocksOf(row: UserRow): UserMessageBlock[] {
  const blocks: UserMessageBlock[] = [];
  if (row.text !== '') blocks.push({ type: 'text', text: row.text });
  for (const item of row.attachmentItems ?? []) {
    if (item.kind === 'image' && (item.id !== undefined || item.mediaType?.startsWith('image/') === true)) {
      blocks.push({
        type: 'image',
        attachment: {
          ...(item.id === undefined ? {} : { id: item.id }),
          mimeType: item.mediaType ?? 'application/octet-stream',
          ...(item.name === undefined ? {} : { name: item.name }),
          size: item.bytes,
        },
      });
      continue;
    }
    blocks.push({
      type: 'file',
      attachment: {
        name: item.name ?? item.path ?? (item.kind === 'diff' ? tx("dyn.b10dd9d9b2") : tx("dyn.99f6fe6c41")),
        bytes: item.bytes,
      },
    });
  }
  return blocks;
}

const NO_OP_OWNER = {
  // 会话视图没有文件面板与调用面板；分叉通路也还没接。给空实现，
  // 组件拿到的是函数而不是 undefined，这一点在类型上也要求了。
  openFile: () => {},
  inspectCall: () => {},
  forkAt: () => {},
  loadImage,
} satisfies Pick<ChatNodeOwnerProps, 'openFile' | 'inspectCall' | 'forkAt' | 'loadImage'>;

const USE_TURN_DATA = (() => undefined) as ChatNodeSlotInjected['useTurnData'];
const USE_CONTEXT_MENU: ChatNodeSlotInjected['useContextMenu'] = () => ({
  getTriggerProps: () => ({}),
});
// 消息来源插槽本树没有插件宿主：没有插件就交回 fallback（null）。
const renderSlotChain = ((_key: string, _props: unknown, options?: { readonly fallback?: React.ReactNode }) => (
  options?.fallback ?? null
)) as RenderSlot;

export const ChatUserMessage = memo(function ChatUserMessage({ row }: {
  row: UserRow;
}) {
  const data = useMemo<UserMessageFacts & { readonly time: number }>(() => ({
    content: blocksOf(row),
    time: row.ts,
  }), [row]);
  const node = useMemo(() => ({
    key: row.key,
    kind: 'user',
    data,
    target: 'chat',
    anchorSeq: row.seq,
    location: { kind: 'session' },
    visibility: 'visible',
  }) as unknown as ChatNode<'user'>, [row.key, row.seq, data]);
  const props = {
    node,
    t: t as ChatTranslate,
    ...NO_OP_OWNER,
    // 播报与来源插槽要它；用户气泡本身不读，先给空串（接线时从会话视图透传）。
    sessionId: '',
    useDisclosure,
    useGroupAction,
    usePresentation,
    useTurnData: USE_TURN_DATA,
    useContextMenu: USE_CONTEXT_MENU,
    renderFactorySlot,
    renderSlotChain,
  } as unknown as Parameters<typeof UserMessageNodeView>[0];
  return <UserMessageNodeView {...props} />;
});
