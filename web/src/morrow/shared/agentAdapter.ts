// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// Wave 6：把 H 的 SessionStore 投影成 MorrowShellModel。
//
// 三条规则（docs/18 §6）：demo 与 adapter 产出同一个模型；预览组件里不出现
// \`if (demo)\` 的布局分支；这里不碰 window.morrow，所有访问走现有的 SessionStore
// 与 AgentClient。
//
// 只映射日志已经写下的事实：用户行、assistant 行、工具行、todo_write 折出来的计划。
// 审批不进消息流（继续用现有 ApprovalDialog），错误横幅仍由 SessionView 负责。
import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from 'react';
import { AgentClient, captureToken, type AgentApi } from '../../api/core/client';
import type { OutgoingAttachment } from '../../api/core/client';
import { t } from '../../i18n';
import { latestPlan, planCounts } from '../../state/session/plan';
import type { Row, ToolRow } from '../../state/transcript/rows';
import type { TurnChangeTurn } from '../../state/transcript/turnChanges';
import { SessionStore } from '../../state/session/sessionStore';
import { lastFailedTurn, type FailedTurn } from '../../state/session/retryTurn';
import { sessionStatus } from '../../state/session/sessionStatus';
import { listDir, readFile, type DirListing, type FileEntry, type FileText } from '../../api/workspace/workbench';
import type { ApprovalDecision, PendingApproval } from '../../api/core/types';
import type { ProviderCatalog } from '../../api/providers/models';
import type { ModelSwitchReply, ProviderEffortReply } from '../../api/providers/providers';
import type {
  ExecItem,
  MorrowBoard,
  MorrowCanvasModel,
  MorrowGoal,
  MorrowMessage,
  MorrowPresent,
  MorrowSchedule,
  MorrowShellModel,
  MorrowStatus,
} from './types';
import { permissionLabel, presetOf } from './approval';

/** Normalize a workspace path for the containment test only. */
function normalizedPath(value: string): string {
  return value.replace(/\\/g, '/').replace(/\/+$/, '');
}

/**
 * `presented.jsonl` does not record a session id, only the absolute path. A
 * handoff belongs to this session when it is inside this session's workspace;
 * remote rows keep their own host/workspace pair and are left to the viewer.
 */
function presentInWorkspace(path: string, workspace: string): boolean {
  const target = normalizedPath(path);
  const root = normalizedPath(workspace);
  if (root === '') return true;
  const windows = /^[A-Za-z]:\//.test(target) || target.startsWith('//');
  const left = windows ? target.toLowerCase() : target;
  const right = windows ? root.toLowerCase() : root;
  return left === right || left.startsWith(`${right}/`);
}

/** 左栏一行：H 的会话摘要里能如实给出的字段。 */
export interface AdapterSession {
  id: string;
  title: string;
  group: string;
  /** Folder the session runs in; the sidebar's first-class navigation key. */
  workspace?: string;
  /** 已归档：不再开始新工作，但仍然列在这里。 */
  archived?: boolean;
  /** 最近一次更新时间（毫秒）。Morrow 的左栏按它分成今天/昨天/更早。 */
  updatedAt?: number;
  /** 已折叠进日志的回合数；0 且没有标题就是还没有提示词的空白会话。 */
  turns?: number;
  /** 运行中的会话有金色呼吸点；等审批的变 rust 色。 */
  running?: boolean;
  attention?: boolean;
}

export interface AdapterInput {
  sessionId: string;
  status: string;
  connecting: boolean;
  needsResync: boolean;
  rows: readonly Row[];
  title: string;
  workspace: string;
  /** The session's starting pack; absent is a fact, not an empty string. */
  workbench?: string;
  /**
   * 这个会话的审批模式（`session/start.approve` 折出来的 id）。缺省表示日志没记，
   * 这时不能拿界面的默认顶上去冒充事实。
   */
  approve?: string;
  /** 这个会话的沙箱模式（`session/start.sandbox` + `sandbox/mode` 折出来的 id）。 */
  sandbox?: string;
  /** 进程提供的权限预设；来自 GET /api/permissions。 */
  permissionPresets?: readonly import('../../api/core/protocol').PermissionPreset[];
  /** 日志没记时进程的默认沙箱；来自同一个目录。 */
  defaultSandbox?: string;
  /** 日志没记时进程的默认审批；来自同一个目录。 */
  defaultApprove?: string;
  model: string;
  version: string;
  sessions: readonly AdapterSession[];
  canvasOpen: boolean;
  /**
   * 画布要显示的那份文档，来自工作区根目录的一次真实读取（见 loadCanvasDocument）。
   * 缺省/null 表示「没挑到或没读到」，画布保持空态——不是「还没轮到你」。
   */
  canvasDocument?: CanvasDoc | null;
  /** 目标；缺省表示这个会话没有目标，不是「还没读」。 */
  goal?: MorrowGoal | null;
  /** 团队工作板；缺省表示没跑过 team run。 */
  boards?: readonly MorrowBoard[];
  /** 交付清单；缺省表示没有交过文件。 */
  presents?: readonly MorrowPresent[];
  /** 定时任务；缺省表示没有排过。 */
  schedules?: readonly MorrowSchedule[];
  /** 每轮写过的文件，交给宿主的文件工作台。 */
  turnChanges?: readonly TurnChangeTurn[];
  /** 最新一次文件写入；用于工作台提示磁盘已经变了。 */
  agentWrite?: { seq: number; path: string } | null;
  /** 最新一次请求带给模型的工具名。 */
  toolNames?: readonly string[];
}

