// 把 h 的助手行接上 DSH 的助手渲染器（vendor/chat/chat/AssistantNodeView）。
// 这一层只做「行 → 节点 + 宿主缝」的翻译：流式、中断、推理折叠都由原件决定。
import { memo, useMemo } from 'react';
import type { AssistantRow } from '../../state/transcript/rows';
import { assistantBlocksOf } from '../../state/transcript/chatNodes';
import type { ChatNode, AssistantChatData } from '../../vendor/chat/contract/chat-nodes';
import type {
  ChatNodeOwnerProps,
  ChatNodeSlotInjected,
  ChatTranslate,
  RenderSlot,
} from '../../vendor/chat/contract/slots';
import { AssistantNodeView } from '../../vendor/chat/chat/AssistantNodeView';
import { t as ui } from '../../i18n';
import { ReadAloudButton } from './ReadAloudButton';
import {
  loadImage, renderFactorySlot, renderSlot as slotRenderSlot, t, useDisclosure,
  useGroupAction, usePresentation,
} from './chatSeats';

/**
 * 文件提及链接要宿主把路径解析成绝对路径并给出右键菜单；本树还没有这两条通路，
 * 于是交回 undefined —— 原件在 mentions 为 undefined 时按纯文本渲染。
 * 这是诚实的缺口，不是静默降级：接线时把 resolveFilePath/右键菜单补上即可。
 */
const NO_MENTIONS = (() => undefined) as Parameters<typeof AssistantNodeView>[0]['fileMentions'];

const NO_OP_OWNER = {
  openFile: () => {},
  inspectCall: () => {},
  forkAt: () => {},
  loadImage,
  // 路径解析：没有工作区根可拼时就原样返回（原件只拿它做展示与右键菜单地址）。
  resolveFilePath: (path: string) => path,
} satisfies Pick<ChatNodeOwnerProps, 'openFile' | 'inspectCall' | 'forkAt' | 'loadImage'> & {
  resolveFilePath: (path: string) => string;
};

const USE_TURN_DATA = (() => undefined) as ChatNodeSlotInjected['useTurnData'];
const USE_CONTEXT_MENU: ChatNodeSlotInjected['useContextMenu'] = () => ({
  getTriggerProps: () => ({}),
});
// 插件宿主本树没有：来源插槽交回 fallback。
const renderSlotChain = ((_key: string, _props: unknown, options?: { readonly fallback?: React.ReactNode }) => (
  options?.fallback ?? null
)) as RenderSlot;

export const ChatAssistantMessage = memo(function ChatAssistantMessage({ row }: {
  row: AssistantRow;
}) {
  const data = useMemo<AssistantChatData>(() => {
    const status: AssistantChatData['status'] =
      row.streaming ? 'running' : (row.partial === true || row.interrupted === true) ? 'interrupted' : 'settled';
    const base: AssistantChatData = {
      status,
      turn: 0,
      step: 0,
      blocks: assistantBlocksOf(row),
      time: row.ts,
    };
    // 用量与耗时是在日志里真有的时候才出现在行上；有就交出去，没有就不编 0。
    return row.usage === undefined && row.durationMs === undefined
      ? base
      : { ...base, usage: row.usage, ...(row.durationMs === undefined ? {} : { timings: { durationMs: row.durationMs } }) };
  }, [row]);
  const node = useMemo(() => ({
    key: row.key,
    kind: 'assistant-step',
    data,
    target: 'chat',
    anchorSeq: row.seq,
    // 回合归属交给 location：投影层不保证每行都知道自己是第几步，
    // 说成会话级最保守——助手正文不需要回合号就能画。
    location: { kind: 'session' },
    visibility: 'visible',
  }) as unknown as ChatNode<'assistant-step'>, [row.key, row.seq, data]);
  const props = {
    node,
    t: t as ChatTranslate,
    ...NO_OP_OWNER,
    fileMentions: NO_MENTIONS,
    sessionId: '',
    useDisclosure,
    useGroupAction,
    usePresentation,
    useTurnData: USE_TURN_DATA,
    useContextMenu: USE_CONTEXT_MENU,
    renderSlot: slotRenderSlot,
    renderFactorySlot,
    renderSlotChain,
  } as unknown as Parameters<typeof AssistantNodeView>[0];
  return (
    <>
      <AssistantNodeView {...props} />
      {!row.streaming && row.text.trim() !== '' && (
        <div className="assistant-read-aloud" data-testid="assistant-read-aloud">
          <ReadAloudButton text={row.text} />
        </div>
      )}
      {row.stopReason === 'max_tokens' && (
        <div className="assistant-max-tokens-notice" role="status" data-testid="max-tokens-notice">
          {ui('已达到本次回复的 token 上限，回答可能被截断。')}
        </div>
      )}
    </>
  );
});
