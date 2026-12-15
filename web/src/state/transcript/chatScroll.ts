// 聊天列的阅读位置：按会话记住「读到哪了」。
//
// DSH 把它写进会话设置，h 没有那份存储，就写浏览器的本地存储。存不进
// （隐私模式、配额满）就退回「跟尾部」——不假装记住了，也不因为存不下就不让读。
// 单独成一个模块是为了能被单测直接钉住：写坏一个字段，读者会被送到别处。

export interface ChatScrollPosition {
  anchorKey: string;
  anchorTop: number;
  scrollTop: number;
}

const KEY = 'haijiawe.chatScroll.';

export function readChatScroll(sessionId: string): ChatScrollPosition | null {
  try {
    const raw = window.localStorage.getItem(KEY + sessionId);
    if (raw === null) return null;
    const parsed = JSON.parse(raw) as Partial<ChatScrollPosition>;
    // 三个字段一个都不能少：缺了锚点的位置会把读者送到列首，比不记更糟。
    if (typeof parsed.anchorKey !== 'string' || typeof parsed.anchorTop !== 'number'
      || typeof parsed.scrollTop !== 'number') return null;
    return { anchorKey: parsed.anchorKey, anchorTop: parsed.anchorTop, scrollTop: parsed.scrollTop };
  } catch {
    return null;
  }
}

export function writeChatScroll(sessionId: string, position: ChatScrollPosition | null): void {
  try {
    if (position === null) window.localStorage.removeItem(KEY + sessionId);
    else window.localStorage.setItem(KEY + sessionId, JSON.stringify(position));
  } catch {
    // 存不下就只是没记住，不是读不了。
  }
}