/**
 * 四个状态词直接来自 state/session/sessionStatus.ts —— 与 SessionView 头部同一个函数，
 * 不另造一套（docs/18 §6-W6 要求提到共用文件，现在它就叫这个名字）。
 */
export function adapterStatus(
  state: Pick<AdapterInput, 'status' | 'connecting' | 'needsResync'>,
): MorrowStatus {
  return sessionStatus(state);
}

function toolStatus(row: ToolRow): ExecItem['status'] {
  if (!row.done) return 'running';
  return row.ok === false ? 'error' : 'done';
}

/** 连续的 tool 行合成一个工具组；标题取组里第一个工具名。 */
function execGroup(rows: readonly ToolRow[]): MorrowMessage | null {
  const first = rows[0];
  if (first === undefined) return null;
  const items: ExecItem[] = rows.map((row) => ({
    id: row.key,
    label: row.tool,
    status: toolStatus(row),
    ...(row.args === undefined ? {} : { args: row.args }),
    ...(row.output === undefined ? {} : { output: row.output }),
    ...(row.ok === undefined ? {} : { ok: row.ok }),
    ...(row.durationMs === undefined ? {} : { durationMs: row.durationMs }),
    ...(row.errorCode === undefined ? {} : { errorCode: row.errorCode }),
  }));
  const anyRunning = items.some((item) => item.status === 'running');
  const anyError = items.some((item) => item.status === 'error');
  return {
    kind: 'exec',
    id: 'exec-' + first.key,
    title: first.tool,
    status: anyRunning ? 'running' : anyError ? 'error' : 'done',
    items,
  };
}

/**
 * 行投影 → Morrow 消息。
 *
 * 认五种行：user / assistant / tool / turn / error。其余（终端的、审批的、压缩的、
 * summary 的）在这一版不画：它们是 H 自己的语义，塞进 Morrow 的消息流会多出
 * 四条没人维护的渲染分支。顺序只按行顺序，不按分组猜测。
 *
 * turn 与 error 是后加的：日志里有这两类事实而界面少一条，等于界面比日志更乐观。
 */
