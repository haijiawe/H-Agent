// One approval, explained in a person's words before the raw JSON.
//
// This is deliberately a *description* of the request, not a security verdict:
// a shell command that does not match a destructive pattern is not therefore
// safe, and the card says "运行命令" rather than "安全". The only hard claim it
// makes is the one the server already made — `escalate: true` means the call
// asked to cross the sandbox boundary.
import type { PendingApproval } from '../../../api/core/types';
import { t as ui } from '../../../i18n';

export type ApprovalRiskLevel = 'low' | 'medium' | 'high' | 'critical';
export type ApprovalAction = 'shell' | 'write' | 'read' | 'network' | 'ask' | 'delete' | 'tool';

export interface ApprovalRisk {
  action: ApprovalAction;
  /** The command, path, URL or tool the call names, in one short string. */
  target: string | null;
  level: ApprovalRiskLevel;
  /** The server's own `escalate: true`: the call asked to leave the sandbox. */
  outsideWorkspace: boolean;
  destructive: boolean;
  networked: boolean;
  /** Sentences that justify the level, in reading order. */
  reasons: string[];
}

function recordOf(args: unknown): Record<string, unknown> | null {
  return typeof args === 'object' && args !== null && !Array.isArray(args)
    ? (args as Record<string, unknown>)
    : null;
}

function firstString(record: Record<string, unknown>, keys: readonly string[]): string | null {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === 'string' && value.trim() !== '') return value.trim();
    if (Array.isArray(value) && typeof value[0] === 'string' && value[0].trim() !== '') {
      return value[0].trim();
    }
  }
  return null;
}

const WRITE_TOOLS = ['fs_write', 'fs_edit', 'fs_apply_patch', 'write_file', 'edit_file', 'apply_patch'];
const READ_TOOLS = ['fs_read', 'fs_glob', 'fs_grep', 'read_image', 'read_pdf', 'read_file', 'list_dir'];
const NETWORK_TOOLS = ['fetch', 'web_fetch', 'search_web', 'web_search', 'research', 'browser', 'browser_session', 'http'];
const DELETE_TOOLS = ['delete_file', 'remove_file', 'rm'];
const SHELL_TOOLS = ['shell', 'terminal', 'pty'];
const FILE_TOOLS = new Set([...WRITE_TOOLS, ...READ_TOOLS, 'delete_file', 'remove_file']);

/** Patterns that mean "this command may destroy data if it runs". Matching one
 * is a reason to look, never a claim that the command will run or what it will
 * hit; the exact command is printed beside this card. */
const DESTRUCTIVE_SHELL = [
  /\brm\s+(-[a-z]*[rf][a-z]*\s+)*\//i,
  /\brm\s+-[a-z]*r/i,
  /\bdel\s+\/[sfq]/i,
  /\brmdir\s+\/s/i,
  /\bformat\s+[a-z]:/i,
  /\bmkfs(\.|\s)/i,
  /\bdd\s+.*\bof=/i,
  /\bshutdown\b/i,
  /\breboot\b/i,
  /\bgit\s+reset\s+--hard\b/i,
  /\bgit\s+clean\s+-[a-z]*f/i,
  /\bdrop\s+table\b/i,
  /\btruncate\s+table\b/i,
  /\bremove-item\b.*-recurse/i,
  /\bstop-process\b/i,
  /\btaskkill\b.*\/f/i,
  />\s*\/dev\/sd/i,
];

function shellDestructive(command: string): boolean {
  return DESTRUCTIVE_SHELL.some((pattern) => pattern.test(command));
}

function shellWrites(command: string): boolean {
  return (
    /(^|[^>])>{1,2}\s*\S/.test(command) ||
    /\b(set-content|out-file|add-content|tee|cp|copy|mv|move|rm|del|mkdir|new-item)\b/i.test(command)
  );
}

function describeAction(action: ApprovalAction, target: string | null, tool: string): string {
  switch (action) {
    case 'shell':
      return target === null ? ui('运行一条命令') : ui('运行命令：{target}', { target });
    case 'write':
      return target === null ? ui('写入文件') : ui('写入：{target}', { target });
    case 'read':
      return target === null ? ui('读取文件') : ui('读取：{target}', { target });
    case 'network':
      return target === null ? ui('访问网络') : ui('访问网络：{target}', { target });
    case 'ask':
      return ui('向你提问，等你的回答');
    case 'delete':
      return target === null ? ui('删除数据') : ui('删除：{target}', { target });
    default:
      return ui('调用工具 {tool}', { tool });
  }
}

/**
 * Read one pending approval into an action, a target and a level.
 *
 * Precedence matters: a delete tool is a delete, even though its name also
 * matches nothing else; a shell command that writes is a shell action first,
 * because the command is the thing the reader has to judge.
 */
