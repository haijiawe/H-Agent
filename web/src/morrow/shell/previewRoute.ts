// #/morrow 与 #/host 共用的预览路由解析。
//
// 单独成文件是为了让两个页面各自懒加载：宿主不需要把 MorrowShell 的样式和
// 组件图带进 chunk，只需要这段无依赖的 URL 读取。
export interface MorrowQuery {
  source: 'demo' | 'h';
  session: string | null;
  demo: string | null;
}

export function readMorrowQuery(): MorrowQuery {
  const hash = window.location.hash;
  // 默认会话路由已经切到宿主，但 URL 仍是 #/s/<id>。把它当成一条
  // 真实会话查询；否则宿主会先按 demo 渲染，再闪一下才换会话。
  const livePath = /^#\/s\/([^?]+)/.exec(hash);
  if (livePath !== null && livePath[1] !== undefined && livePath[1] !== '') {
    let session = livePath[1];
    try {
      session = decodeURIComponent(session);
    } catch {
      // 手工拼坏的 URL 宁可保留原串，也不要让整页解析失败。
    }
    return { source: 'h', session, demo: null };
  }
  const query = hash.indexOf('?');
  const params = new URLSearchParams(query < 0 ? '' : hash.slice(query + 1));
  const session = params.get('session');
  const demo = params.get('s');
  return {
    source: params.get('source') === 'h' && session !== null && session !== ''
      ? 'h'
      : 'demo',
    session: session === '' ? null : session,
    demo: demo === '' ? null : demo,
  };
}

/** 预览里切换 demo 会话只在本地发生：它不产生任何真实事件。 */
export function openDemoSessionHash(id: string): void {
  window.location.hash = '#/morrow?s=' + encodeURIComponent(id);
}

/** 宿主里的 demo 会话切换同样不写日志，但停留在 #/host。 */
export function openHostDemoSessionHash(id: string): void {
  window.location.hash = '#/host?s=' + encodeURIComponent(id);
}

/** 宿主里的真实会话切换：默认会话 URL 就是 #/s/<id>，由 App 路由到宿主。 */
export function openHostLiveSessionHash(id: string): void {
  window.location.hash = '#/s/' + encodeURIComponent(id);
}
