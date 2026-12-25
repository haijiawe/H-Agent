import type { JSX } from 'react';

interface Piece {
  text: string;
  hit: boolean;
}

/**
 * 大小写不敏感地把文本切成命中/未命中片段，供高亮使用。
 *
 * 服务端大小写不敏感（先把两边 `to_lowercase` 再找子串），这里照同一条规则找，
 * 所以界面高亮的那一段就是服务端匹配的那一段。但**大小写折叠会改变字符串长度**
 * （例如 `İ` 折成两个码位），这时整行按原文渲染、不高亮：在折过的字符串上算出的
 * 下标切原串，会切到字符中间，画出来的是半截乱码而不是高亮。宁可不高亮，也不画错的。
 */
function pieces(text: string, needle: string): Piece[] {
  const lowered = text.toLowerCase();
  const target = needle.toLowerCase();
  if (target === '' || lowered.length !== text.length) return [{ text, hit: false }];
  const out: Piece[] = [];
  let cursor = 0;
  while (cursor < text.length) {
    const at = lowered.indexOf(target, cursor);
    if (at < 0) break;
    if (at > cursor) out.push({ text: text.slice(cursor, at), hit: false });
    out.push({ text: text.slice(at, at + target.length), hit: true });
    cursor = at + target.length;
  }
  if (cursor < text.length) out.push({ text: text.slice(cursor), hit: false });
  return out;
}

/** 把一段文本按关键词高亮；Morrow 搜索面板与查找面板共用。 */
export function Highlighted({ text, needle }: { text: string; needle: string }): JSX.Element {
  return (
    <>
      {pieces(text, needle).map((piece, index) =>
        piece.hit ? <mark key={index}>{piece.text}</mark> : <span key={index}>{piece.text}</span>,
      )}
    </>
  );
}