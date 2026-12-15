// DSH 的 fileMediaUrl 把工作区绝对路径解析成它自己的 file API；h 的工作区
// 文件走 /api/sessions/{id}/files?path=…，但 markdown 里的本地图片还没有服务端
// 通路，所以这里只认 http(s)/data/blob，本地路径返回 undefined，组件退回纯文本。
// 接图片通路时只改这一个函数。
export function fileMediaUrl(_base: string, value: string): string | undefined {
  if (/^(https?:|data:|blob:)/i.test(value)) return value;
  return undefined;
}

/**
 * 把工作区里的相对路径解析成绝对路径。
 *
 * 原件的这个函数还负责协议前缀（file:// 之类）；h 的文件 API 收的是纯路径，
 * 所以这里只做两件事：已是绝对路径就归一化分隔符，相对路径就挂在 cwd 后面。
 * cwd 未知时只能原样返回——猜一个根目录会让「打开文件」打开错的文件。
 */
export function resolveWorkspacePath(cwd: string | undefined, path: string): string {
  const normalized = path.replace(/\\/g, '/');
  if (/^([a-z]:\/|\/)/i.test(normalized)) return normalized;
  if (cwd === undefined || cwd === '') return normalized;
  const root = cwd.replace(/\\/g, '/').replace(/\/+$/, '');
  return `${root}/${normalized.replace(/^\.\//, '')}`;
}

/** 会话里某个文件的 HTTP 地址：与 server 的 /api/sessions/{id}/files 路由同形。 */
export function sessionFileAddress(sessionId: string, path: string): string {
  return `/api/sessions/${encodeURIComponent(sessionId)}/files?path=${encodeURIComponent(path)}`;
}