export function rowsToMessages(rows: readonly Row[]): MorrowMessage[] {
  const out: MorrowMessage[] = [];
  let pending: ToolRow[] = [];
  // A turn divider is drawn at its start, but "branch here" needs the end row
  // that closes it. Index the ends first so the divider can carry that seq.
  const endByTurn = new Map<number, number>();
  for (const row of rows) {
    if (row.kind === 'turn' && row.phase === 'end') endByTurn.set(row.turn, row.seq);
  }
  const flush = (): void => {
    if (pending.length === 0) return;
    const group = execGroup(pending);
    if (group !== null) out.push(group);
    pending = [];
  };
  for (const row of rows) {
    if (row.kind === 'tool') {
      pending.push(row);
      continue;
    }
    flush();
    if (row.kind === 'turn') {
      // 只画每轮的起点：结尾那条 turn/end 是本轮的收尾，画出来就是重复的分隔线。
      if (row.phase === 'start') {
        const endSeq = endByTurn.get(row.turn);
        out.push({
          kind: 'turn',
          id: row.key,
          turn: row.turn,
          ...(row.seq === undefined ? {} : { seq: row.seq }),
          ...(endSeq === undefined ? {} : { endSeq }),
        });
      }
    } else if (row.kind === 'error') {
      out.push({
        kind: 'error',
        id: row.key,
        message: row.message,
        ...(row.retryable === true ? { retryable: true } : {}),
      });
    } else if (row.kind === 'user') {
      out.push({
        kind: 'user',
        id: row.key,
        text: row.text,
        seq: row.seq,
        ...(row.attachmentItems === undefined
          ? {}
          : {
              attachments: row.attachmentItems.map((attachment) => ({
                ...(attachment.id === undefined ? {} : { id: attachment.id }),
                kind: attachment.kind,
                ...(attachment.name === undefined ? {} : { name: attachment.name }),
                ...(attachment.path === undefined ? {} : { path: attachment.path }),
                bytes: attachment.bytes,
                ...(attachment.mediaType === undefined ? {} : { mediaType: attachment.mediaType }),
              })),
            }),
      });
    } else if (row.kind === 'assistant') {
      // 思考与正文分开：思考不是答案，不能并进正文里冒充一段话。
      if (row.reasoning !== undefined && row.reasoning.trim() !== '') {
        out.push({
          kind: 'thinking',
          id: row.key + '-r',
          text: row.reasoning,
          done: !row.streaming,
        });
      }
      if (row.text.trim() !== '') {
        out.push({
          kind: 'assistant',
          id: row.key,
          text: row.text,
          seq: row.seq,
          ...(row.streaming ? { streaming: true } : {}),
        });
      }
    }
  }
  flush();
  return out;
}

/** 分组标签：workspace 的最后一段目录名；空 workspace 归「临时」。 */
export function workspaceLabel(workspace: string): string {
  const trimmed = workspace.trim().replace(/[\\/]+$/, '');
  if (trimmed === '') return '临时';
  const parts = trimmed.split(/[\\/]/).filter((part) => part !== '' && part !== '?' && part !== '.');
  const last = parts[parts.length - 1];
  return last === undefined || last === '' ? '临时' : last;
}

