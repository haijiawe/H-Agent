import { t as tx } from '../../i18n';
// Display helpers shared by the navigation column and the new-session page.
//
// Both are pure functions over numbers and strings: no clock is read unless the
// caller passes one, because a test that has to wait for a real wall clock is a
// test that fails at midnight.

/**
 * formatRelative renders an age as a short Chinese phrase: "刚刚", "5 分钟前",
 * "3 小时前", "昨天", "4 天前", and finally a plain date for anything older than
 * a week. A non-positive or non-finite timestamp (a summary that never got one)
 * is "—" rather than "56 年前": the row says it does not know.
 */
export function formatRelative(ms: number, now: number = Date.now()): string {
  if (!Number.isFinite(ms) || ms <= 0) return '—';
  const diff = now - ms;
  if (!Number.isFinite(diff) || diff < 45_000) return tx("dyn.9e636642d6");
  const minutes = Math.floor(diff / 60_000);
  if (minutes < 60) return tx("dyn.de4029e2bb", { v1: String(minutes) });
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return tx("dyn.be20b361e4", { v1: String(hours) });
  const days = Math.floor(hours / 24);
  if (days === 1) return tx("dyn.59c4fcb09e");
  if (days < 7) return tx("dyn.1b8cfaef56", { v1: String(days) });
  const date = new Date(ms);
  const pad = (value: number): string => String(value).padStart(2, '0');
  return `${String(date.getFullYear())}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/**
 * formatStamp is the short absolute stamp used when there is no title to tell
 * two sessions apart: "12-10 14:32". A row called 未命名会话 with 20 siblings is
 * not an identity; the moment it was made is.
 */
export function formatStamp(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '';
  const date = new Date(ms);
  const pad = (value: number): string => String(value).padStart(2, '0');
  return `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/**
 * shortWorkspace keeps the last two path segments so a session list can say
 * where it lives without a column of `C:\\Users\\someone\\src\\…`. Windows
 * separators are normalised to '/' only for display; no path is rewritten.
 */
/**
 * workspaceName is the last path segment — "h" for D:\h.
 *
 * 这是分组标题用的名字。列出会话时读者认的是「哪个项目」，不是「哪条盘符
 * 路径」；完整路径仍在标题的 title 属性里，需要核对时悬停就有。短到只剩
 * 两段时退回 shortWorkspace，免得把 \\?\D:\ 这种前缀当成名字。
 */
export function workspaceName(workspace: string): string {
  const trimmed = workspace.replace(/[\\/]+$/, '');
  if (trimmed === '') return '';
  const parts = trimmed.split(/[\\/]+/);
  const last = parts[parts.length - 1] ?? '';
  // 只有盘符（"D:"）或空段时说不出项目名，交给 shortWorkspace。
  if (last === '' || /^[A-Za-z]:$/.test(last)) return shortWorkspace(workspace);
  return last;
}

export function shortWorkspace(workspace: string): string {
  const trimmed = workspace.replace(/[\\/]+$/, '');
  if (trimmed === '') return workspace;
  const parts = trimmed.split(/[\\/]+/);
  if (parts.length <= 2) return trimmed;
  return `…/${parts.slice(-2).join('/')}`;
}
