// h 行模型 → DSH 切片节点契约的适配器。rows.ts 是投影层（测试钉住），
// 这里只做形状转换，不改投影语义。
import type { AssistantRow, UserRow } from './rows';
import type { AssistantBlock, UserContentData } from '../../vendor/chat/contract/nodes';

// rows.ts:196-204 把附件折成 label 字符串（name (1.2 KB)），结构化附件卡片
// 需要 name/bytes 两字段；等投影层保留它们再接 attachments，现在附件事实
// 仍画在 row-meta 里，不丢信息也不画空卡片。
export function userContentOf(row: UserRow): UserContentData {
  return { text: row.text, attachments: [], extraBlocks: [] };
}

/**
 * 一行助手消息 → 渲染块。思考排在正文前面：模型先想后说，DSH 的
 * AssistantMarkdown 也按这个顺序画（reasoning 是独立可折叠的披露，
 * 正文是 Markdown 散文）。
 *
 * 空正文不出块：只有思考没有回答的步骤（比如被取消）不该在散文位置
 * 留下一段空白 Markdown；`text` 非空时才出这一块。
 */
export function assistantBlocksOf(row: AssistantRow): AssistantBlock[] {
  const blocks: AssistantBlock[] = [];
  const reasoning = row.reasoning;
  if (reasoning !== undefined && reasoning.trim() !== '') {
    blocks.push({ kind: 'reasoning', text: reasoning });
  }
  if (row.text !== '' || blocks.length === 0) {
    blocks.push({ kind: 'text', text: row.text });
  }
  return blocks;
}
