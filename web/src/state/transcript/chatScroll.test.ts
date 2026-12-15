// 阅读位置：存得对、读得回来、坏数据不冒充位置。
import { describe, expect, it, beforeEach } from 'vitest';
import { readChatScroll, writeChatScroll } from './chatScroll';

describe('会话阅读位置', () => {
  beforeEach(() => { window.localStorage.clear(); });

  it('写进去读回来是同一个位置，按会话分开存', () => {
    writeChatScroll('s1', { anchorKey: 'user:3', anchorTop: 24, scrollTop: 480 });
    writeChatScroll('s2', { anchorKey: 'user:9', anchorTop: 0, scrollTop: 0 });
    expect(readChatScroll('s1')).toEqual({ anchorKey: 'user:3', anchorTop: 24, scrollTop: 480 });
    expect(readChatScroll('s2')?.anchorKey).toBe('user:9');
    expect(readChatScroll('s3')).toBeNull();
  });

  it('写 null 是「忘掉」，不是「存在零」', () => {
    writeChatScroll('s1', { anchorKey: 'user:3', anchorTop: 24, scrollTop: 480 });
    writeChatScroll('s1', null);
    expect(readChatScroll('s1')).toBeNull();
  });

  it('坏 JSON 与缺字段都当没有，不回一个半个位置', () => {
    window.localStorage.setItem('haijiawe.chatScroll.broken', '{not json');
    window.localStorage.setItem('haijiawe.chatScroll.partial', JSON.stringify({ anchorKey: 'x' }));
    expect(readChatScroll('broken')).toBeNull();
    expect(readChatScroll('partial')).toBeNull();
  });
});