function stampOf(ms: number | undefined): string {
  if (ms === undefined || !Number.isFinite(ms) || ms <= 0) return '';
  const date = new Date(ms);
  const pad = (value: number): string => String(value).padStart(2, '0');
  return `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function sessionsToNav(sessions: readonly AdapterSession[]): MorrowShellModel['sessions'] {
  return sessions.map((session) => {
    // Twenty rows all named 未命名会话 carry no identity. The moment they were
    // made is the only true difference left, so an untitled row puts the stamp
    // in the meta column (the title slot keeps a short 未命名) — one time per
    // row, and a column that lines up instead of a suffix that trails.
    const stamp = session.title === '' ? stampOf(session.updatedAt) : '';
    return {
      id: session.id,
      title: session.title === '' ? t('未命名') : session.title,
      group: session.group === '' ? '更早' : session.group,
      ...(session.workspace === undefined ? {} : { workspace: session.workspace }),
      ...(session.title === '' ? { untitled: true } : {}),
      ...(session.turns === 0 && session.title === '' && session.archived !== true ? { blank: true } : {}),
      ...(session.archived === true ? { archived: true } : {}),
      ...(session.running === true ? { running: true } : {}),
      ...(session.attention === true ? { attention: true } : {}),
      ...(session.updatedAt === undefined
        ? {}
        : { meta: stamp === '' ? relativeTime(session.updatedAt) : stamp }),
    };
  });
}

/**
 * 左栏分组：今天 / 昨天 / 更早 —— 与 Morrow 的 shell.tsx::groupSessions 同一条规则，
 * 判据是会话自己的 updatedAt，不是 workspace。没有 updatedAt 的会话落到「更早」，
 * 不猜成「今天」。
 */
export function sessionGroup(updatedAt: number | undefined, now: number): string {
  if (updatedAt === undefined) return '更早';
  const startOfDay = (ts: number): number => {
    const date = new Date(ts);
    date.setHours(0, 0, 0, 0);
    return date.getTime();
  };
  const today = startOfDay(now);
  if (updatedAt >= today) return '今天';
  if (updatedAt >= today - 86_400_000) return '昨天';
  return '更早';
}

/** Morrow 的 relativeTime：刚刚 / N 分钟前 / N 小时前 / 昨天 / 日期。 */
export function relativeTime(updatedAt: number): string {
  const diff = Date.now() - updatedAt;
  if (diff < 60_000) return t('morrow.relative.justNow');
  if (diff < 3_600_000) return t('morrow.relative.minutes', { v1: String(Math.floor(diff / 60_000)) });
  if (diff < 86_400_000) return t('morrow.relative.hours', { v1: String(Math.floor(diff / 3_600_000)) });
  const date = new Date(updatedAt);
  const today = new Date();
  today.setHours(0, 0, 0, 0);
  if (updatedAt >= today.getTime() - 86_400_000) return t('morrow.relative.yesterday');
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const day = String(date.getDate()).padStart(2, '0');
  return date.getFullYear() === today.getFullYear() ? `${month}/${day}` : `${String(date.getFullYear())}/${month}/${day}`;
}

/** 画布上那份文档：工作区里真实读到的一段文本，不是 demo 文档。 */
export interface CanvasDoc {
  kind: 'markdown' | 'text';
  title: string;
  text: string;
}

/** 不参与挑选的哨兵值。比任何真实档位都大，同档比较因此永远不会选中它。 */
const SKIP = Number.MAX_SAFE_INTEGER;

/**
 * 分档。档越小越该显示，同一档再按名字的码位序。
 *
 * 第一档是**入口文档**：README 与 AGENTS.md 这类先说「这个仓库是什么」的文件。
 * 之前只按后缀分档、同档按名字排序，于是根目录永远挑到 `AGENTS.md`（A 在 R 前），
 * 而一个人点开右栏想看的通常是 README。名字是有含义的，所以它参与分档，
 * 但仍然是一张**固定的表**——不猜、不看内容、不读大小。
 */
function docTier(name: string): number {
  // 点开头的是隐藏文件，不是给人读的文档。`.rustc_info.json` 这种构建产物
  // 落在这里，把它画进「文档」面板等于让人以为它是这个仓库的说明。
  if (name.startsWith('.')) return SKIP;
  const lower = name.toLowerCase();
  const stem = lower.replace(/\.(md|markdown|txt|rst)$/, '');
  if (lower.endsWith('.md') || lower.endsWith('.markdown')) {
    // 「先读这个」有几个惯例名，而它们之间也有先后：README 是这个仓库是什么，
    // index 是目录页，AGENTS.md 是改代码前必须读的规矩。分成三档而不是同档
    // 按名字排——否则 index 会因为 i < r 压过 README，而那不是想要的顺序。
    if (stem === 'readme') return 0;
    if (stem === 'index') return 1;
    if (stem === 'agents') return 2;
    return 3;
  }
  if (lower.endsWith('.ts') || lower.endsWith('.tsx')) return 4;
  if (lower.endsWith('.txt') || lower.endsWith('.rst')) return 5;
  // 其余一律不参与挑选。这个面板是「文档」，不是文件浏览器：一份 .json、
  // .lock 或 .toml 画在这里既不解释仓库，又会把真正的说明挤掉。挑不到就
  // 走空态，那比画一个看着像文档的机器文件诚实。
  return SKIP;
}

/**
 * 纯函数：从一次目录列举里挑出「最值得显示的那份」。
 *
 * 只看 name 与 kind：目录跳过；先比档（README/index > AGENTS > 其他 markdown >
 * .ts/.tsx > 其余），同档按名字的码位序取最小的那个（不按本地区排序——同一份
 * 目录在两台机器上必须挑出同一个文件）。
 * 挑不到就返回 null，由调用方决定空态文案；这里不编一份假文档。
 */
export function pickCanvasDocument(listing: DirListing): FileEntry | null {
  let best: FileEntry | null = null;
  let bestTier = Number.MAX_SAFE_INTEGER;
  for (const entry of listing.entries) {
    if (entry.kind !== 'file') continue;
    const tier = docTier(entry.name);
    if (tier === SKIP) continue;
    if (best === null || tier < bestTier || (tier === bestTier && entry.name < best.name)) {
      best = entry;
      bestTier = tier;
    }
  }
  return best;
}

/** binary 的那句空态文案；单列出来，好让测试与调用方指着同一句话。 */
export const BINARY_CANVAS_NOTE = '这是二进制文件，预览不显示';

/** 读到了、但一个字符都没有的文件：画一条空段落等于假装它是内容。 */
const EMPTY_CANVAS_NOTE = '（这个文件是空的）';

/**
 * FileText → 画布文档。三条规则都写在返回值里，不靠组件猜：
 * 后缀定 kind；binary 给一句说明而不是空的正文；truncated 在标题里标出来。
 */
export function canvasDocFromFile(file: FileText): CanvasDoc {
  const lower = file.path.toLowerCase();
  const kind = lower.endsWith('.md') || lower.endsWith('.markdown') ? 'markdown' : 'text';
  const title = file.truncated ? file.path + '（已截断）' : file.path;
  if (file.binary) return { kind: 'text', title, text: BINARY_CANVAS_NOTE };
  if (file.text.trim() === '') return { kind, title, text: EMPTY_CANVAS_NOTE };
  return { kind, title, text: file.text };
}

/** 拉文件用的两个函数；测试注入假的，生产用 api/workspace/workbench.ts 的实现。 */
export interface CanvasFiles {
  listDir(sessionId: string, path: string): Promise<DirListing>;
  readFile(sessionId: string, path: string): Promise<FileText>;
}

/**
 * 会话建好后真正拉一次：根目录 → 挑一份 → 读它。任何一步失败都回到 null，
 * 让画布停在空态——预览壳读不到文件不该把整个会话界面拖垮。
 */
export async function loadCanvasDocument(
  sessionId: string,
  files: CanvasFiles = { listDir, readFile },
): Promise<CanvasDoc | null> {
  try {
    const listing = await files.listDir(sessionId, '');
    const entry = pickCanvasDocument(listing);
    if (entry === null) return null;
    return canvasDocFromFile(await files.readFile(sessionId, entry.name));
  } catch {
    return null;
  }
}

/**
 * 画布：挑到并读到了文档就画它；否则给一个明确的空态（HTML = 尚未接入），
 * 而不是一篇 demo 文档冒充真实内容。
 */
function canvasFor(open: boolean, document: CanvasDoc | null): MorrowCanvasModel {
  if (document === null) {
    return {
      open,
      width: 360,
      title: '画布',
      tabs: [{ id: 'doc', label: '尚未接入', active: true }],
      document: { kind: 'html', title: '画布' },
    };
  }
  return {
    open,
    width: 360,
    title: '画布',
    tabs: [{ id: 'doc', label: '文档', active: true }],
    document: { kind: document.kind, title: document.title, text: document.text },
  };
}

/**
 * 权限预设：沙箱与审批一起决定当前是哪一档。日志没记时用进程默认；两处都
 * 没有就报「未记录」，不写死一个「每次询问」冒充。
 */
function permissionState(input: AdapterInput): { value: string; label: string } {
  const presets = input.permissionPresets ?? [];
  if (presets.length === 0) {
    return { value: '', label: t('morrow.composer.permission.unknown') };
  }
  const sandbox = (input.sandbox ?? '').trim() || (input.defaultSandbox ?? '').trim();
  const approve = (input.approve ?? '').trim() || (input.defaultApprove ?? '').trim();
  const value = presetOf(presets, sandbox, approve);
  const preset = presets.find((option) => option.value === value);
  return { value, label: permissionLabel(value, preset?.name ?? '') };
}

/** 纯函数：同样的输入产出同样的模型，所以测试不需要 DOM。 */
export function adapt(input: AdapterInput): MorrowShellModel {
  const plan = latestPlan(input.rows);
  const counts = plan === null ? null : planCounts(plan.items);
  const total = plan === null ? 0 : plan.items.length;
  const done = counts === null ? 0 : counts.completed;
  return {
    source: 'h',
    sessionId: input.sessionId,
    workspace: input.workspace,
    workbench: input.workbench ?? '',
    version: input.version,
    sessions: sessionsToNav(input.sessions),
    activeSessionId: input.sessionId,
    title: input.title === '' ? t('dyn.16abc19987') : input.title,
    status: adapterStatus(input),
    messages: rowsToMessages(input.rows),
    plan: plan === null ? null : { done, total },
    planDetail: plan,
    turnChanges: input.turnChanges ?? [],
    agentWrite: input.agentWrite ?? null,
    toolNames: input.toolNames ?? [],
    composer: {
      disabled: input.status === 'awaiting_approval',
      running: input.status === 'running' || input.status === 'awaiting_approval',
      model: input.model === '' ? '未记录' : input.model,
      // 模式：H 的会话有 plan 模式（输入 /plan 切），日志里没有单独字段时
      // 就报「默认」。这里不去猜，也不读 store —— 只映射日志能证明的事实。
      mode: '默认',
      // 权限读沙箱+审批的组合，日志没记时退到进程默认；两边都没有就报
      //「未记录」，不写死一个「每次询问」冒充。
      permission: permissionState(input).label,
      permissionValue: permissionState(input).value,
      permissionOptions: input.permissionPresets ?? [],
    },
    canvas: canvasFor(input.canvasOpen, input.canvasDocument ?? null),
    goal: input.goal ?? null,
    boards: input.boards ?? [],
    presents: input.presents ?? [],
    schedules: input.schedules ?? [],
  };
}

/**
 * 真实会话的数据源 hook。
 *
 * store 的生命周期跟着 sessionId：换会话重建、卸载时 stop()，与 SessionView 的做法
 * 一致。画布开关是本预览自己的视觉状态：它不改停靠语义，也不写日志。
 */
export interface LiveModel extends MorrowShellModel {
  /** 真正等待人决定的那一次调用；null 表示没有待审批。 */
  pendingApproval: PendingApproval | null;
  /** 最新一轮以失败/取消/中断收尾；宿主据此画「继续 / 重试 / 放弃」。 */
  failedTurn: FailedTurn | null;
  /** 最近一次动作错误（发送、重试、停止等）；null 表示没有。 */
  actionError: string | null;
  decide(decision: ApprovalDecision, note?: string): Promise<boolean>;
  /** Cancel the host deadline for the pending approval once the person interacts. */
  holdApproval?: (approvalId: string) => Promise<boolean>;
  send(text: string): Promise<boolean>;
  /** 带附件与计划位的同一发送路径；宿主输入区用它，旧调用仍可只送文本。 */
  sendMessage(
    text: string,
    attachments: readonly OutgoingAttachment[],
    plan: boolean,
  ): Promise<boolean>;
  /** POST a message into the durable next-turn queue (mode=queue). */
  queueMessage(
    text: string,
    attachments: readonly OutgoingAttachment[],
    plan: boolean,
  ): Promise<boolean>;
  /** Latest `agent/inbox` sequence, so the composer queue reloads on stream rows. */
  inboxSeq: number;
  /** Client for the durable inbox endpoints (read/edit/cancel/steer/pause). */
  inboxApi: AgentApi;
  /** Append text to the running turn; false when nothing is running. */
  steer(text: string): Promise<boolean>;
  stop(): Promise<boolean>;
  retryLastTurn(): Promise<boolean>;
  /** Copy the log through a completed turn; the app navigates to the child. */
  forkAt(seq: number): Promise<void>;
  /** Record a like/dislike on one assistant message; true when persisted. */
  recordFeedback(targetSeq: number, rating: 'like' | 'dislike'): Promise<boolean>;
  clearActionError(): void;
  toggleCanvas(): void;
  /** Live upstream catalogue for the running line, used by the model picker. */
  modelCatalog(): Promise<ProviderCatalog>;
  /** Switch the process model; resolves with the id the next turn will use. */
  selectModel(model: string): Promise<ModelSwitchReply>;
  /** The reasoning level the next turn asks for; empty means provider default. */
  effort: string;
  /** Whether this line's wire carries a reasoning-effort field at all. */
  effortSupported: boolean;
  /** Change it for the next turn without a restart. */
  setEffort(level: string): Promise<ProviderEffortReply>;
  /**
   * Switch this session to a permission preset. Widening the sandbox needs
   * `confirm` — the risk gate the UI showed — and the change applies from the
   * next turn.
   */
  selectPermission(preset: string, confirm?: boolean): Promise<boolean>;
  /** 追加一条 session/renamed；返回服务端折叠后的标题，失败抛错。 */
  rename(id: string, title: string): Promise<string>;
  /** 追加一条 session/archived，并把左栏那一行标成已归档。 */
  archive(id: string): Promise<void>;
  /** 删掉日志文件，并把那一行从左栏拿掉。没有撤销。 */
  remove(id: string): Promise<void>;
}

export function useAgentModel(sessionId: string | null, version = ''): LiveModel | null {
  const [canvasOpen, setCanvasOpen] = useState(true);
  // A live switch changes the composer label before the next request lands in
  // the log. Reset it on session change so one session cannot inherit another's
  // just-selected id; a reload falls back to the session record.
  const [modelOverride, setModelOverride] = useState<string | null>(null);
  // The level the process asks for. Session records do not carry it, so it is
  // read once from the provider report and then moved by the chip itself.
  const [effort, setEffortState] = useState('');
  const [effortSupported, setEffortSupported] = useState(false);
  const api = useMemo(() => new AgentClient({ token: captureToken() }), []);
  const store = useMemo(() => {
    if (sessionId === null) return null;
    return new SessionStore({ api, sessionId, token: captureToken() });
  }, [api, sessionId]);

  // 画布文档：这份预览自己读一份（Workbench 是组件内部构造的 store，没有单例）。
  // 两条界面各读各的同一个文件是允许的：真相在磁盘上，不在谁的内存里。
  const [canvasDocument, setCanvasDocument] = useState<CanvasDoc | null>(null);
  const [permissionCatalog, setPermissionCatalog] = useState<{
    presets: readonly import('../../api/core/protocol').PermissionPreset[];
    defaultSandbox: string;
    defaultApprove: string;
  }>({ presets: [], defaultSandbox: '', defaultApprove: '' });
  // `GET /api/presents` is process-wide; keep only the rows whose local path is
  // inside this session's workspace. That is the closest session scope the
  // manifest actually records.
  const [presents, setPresents] = useState<readonly MorrowPresent[]>([]);
  useEffect(() => {
    setModelOverride(null);
  }, [sessionId]);
  // A live switch belongs to the process, not to one session's start row. On a
  // reload the runner still reads the new id while `session/start` keeps the
  // old one, so ask the live route instead of painting a stale label.
  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    api.currentModel().then(
      (reply) => {
        if (live && reply.model !== '') setModelOverride(reply.model);
      },
      () => {
        // An older server without the route keeps the session record; a
        // missing label is better than a guessed one.
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId]);
  // Same reason as the model: the saved row is the only place a reload can see
  // which level the process will ask for.
  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    api.providers().then(
      (report) => {
        if (!live) return;
        setEffortState(report.defaults.reasoningEffort);
        setEffortSupported(
          ['openai', 'openai-compatible', 'responses', 'codex'].includes(report.api),
        );
      },
      () => {
        // Keep the empty default; the chip then shows "provider default".
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId]);
  // 权限预设：会话自己记的沙箱/审批在 state.session；进程提供的预设表在
  // GET /api/permissions。两处都要，菜单才能既标出当前值、又只画这个进程
  // 真的提供的预设。
  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    api.permissions().then(
      (report) => {
        if (!live) return;
        setPermissionCatalog({
          presets: report.presets,
          defaultSandbox: report.defaultSandbox,
          defaultApprove: report.defaultApprove,
        });
      },
      () => {
        // 读不到就不画选项：菜单只解释当前值，不猜进程提供什么。
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId]);
  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    setCanvasDocument(null);
    loadCanvasDocument(sessionId).then((doc) => {
      // 换会话后旧请求才回来：不许把上一个会话的文件画到这个会话上。
      if (live) setCanvasDocument(doc);
    });
    return () => {
      live = false;
    };
  }, [sessionId]);

  // 左栏要有东西可列。之前这里是 `sessions: []`，于是真实会话下左栏一直写着
  // 「还没有会话」，而服务端明明有好几个——那是把「没接」写成了「没有」。
  const [nav, setNav] = useState<readonly AdapterSession[]>([]);
  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    api.listSessions().then(
      (page) => {
        if (!live) return;
        setNav(
          page.sessions.map((session) => ({
            id: session.id,
            title: session.title ?? '',
            // 分组仍保留时间档，作为没有 workspace 的旧数据的回退；左栏在有
            // workspace 时按文件夹分组，时间只留在每行的 meta 里。
            group: sessionGroup(session.updatedAt, Date.now()),
            workspace: session.workspace ?? '',
            updatedAt: session.updatedAt,
            turns: session.turns ?? 0,
            ...(session.status === 'running' ? { running: true } : {}),
            ...(session.archived === true ? { archived: true } : {}),
          })),
        );
      },
      () => {
        // 读不到列表时左栏空着比填假数据诚实；会话本身仍然照常显示。
        if (live) setNav([]);
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId]);

  useEffect(() => {
    if (store === null) return;
    store.start();
    return () => {
      store.stop();
    };
  }, [store]);

  const subscribe = useCallback(
    (listener: () => void) =>
      store === null
        ? () => {
            // 没有 store 就没有订阅；返回空退订保持 useSyncExternalStore 的形状。
          }
        : store.subscribe(listener),
    [store],
  );
  const read = useCallback(() => (store === null ? null : store.getSnapshot()), [store]);
  const state = useSyncExternalStore(subscribe, read, read);

  const sessionWorkspace = state?.session?.workspace ?? '';
  useEffect(() => {
    // `/api/presents` is a process-wide manifest with no session id. Until the
    // session's workspace is known, filtering is impossible and showing the raw
    // list would leak other sessions' handoffs into this one.
    if (sessionId === null || sessionWorkspace === '') {
      setPresents([]);
      return undefined;
    }
    let live = true;
    setPresents([]);
    api.presents().then(
      (report) => {
        if (!live) return;
        setPresents(
          report.presents
            .filter((item) =>
              item.remote !== undefined
              || presentInWorkspace(item.path, sessionWorkspace),
            )
            .map((item) => ({
              ts: item.ts,
              path: item.path,
              size: item.size,
              description: item.description,
              ...(item.remote === undefined ? {} : { remote: item.remote }),
            })),
        );
      },
      () => {
        // A failed manifest is not an empty delivery: leave the list empty but
        // let the run page's own delivery report carry its error banner.
        if (live) setPresents([]);
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId, sessionWorkspace]);

  if (store === null || state === null || sessionId === null) return null;
  const base = adapt({
    sessionId,
    status: state.status,
    connecting: state.connecting,
    needsResync: state.needsResync,
    rows: state.rows,
    title: state.session?.title ?? '',
    workspace: state.session?.workspace ?? '',
    workbench: state.session?.workbench ?? '',
    approve: state.session?.approve ?? '',
    sandbox: state.session?.sandbox ?? '',
    permissionPresets: permissionCatalog.presets,
    defaultSandbox: permissionCatalog.defaultSandbox,
    defaultApprove: permissionCatalog.defaultApprove,
    model: modelOverride ?? state.session?.model ?? '',
    version,
    sessions: nav,
    canvasOpen,
    canvasDocument,
    turnChanges: state.turnChanges,
    agentWrite: state.agentWrite,
    toolNames: state.toolNames,
    presents,
  });
  return {
    ...base,
    pendingApproval: state.pendingApproval,
    failedTurn: state.status === 'idle' ? lastFailedTurn(state.rows) : null,
    actionError: state.actionError,
    decide: (decision: ApprovalDecision, note?: string) => store.decide(decision, note),
    holdApproval: (approvalId: string) => store.holdApproval(approvalId),
    send: (text: string) => store.sendMessage(text, [], false),
    sendMessage: (text: string, attachments: readonly OutgoingAttachment[], plan: boolean) =>
      store.sendMessage(text, attachments, plan),
    queueMessage: (text: string, attachments: readonly OutgoingAttachment[], plan: boolean) =>
      store.queueMessage(text, attachments, plan),
    inboxSeq: state.inboxSeq,
    inboxApi: api,
    steer: (text: string) => store.steerTurn(text),
    stop: () => store.cancelTurn(),
    retryLastTurn: () => store.retryLastTurn(),
    forkAt: (seq: number) => store.forkAt(seq),
    recordFeedback: (targetSeq: number, rating: 'like' | 'dislike') =>
      api.recordFeedback(sessionId, targetSeq, rating).then(
        () => true,
        () => false,
      ),
    clearActionError: () => store.clearActionError(),
    modelCatalog: () => api.providerCatalog('', ''),
    effort,
    effortSupported,
    setEffort: (level: string) =>
      api.setProviderEffort(level).then((reply) => {
        setEffortState(reply.effort);
        return reply;
      }),
    selectPermission: (preset: string, confirm = false) => store.setPermission(preset, confirm),
    selectModel: (model: string) =>
      api.selectModel(model).then((reply) => {
        if (reply.model !== '') setModelOverride(reply.model);
        // The new model carries its own saved level; repaint the chip from the
        // same report the process read.
        void api.providers().then(
          (report) => {
            setEffortState(report.defaults.reasoningEffort);
          },
          () => undefined,
        );
        return reply;
      }),
    toggleCanvas: () => {
      setCanvasOpen((was) => !was);
    },
    remove: (id: string) =>
      api.deleteSession(id).then(() => {
        // 删掉的行从列表里消失：它已经不在磁盘上，再留着就是画一个不存在的东西。
        setNav((was) => was.filter((session) => session.id !== id));
      }),
    archive: (id: string) =>
      api.archiveSession(id).then(() => {
        // 归档之后它仍然在列表里：只改标记，不删行。删行会让读者以为会话
        // 被删了，而契约把「归档」和「删除」分得很清。
        setNav((was) =>
          was.map((session) => (session.id === id ? { ...session, archived: true } : session)),
        );
      }),
    rename: (id: string, title: string) =>
      api.renameSession(id, title).then((response) => {
        // 左栏的标题来自服务端折叠，所以写完要重读，而不是把输入框里的字
        // 直接贴上去：服务端会裁剪，客户端贴的那份可能不是日志里的那份。
        setNav((was) =>
          was.map((session) => (session.id === id ? { ...session, title: response.title } : session)),
        );
        return response.title;
      }),
  };
}