export function approvalRiskOf(pending: PendingApproval): ApprovalRisk {
  const record = recordOf(pending.args);
  const tool = pending.tool;
  const outsideWorkspace = record?.['escalate'] === true;
  const command = record === null ? null : firstString(record, ['command', 'cmd', 'script']);
  const targetPath = record === null ? null : firstString(record, ['path', 'paths', 'file', 'target']);
  const url = record === null ? null : firstString(record, ['url', 'query', 'q']);
  const destructive = command !== null && shellDestructive(command);
  const networked =
    NETWORK_TOOLS.some((name) => tool.toLowerCase().includes(name)) || (record?.['url'] !== undefined && url !== null);

  let action: ApprovalAction = 'tool';
  let target: string | null = null;
  if (DELETE_TOOLS.includes(tool) || destructive) {
    action = 'delete';
    target = command ?? targetPath;
  } else if (tool === 'ask_user') {
    action = 'ask';
  } else if (tool === 'shell' || tool === 'terminal' || tool === 'pty') {
    action = 'shell';
    target = command;
  } else if (WRITE_TOOLS.includes(tool) || (command !== null && shellWrites(command))) {
    action = 'write';
    target = targetPath ?? command;
  } else if (READ_TOOLS.includes(tool)) {
    action = 'read';
    target = targetPath;
  } else if (networked) {
    action = 'network';
    target = url;
  } else {
    target = targetPath ?? url ?? command;
  }

  let level: ApprovalRiskLevel = 'low';
  const reasons: string[] = [];
  if (outsideWorkspace) {
    reasons.push(ui('这个调用请求越过沙箱边界（escalate: true）。'));
    level = 'high';
  }
  if (action === 'delete' && destructive) {
    reasons.push(ui('命令命中破坏性模式；这只说明值得看一眼，不代表它一定会执行。'));
    level = outsideWorkspace ? 'critical' : 'high';
  } else if (action === 'delete') {
    reasons.push(ui('这个工具会删除数据。'));
    level = 'high';
  } else if (action === 'write') {
    reasons.push(ui('这个调用会修改文件或执行写入。'));
    if (level === 'low') level = 'medium';
  } else if (action === 'shell') {
    reasons.push(ui('命令内容需要人来判断；沙箱内执行也不等于无副作用。'));
    if (level === 'low') level = 'medium';
  } else if (action === 'network') {
    reasons.push(ui('这个调用会把请求发到工作区之外。'));
    if (level === 'low') level = 'medium';
  } else if (action === 'read') {
    reasons.push(ui('只读，但读取的内容可能包含工作区外的路径。'));
  } else if (action === 'ask') {
    reasons.push(ui('这不是工具执行，是代理在等你的回答。'));
  } else {
    reasons.push(ui('工具形状未识别；按原始参数判断。'));
    if (level === 'low') level = 'medium';
  }
  if (destructive && action !== 'delete') {
    reasons.push(ui('命令命中破坏性模式。'));
    level = 'critical';
  }
  if (reasons.length === 0) reasons.push(ui('没有匹配到需要升级的风险特征。'));

  return {
    action,
    target,
    level,
    outsideWorkspace,
    destructive,
    networked,
    reasons,
  };
}

export function riskActionText(risk: ApprovalRisk, tool: string): string {
  return describeAction(risk.action, risk.target, tool);
}

/**
 * What the card can truthfully say about the boundary, and nothing more.
 *
 * `escalate: true` is the server's own statement that the call asked to cross a
 * boundary. A shell call without it is *not* therefore confined to the
 * workspace — the command decides what it touches, and the sandbox may not
 * enforce a filesystem boundary on every platform — so the card only reports
 * that no crossing was requested. Unknown tools and questions get no scope line
 * rather than a reassuring one the server never made.
 */
export function riskScopeText(risk: ApprovalRisk, tool: string): string | null {
  if (risk.outsideWorkspace) return ui('范围：工作区外 · 只对这一次调用生效');
  const name = tool.toLowerCase();
  if (SHELL_TOOLS.includes(name)) return ui('范围：未申请越界 · 只对这一次调用生效');
  if (risk.action === 'network') return ui('范围：网络 · 只对这一次调用生效');
  if (FILE_TOOLS.has(name) && ['read', 'write', 'delete'].includes(risk.action)) {
    return ui('范围：工作区内 · 只对这一次调用生效');
  }
  return null;
}

export function riskLevelText(level: ApprovalRiskLevel): string {
  switch (level) {
    case 'critical':
      return ui('极高');
    case 'high':
      return ui('高');
    case 'medium':
      return ui('中');
    default:
      return ui('低');
  }
}
