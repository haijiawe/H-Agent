// 右栏浏览器页签的状态：地址归一化、受控历史与每会话记忆。
//
// 为什么历史由我们记：iframe 跨源后拿不到 contentWindow.location，站点自己
// 跳转几次地址栏也无从得知。这里只记「读者在这条地址栏里提交过什么」，
// 后退 / 前进因此永远只在这份列表里走，不假装知道页面内部的跳转。
//
// 地址只接受 http(s)。javascript:、data:、file: 一律拒绝：右栏嵌的是外部
// 页面，不是本应用的第二个执行上下文。

export interface BrowserHistory {
  entries: readonly string[];
  index: number;
}

export interface BrowserStorage {
  read(key: string): string | null;
  write(key: string, value: string): void;
}

const KEY_PREFIX = 'h-agent.browser.';
const MAX_ENTRIES = 40;

/** 未访问过任何页面时的历史。冻结，调用方不能把它当成可写数组。 */
export const EMPTY_BROWSER_HISTORY: BrowserHistory = Object.freeze({
  entries: Object.freeze([]) as readonly string[],
  index: -1,
});

function browserStorage(): BrowserStorage | null {
  if (typeof window === 'undefined') return null;
  try {
    const local = window.localStorage;
    return {
      read: (key) => local.getItem(key),
      write: (key, value) => local.setItem(key, value),
    };
  } catch {
    return null;
  }
}

function isLoopbackOrLocal(host: string): boolean {
  const lower = host.toLowerCase();
  if (lower === 'localhost' || lower.endsWith('.localhost') || lower.endsWith('.local')) {
    return true;
  }
  if (lower === '[::1]' || lower === '::1') return true;
  if (lower.startsWith('127.')) return true;
  if (lower.startsWith('10.')) return true;
  if (lower.startsWith('192.168.')) return true;
  // 172.16.0.0/12
  const private172 = /^172\.(\d{1,2})\./.exec(lower);
  if (private172 !== null) {
    const second = Number(private172[1]);
    if (second >= 16 && second <= 31) return true;
  }
  return false;
}

/**
 * Whether `url` shares the host page's origin. Same-origin pages must never be
 * embedded in the sandboxed browser pane: with `allow-scripts` and
 * `allow-same-origin` together a frame can remove its own sandbox and act as
 * the host application. The host origin is therefore refused by
 * `normalizeBrowserUrl`, and the panel drops `allow-same-origin` as a second
 * line of defence for any address that bypassed normalization.
 */
export function isHostOriginUrl(url: string): boolean {
  if (typeof window === 'undefined') return false;
  try {
    const hostOrigin = window.location.origin;
    if (!hostOrigin || hostOrigin === 'null') return false;
    return new URL(url).origin === hostOrigin;
  } catch {
    return false;
  }
}

/**
 * 把地址栏里的输入收成一个可嵌入的 http(s) URL；不是 http(s) 就返回 null。
 *
 * 没有协议时，本机/局域网站点默认 http，公网默认 https。这是开发者最常
 * 输入的两类地址；猜错只影响一次提交，地址栏会把规范化后的结果写回来。
 */
export function normalizeBrowserUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed === '') return null;

  // Reject explicit non-http(s) schemes before URL() can normalize them.
  // Only `scheme://` is treated as an explicit scheme: `localhost:5173` is a
  // bare host with a port, not a `localhost:` scheme.
  const explicit = /^([a-zA-Z][a-zA-Z0-9+.-]*):\/\//.exec(trimmed);
  if (explicit !== null && explicit[1] !== undefined) {
    const scheme = explicit[1].toLowerCase();
    if (scheme !== 'http' && scheme !== 'https') return null;
  }
  // Schemes that can execute or read local files are refused even without `//`.
  const opaque = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(trimmed);
  if (explicit === null && opaque !== null && opaque[1] !== undefined) {
    const scheme = opaque[1].toLowerCase();
    if (['javascript', 'data', 'file', 'blob', 'about', 'mailto', 'tel'].includes(scheme)) {
      return null;
    }
  }

  let candidate = trimmed;
  if (explicit === null) {
    // A bare host (or host:port/path) has no scheme. Look at the authority
    // only, so a path containing "localhost" doesn't turn a public URL into http.
    const authority = trimmed.split(/[/?#]/, 1)[0] ?? '';
    const host =
      authority.startsWith('[') && authority.includes(']')
        ? authority.slice(1, authority.indexOf(']'))
        : (authority.split(':')[0] ?? authority);
    candidate = (isLoopbackOrLocal(host) ? 'http://' : 'https://') + trimmed;
  }

  let url: URL;
  try {
    url = new URL(candidate);
  } catch {
    return null;
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') return null;
  if (url.hostname === '') return null;
  // A URL carrying credentials is legal but a phishing surface in a pane that
  // shows only the hostname. Refuse it rather than displaying a misleading label.
  if (url.username !== '' || url.password !== '') return null;
  const normalized = url.toString();
  if (isHostOriginUrl(normalized)) return null;
  return normalized;
}

/** 地址栏左侧显示的站点名：端口保留，路径不显示。 */
export function browserHostOf(url: string): string {
  try {
    const parsed = new URL(url);
    return parsed.host;
  } catch {
    return url;
  }
}

/** 推入一条新地址；同一地址不重复入栈。 */
export function pushBrowserUrl(history: BrowserHistory, url: string): BrowserHistory {
  if (history.entries[history.index] === url) return history;
  const kept = history.entries.slice(0, history.index + 1);
  kept.push(url);
  const overflow = Math.max(0, kept.length - MAX_ENTRIES);
  const entries = overflow > 0 ? kept.slice(overflow) : kept;
  return { entries, index: entries.length - 1 };
}

export function stepBrowserHistory(history: BrowserHistory, delta: -1 | 1): BrowserHistory {
  const next = history.index + delta;
  if (next < 0 || next >= history.entries.length) return history;
  return { entries: history.entries, index: next };
}

export function canGoBack(history: BrowserHistory): boolean {
  return history.index > 0;
}

export function canGoForward(history: BrowserHistory): boolean {
  return history.index >= 0 && history.index < history.entries.length - 1;
}

export function currentBrowserUrl(history: BrowserHistory): string | null {
  return history.entries[history.index] ?? null;
}

function storageKey(sessionId: string): string {
  return KEY_PREFIX + encodeURIComponent(sessionId);
}

/** 每个会话记住最后提交的地址；坏值或非 http(s) 一律当作没有。 */
export function readBrowserUrl(
  sessionId: string,
  storage: BrowserStorage | null = browserStorage(),
): string | null {
  if (storage === null) return null;
  try {
    const raw = storage.read(storageKey(sessionId));
    if (raw === null) return null;
    return normalizeBrowserUrl(raw);
  } catch {
    return null;
  }
}

export function writeBrowserUrl(
  sessionId: string,
  url: string | null,
  storage: BrowserStorage | null = browserStorage(),
): void {
  if (storage === null) return;
  try {
    if (url === null) storage.write(storageKey(sessionId), '');
    else storage.write(storageKey(sessionId), url);
  } catch {
    // 本地记忆是增强项，写不进去也不该让页签不可用。
  }
}
