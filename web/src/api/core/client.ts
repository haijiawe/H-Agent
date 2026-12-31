// The HTTP client: one place that knows the frozen wire contract
// (docs/contracts/api.md), the auth token and the error envelope.
//
// Two rules it exists to enforce:
//
//   * The token is read from ?token= exactly once, kept in sessionStorage (not
//     localStorage: a token must not survive the tab), and then stripped from
//     the address bar with history.replaceState — a token in the URL leaks into
//     screenshots, history and the Referer header.
//   * Every /api/* response is checked for the protocol version and for the
//     `{error:{code,message}}` envelope, so callers branch on a code and never
//     on a status number.

import { decodeFrame, HeaderVersion, IdempotencyKeyHeader, Version } from './protocol';
import type {
  PermissionCatalog,
  SetPermissionRequest,
  SetPermissionResponse,
} from './protocol';
import { parseReport, type CapabilityReport } from '../control/capabilities';
import {
  parseCustomProviders,
  parseModelSwitch,
  parseCurrentModel,
  parseProviderDefaults,
  parseProviderEffort,
  parseProviderMutation,
  parseProviderOAuthStart,
  parseProviderOAuthStatus,
  parseProviderProbe,
  parseProviders,
  type CustomProviderRequest,
  type CustomProvidersReply,
  type ProviderCatalogDraftRequest,
  type ProviderDefaultsReply,
  type ProviderDefaultsRequest,
  type ProviderEffortReply,
  type ModelSwitchReply,
  type CurrentModelReply,
  type ProviderMutation,
  type ProviderOAuthStart,
  type ProviderOAuthStatus,
  type ProviderProbe,
  type ProviderReport,
} from '../providers/providers';
import { parseBoards, type TeamBoardReport } from '../collaboration/teams';
import { parseGuardReport, type SessionGuardReport } from '../control/guard';
import {
  parseMcp,
  parseMcpImportReply,
  parseMcpImportScan,
  parseMcpLog,
  parseMcpOAuth,
  parseMcpProbe,
  parseMutation,
  parseSkillDetail,
  parseSkills,
  type McpImportReply,
  type McpImportRequest,
  type McpImportScan,
  type McpInstallRequest,
  type McpLogReport,
  type McpOAuthStatus,
  type McpProbeReply,
  type McpReport,
  type McpUpdateRequest,
  type MutationReply,
  type SkillCreateRequest,
  type SkillDetail,
  type SkillInstallRequest,
  type SkillOpenReply,
  type SkillOpenRequest,
  type SkillRootsUpdateRequest,
  type SkillUpdateRequest,
  type SkillsReport,
} from '../control/capabilityAdmin';
import {
  parseMarket,
  parseMarketMutation,
  parseMarketSearch,
  type MarketInstallRequest,
  type MarketMutationReply,
  type MarketReport,
  type MarketSearchReply,
  type MarketSearchRequest,
} from '../control/market';
import { parseUsage, parseUsageOverview, type SessionUsage, type UsageOverview } from '../control/usage';
import { parseRecovery, type RecoveryPreview } from '../control/recovery';
import { parseCatalog, type ProviderCatalog } from '../providers/models';
import {
  parseWizardSmoke,
  parseWizardState,
  parseWizardWorkspaceCheck,
  type WizardSmoke,
  type WizardState,
  type WizardWorkspaceCheck,
} from '../onboarding/wizard';
import {
  parsePickStart,
  parsePickStatus,
  type WorkspacePickStart,
  type WorkspacePickStatus,
} from '../workspace/pick';
import { parseDesktopState, type DesktopState } from '../workspace/desktop';
import { parseDoctorReport, type DoctorReport } from '../control/doctor';
import { parseIndexReport, type IndexReport } from './index';
import { parseGoal, type Goal } from '../delivery/goal';
import {
  parseInbox,
  parseInboxCancel,
  parseInboxMove,
  parseInboxPause,
  parseInboxSeq,
  type InboxCancelReply,
  type InboxEditReply,
  type InboxMoveReply,
  type InboxPauseReply,
  type InboxQueue,
  type InboxReport,
  type InboxSteerReply,
} from '../control/inbox';
import type {
  ArchiveSessionRequest,
  ArchiveSessionResponse,
  DeleteSessionResponse,
  RenameSessionRequest,
  RegenerateTitleResponse,
  RenameSessionResponse,
} from './protocol';
import { parseSchedules, type ScheduleReport } from '../delivery/schedules';
import {
  parseCheckpoints,
  parseRestoreReply,
  parseWorktrees,
  type CheckpointReport,
  type RestoreReply,
  type WorktreeAction,
  type WorktreeReport,
} from '../control/maintenance';
// Its parser has its own name because `parseReport` is already taken twice
// above and a third import of that name would silently keep the last one.
import {
  parseSpawnAccepted,
  parseTree,
  type SubagentSpawnAccepted,
  type SubagentSpawnRequest,
  type SubagentTree,
} from '../collaboration/subagents';
import {
  parseDelivery,
  parseGithubCredential,
  parsePublishAccepted,
  parseCiStatus,
  parseCiRerunAccepted,
  parseCiActionReceipt,
  type CiActionReceipt,
  type CiCommentRequest,
  type CiMergeRequest,
  type CiRerunAccepted,
  type CiRerunRequest,
  type CiReviewRequest,
  type CiStatus,
  type CiStatusQuery,
  type DeliveryReport,
  type GithubCredentialStatus,
  type PublishAccepted,
  type PublishRequest,
} from '../delivery/delivery';
import {
  parseInterruptReply,
  parsePromptReply,
  parseTeamDispatch,
  parseTeamLog,
  parseTeamRoster,
  parseTeamStop,
  parseTeamTaskReply,
  type PromptReply,
  type TeamDispatchReply,
  type TeamEnqueueRequest,
  type TeamLog,
  type TeamRoster,
  type TeamStopReply,
  type TeamTaskReply,
} from '../control/control';
// Aliased: `capabilities` and `presents` both export a `parseReport`, and they
// parse different answers. Two imports of one name would silently keep the last.
import { parseReport as parsePresentReport, type PresentReport } from '../delivery/presents';
import type {
  ApprovalDecision,
  ApprovalDecisionResponse,
  Attachment,
  CancelResponse,
  EventsPage,
  ForkSessionRequest,
  PingFrame,
  PostMessageResponse,
  ServerFrame,
  SessionDetail,
  SessionList,
  SteerResponse,
  CreateSessionRequest,
  CreateSessionResponse,
  SwitchWorkbenchRequest,
  SwitchWorkbenchResponse,
  SetApproveRequest,
  SetApproveResponse,
  CommandRequest,
  CommandResponse,
  FeedbackRequest,
  FeedbackResponse,
  WorkbenchCatalog,
  WorkbenchDetail,
  WorkbenchDraft,
  WorkbenchPluginsConfig,
  WorkbenchPluginsDraft,
  PluginCatalog,
  Activity,
  MemoryEntry,
  MemoryKind,
  MemoryForgetRow,
  MemoryList,
  MemoryCompactReport,
  MemoryCompactRequest,
  MemoryPurgeReport,
  MemoryPurgeRequest,
  MemoryRecord,
  MemoryReview,
  MemoryExplain,
  MemoryExplainEntry,
  MemoryRecallReason,
  Plan,
  SearchReport,
} from './types';
import { t as tx } from '../../i18n';

// The wire views moved to protocol.ts. Morrow imports them from this facade,
// so keep the historical path working rather than touching every panel.
export type {
  Activity,
  ActivityCall,
  MemoryEntry,
  MemoryKind,
  MemoryForgetRow,
  MemoryList,
  MemoryCompactReport,
  MemoryPurgeReport,
  MemoryRecord,
  MemoryReview,
  MemoryExplain,
  MemoryExplainEntry,
  MemoryRecallReason,
  Plan,
  PlanItem,
  SearchHit,
  SearchReport,
} from './types';

/** The error envelope's machine-readable half, surfaced as a throwable. */
export class ApiError extends Error {
  readonly code: string;
  readonly status: number;
  readonly details: Record<string, unknown> | undefined;

  constructor(code: string, message: string, status: number, details?: Record<string, unknown>) {
    super(message);
    this.name = 'ApiError';
    this.code = code;
    this.status = status;
    this.details = details;
  }
}

/**
 * Can this failure heal on its own?
 *
 * A fetch that never reached the server — offline, a connection reset, the
 * desktop shell navigating into a session while the page is still settling —
 * rejects with a TypeError, not an ApiError. A 5xx, a 429 or a 408 is the
 * server saying the same thing: try again. Everything else (a 401 with a stale
 * token, a 404 for a session that was deleted, a protocol mismatch) will fail
 * identically forever, so retrying it only delays the sentence the reader
 * needs.
 */
export function isTransientFailure(error: unknown): boolean {
  if (!(error instanceof ApiError)) return true;
  return error.status >= 500 || error.status === 429 || error.status === 408;
}

export interface PluginImportRequest {
  path: string;
  name?: string;
  force?: boolean;
  dryRun?: boolean;
  trustNativeUi?: boolean;
}

export interface PluginImportCompatibility {
  level: string;
  evidence: string[];
  gaps: string[];
  versionSource: string;
  partial: boolean;
}

export interface PluginPromptPreview {
  kind: string;
  name: string;
  source: string;
  text: string;
  truncated: boolean;
}

export interface PluginImportReply {
  name: string;
  version: string;
  description: string;
  pluginDir: string;
  dryRun: boolean;
  partial: boolean;
  nativeUi: boolean;
  permissions: string[];
  files: string[];
  filesTruncated: boolean;
  prompts: PluginPromptPreview[];
  promptsTruncated: boolean;
  skills: string[];
  experts: string[];
  mcpServers: string[];
  warnings: string[];
  skipped: string[];
  compatibility?: PluginImportCompatibility;
}

function stringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === 'string');
}

function parsePromptPreview(value: unknown): PluginPromptPreview | null {
  if (typeof value !== 'object' || value === null) return null;
  const record = value as Record<string, unknown>;
  if (typeof record.kind !== 'string' || typeof record.name !== 'string') return null;
  return {
    kind: record.kind,
    name: record.name,
    source: typeof record.source === 'string' ? record.source : '',
    text: typeof record.text === 'string' ? record.text : '',
    truncated: record.truncated === true,
  };
}

function parsePluginImportReply(value: unknown): PluginImportReply {
  const record = typeof value === 'object' && value !== null
    ? (value as Record<string, unknown>)
    : null;
  if (record === null || typeof record.name !== 'string') {
    throw new ApiError('bad_plugin_import_reply', '服务端返回了无法识别的插件导入结果', 200);
  }
  const compatibilityRaw = typeof record.compatibility === 'object' && record.compatibility !== null
    ? (record.compatibility as Record<string, unknown>)
    : null;
  const compatibility = compatibilityRaw === null
    ? undefined
    : {
        level: typeof compatibilityRaw.level === 'string' ? compatibilityRaw.level : '',
        evidence: stringList(compatibilityRaw.evidence),
        gaps: stringList(compatibilityRaw.gaps),
        versionSource: typeof compatibilityRaw.versionSource === 'string'
          ? compatibilityRaw.versionSource
          : '',
        partial: compatibilityRaw.partial === true,
      };
  return {
    name: record.name,
    version: typeof record.version === 'string' ? record.version : '',
    description: typeof record.description === 'string' ? record.description : '',
    pluginDir: typeof record.pluginDir === 'string' ? record.pluginDir : '',
    dryRun: record.dryRun === true,
    partial: record.partial === true,
    nativeUi: record.nativeUi === true,
    permissions: stringList(record.permissions),
    files: stringList(record.files),
    filesTruncated: record.filesTruncated === true,
    prompts: Array.isArray(record.prompts)
      ? record.prompts
          .map(parsePromptPreview)
          .filter((prompt): prompt is PluginPromptPreview => prompt !== null)
      : [],
    promptsTruncated: record.promptsTruncated === true,
    skills: stringList(record.skills),
    experts: stringList(record.experts),
    mcpServers: stringList(record.mcpServers),
    warnings: stringList(record.warnings),
    skipped: stringList(record.skipped),
    ...(compatibility === undefined ? {} : { compatibility }),
  };
}

export interface ClientOptions {
  /** Origin the API lives on; '' means same origin (the shipped UI). */
  baseUrl?: string;
  token: string;
  protocolVersion?: number;
  fetchImpl?: typeof fetch;
  /** Frame-wide sink for failed API calls; quota codes raise one notice. */
  onError?: (error: ApiError) => void;
}

export interface ListSessionsOptions {
  cursor?: string;
  limit?: number;
}

/**
 * What `postMessage` puts in `attachments`.
 *
 * It is the protocol's Attachment plus the two optional members the server's
 * own struct declares — `mediaType` and `name` at
 * crates/protocol/src/protocol/mod.rs:180-193, both `Option<String>` and both
 * recorded per attachment (`server.rs:2021-2022`). The generated
 * `protocol.ts` predates them and is owned elsewhere, so they are added here
 * rather than restated there: this is the `Attachment` type, not a copy of it,
 * and an older server simply ignores what it does not read. They are what lets
 * a transcript say "shot.png (image/png)" instead of "an image".
 */
export type OutgoingAttachment = Attachment & { name?: string; mediaType?: string };

/**
 * 记忆的两个作用域。这就是 crates/protocol 的 `memory_scope` 里的两个词，线上契约，
 * 没有第三个值 —— 也就没有「全部」这种语义，读者必须自己选一边看。
 */
export type MemoryScope = 'project' | 'global';

/**
 * 工作区里 git 认得的一处改动（api.md §4.19 的列表形态）。
 *
 * `status` 是 git 的词（modified / added / deleted / renamed / untracked /
 * conflicted），客户端不翻译它：翻译发生在画它的那一层，而不是数据层，否则一个
 * 更新的服务端多给一个词时，这里会先把它悄悄折叠成「修改」。
 */
export interface GitChange {
  path: string;
  status: string;
  additions: number;
  deletions: number;
}

/**
 * 一个文件的 unified diff（api.md §4.19 的单文件形态）。
 *
 * `text` 是 git 的原始输出，服务端刻意不解析（契约里写了理由：`git` 已经写对了
 * 这种格式，第二份解析器只会在「文件末尾没有换行」「二进制标记」「重命名头」这些
 * 真正难看的地方先坏）。单文件形态比列表多一个状态词：`unchanged`。
 */
export interface GitFileDiff {
  path: string;
  status: string;
  text: string;
  truncated: boolean;
}

/** `POST /api/sessions/{id}/revert` 的答案：落盘后的字节数与摘要。 */
export interface GitRevert {
  path: string;
  bytes: number;
  sha256: string;
}

function memoryText(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

/**
 * 解码 `{files:[…]}`。
 *
 * 形状不对时给空列表而不是抛错：一条不认识的答案和「工作区是干净的」在画面上必须
 * 分开说，而那条判断归画它的那一层 —— 面板拿到的是列表，读失败的是请求本身。
 * 空 path 的行不是一行：它在界面上会是一条点了打不中的按钮。
 */
function parseGitChanges(value: unknown): GitChange[] {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  const rows = Array.isArray(body.files) ? body.files : [];
  const files: GitChange[] = [];
  for (const raw of rows) {
    if (typeof raw !== 'object' || raw === null) continue;
    const row = raw as Record<string, unknown>;
    const path = memoryText(row.path);
    if (path === '') continue;
    files.push({
      path,
      status: memoryText(row.status),
      additions: memoryNumber(row.additions),
      deletions: memoryNumber(row.deletions),
    });
  }
  return files;
}

/**
 * 解码 `{path, status, text, truncated}`。
 *
 * 这里**抛错**而上面那个给空列表，差别就是两种答案的分量：空列表说的是一件关于
 * 工作区的事（没有改动），而一个缺 `text` 的单文件答案说的是一件关于服务端的事
 * （这条路由它不认识）。把后者画成「没有差异」，读者会以为文件没变。
 */
function parseGitFileDiff(value: unknown, requested: string): GitFileDiff {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
  if (body === null || typeof body.text !== 'string') {
    throw new Error(tx('dyn.8b59862709', { v1: requested }));
  }
  const echo = memoryText(body.path);
  return {
    path: echo === '' ? requested : echo,
    status: memoryText(body.status),
    text: body.text,
    truncated: body.truncated === true,
  };
}

function memoryNumber(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

/**
 * 解码一个 entry。
 *
 * 空 id 的行不是一行：忘记要靠 id，没有 id 的条目在界面上是一个点了就会发出一条
 * 打不中的请求的按钮。缺字段按零值补齐而不是抛错，因为这份列表读的是磁盘上的
 * 累积文件，一条被手工编辑过的旧行不该让整块面板变红。
 */
function memoryEntry(value: unknown): MemoryEntry | null {
  if (typeof value !== 'object' || value === null) return null;
  const row = value as Record<string, unknown>;
  const id = memoryText(row.id);
  if (id === '') return null;
  const supersedes = memoryText(row.supersedes);
  const sourceSession = memoryText(row.sourceSession);
  const confidence = typeof row.confidence === 'number' && Number.isFinite(row.confidence) ? row.confidence : undefined;
  const expiresAt = typeof row.expiresAt === 'number' && Number.isFinite(row.expiresAt) ? row.expiresAt : undefined;
  const kind: MemoryKind | undefined = row.kind === 'todo' || row.kind === 'fact' ? row.kind : undefined;
  return {
    v: memoryNumber(row.v),
    seq: memoryNumber(row.seq),
    id,
    ts: memoryNumber(row.ts),
    scope: memoryText(row.scope),
    workspace: memoryText(row.workspace),
    text: memoryText(row.text),
    ...(supersedes === '' ? {} : { supersedes }),
    ...(sourceSession === '' ? {} : { sourceSession }),
    ...(confidence === undefined ? {} : { confidence }),
    ...(expiresAt === undefined ? {} : { expiresAt }),
    ...(kind === undefined ? {} : { kind }),
  };
}

/** 解码 `GET /api/memory` 的答案。形状不对时宁可少画几行，也不抛错。 */
export function parseMemoryList(value: unknown): MemoryList {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  const rows = Array.isArray(body.entries) ? body.entries : [];
  const entries: MemoryEntry[] = [];
  for (const raw of rows) {
    const entry = memoryEntry(raw);
    if (entry !== null) entries.push(entry);
  }
  return { entries, path: memoryText(body.path) };
}

function memoryRecord(value: unknown): MemoryRecord | null {
  if (typeof value !== 'object' || value === null) return null;
  const row = value as Record<string, unknown>;
  const entry = memoryEntry(row.entry);
  const state = memoryText(row.state);
  if (entry === null) return null;
  if (state !== 'current' && state !== 'corrected' && state !== 'forgotten' && state !== 'expired') {
    return null;
  }
  const supersededBy = memoryText(row.supersededBy);
  const forgottenAt = memoryNumber(row.forgottenAt);
  const expiredAt = memoryNumber(row.expiredAt);
  return {
    entry,
    state,
    ...(supersededBy === '' ? {} : { supersededBy }),
    ...(forgottenAt > 0 ? { forgottenAt } : {}),
    ...(expiredAt > 0 ? { expiredAt } : {}),
    detail: memoryText(row.detail),
  };
}

/** 解码 `GET /api/memory/history`；坏行跳过，不抛错。 */
export function parseMemoryReview(value: unknown): MemoryReview {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  const records = (raw: unknown): MemoryRecord[] => {
    const rows = Array.isArray(raw) ? raw : [];
    const out: MemoryRecord[] = [];
    for (const row of rows) {
      const record = memoryRecord(row);
      if (record !== null) out.push(record);
    }
    return out;
  };
  return {
    scope: memoryText(body.scope),
    workspace: memoryText(body.workspace),
    current: records(body.current),
    history: records(body.history),
    path: memoryText(body.path),
  };
}

const RECALL_REASONS: readonly MemoryRecallReason[] = [
  'current',
  'scope',
  'query-match',
  'no-query-match',
  'newest-first',
];

/** 解码 `GET /api/memory/explain`；坏行跳过，不认识的 reason 丢掉。 */
export function parseMemoryExplain(value: unknown): MemoryExplain {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  const rows = Array.isArray(body.entries) ? body.entries : [];
  const entries: MemoryExplainEntry[] = [];
  for (const raw of rows) {
    if (typeof raw !== 'object' || raw === null) continue;
    const row = raw as Record<string, unknown>;
    const entry = memoryEntry(row.entry);
    if (entry === null) continue;
    const matchedTerms = (Array.isArray(row.matchedTerms) ? row.matchedTerms : [])
      .map(memoryText)
      .filter((term) => term !== '');
    const reasons = (Array.isArray(row.reasons) ? row.reasons : []).filter(
      (reason): reason is MemoryRecallReason =>
        typeof reason === 'string' && (RECALL_REASONS as readonly string[]).includes(reason),
    );
    entries.push({
      entry,
      rank: memoryNumber(row.rank),
      score: memoryNumber(row.score),
      matchedTerms,
      reasons,
    });
  }
  return {
    scope: memoryText(body.scope),
    workspace: memoryText(body.workspace),
    query: memoryText(body.query),
    order: body.order === 'relevance' ? 'relevance' : 'newest-first',
    entries,
  };
}

/** 一条命中：与 crates/server/src/workspace_route.rs 的 `Hit` 同形（api.md §4.22）。 */
export interface WorkspaceHit {
  /** 相对工作区的路径，与文件树用的是同一种写法。 */
  path: string;
  /** 行号，从 1 起 —— 编辑器与编译器的约定。 */
  line: number;
  /** 列号，从 1 起，按字符计数（不是字节）。 */
  column: number;
  /** 那一行的内容，尾部空白去掉，长行截断。 */
  text: string;
}

/**
 * `GET /api/sessions/{id}/search?q=` 的答案。
 *
 * `files` 与 `truncated` 不是装饰：它们让「没找到」能区分成「扫过了但没有」与
 * 「根本没扫全」。所以三个字段分开带走，谁也不许在解码时被抹平成空数组。
 */
export interface WorkspaceSearch {
  /** 服务端回声的查询词 —— 高亮要用产生这批结果的那个词，不是输入框里现在的。 */
  query: string;
  /** 读过多少个文件。 */
  files: number;
  /** 命中或文件数触到了上限，结果不完整。 */
  truncated: boolean;
  hits: WorkspaceHit[];
}

function searchNumber(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

/**
 * 解码工作区搜索答案。
 *
 * 和 capabilities / schedules 一样解析而不是断言：这条路由比冻结的 protocol 模块新，
 * 一个只认识旧字段的服务端不该让整块面板拿到 undefined。没有 path 的命中不是一条
 * 命中（它在面板里会变成一个没有文件名的分组），直接丢掉。
 */
export function parseWorkspaceSearch(value: unknown): WorkspaceSearch {

  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  const rows = Array.isArray(body.hits) ? body.hits : [];
  const hits: WorkspaceHit[] = [];
  for (const raw of rows) {
    if (typeof raw !== 'object' || raw === null) continue;
    const row = raw as Record<string, unknown>;
    const path = memoryText(row.path);
    if (path === '') continue;
    hits.push({
      path,
      line: searchNumber(row.line),
      column: searchNumber(row.column),
      text: memoryText(row.text),
    });
  }
  return {
    query: memoryText(body.query),
    files: searchNumber(body.files),
    truncated: body.truncated === true,
    hits,
  };
}

export interface EventsFilter {
  /** Case-insensitive substring over the verbatim event (seq, type, payload). */
  q?: string;
  /** Exact event `type` match. */
  type?: string;
}

/** The subset of the client the session screen needs, so tests can fake it. */
export interface AgentApi {
  listSessions(options?: ListSessionsOptions): Promise<SessionList>;
  getSession(id: string): Promise<SessionDetail>;
  events(id: string, after: number, limit?: number, before?: number, filter?: EventsFilter): Promise<EventsPage>;
  /** Read-only guard posture: auto-review, external hooks and terminal modes. */
  guard?(id: string): Promise<SessionGuardReport>;
  /** The session's raw JSONL log, for the `/download-log` command. */
  downloadLog(id: string): Promise<Blob>;
  /** Fold older history into a summary; false means nothing was worth folding. */
  compactSession(id: string): Promise<{ sessionId: string; compacted: boolean }>;
  postMessage(
    id: string,
    text: string,
    attachments?: readonly OutgoingAttachment[],
    plan?: boolean,
    mode?: 'prompt' | 'queue' | 'steer',
  ): Promise<PostMessageResponse>;
  /**
   * Retry the last turn after it ended in `error`, `cancelled` or
   * `interrupted` (§4.6.1). The prompt comes from the log, not from this
   * request; the new turn records its own attempt and the turn it repeats. A
   * completed turn is refused.
   */
  retryLastTurn?(id: string): Promise<PostMessageResponse>;
  /** Ask the running turn to stop (§4.9); the turn's ending arrives on the stream. */
  cancel(id: string): Promise<CancelResponse>;
  /** Inject text into the running turn (§4.10); 409 when nothing is running. */
  steer(id: string, text: string): Promise<SteerResponse>;
  /** Record a slash command the surface accepted; one row per command. */
  runCommand(id: string, command: string): Promise<CommandResponse>;
  /** Record an operator verdict on one assistant message. */
  recordFeedback(
    id: string,
    targetSeq: number,
    rating: 'like' | 'dislike',
    note?: string,
  ): Promise<FeedbackResponse>;
  renameSession(id: string, title: string): Promise<RenameSessionResponse>;
  regenerateTitle(id: string): Promise<RegenerateTitleResponse>;
  archiveSession(id: string, reason?: string): Promise<ArchiveSessionResponse>;
  deleteSession(id: string): Promise<DeleteSessionResponse>;
  decide(
    id: string,
    approvalId: string,
    decision: ApprovalDecision,
    note?: string,
  ): Promise<ApprovalDecisionResponse>;
  /**
   * Cancel the host deadline for a timed approval/question without answering
   * it (`decision: "hold"` on the same route). Optional so existing test
   * fakes that only exercise allow/deny keep compiling; a surface without it
   * simply never holds a card.
   */
  holdApproval?(id: string, approvalId: string): Promise<boolean>;
  /** What this process was configured with; one GET, no session involved. */
  capabilities(): Promise<CapabilityReport>;
  /**
   * The local desktop preview (Windows full-access only). Optional so fakes
   * that predate the panel keep compiling; a surface without it renders the
   * unavailable note instead of guessing a frame.
   */
  desktopState?(): Promise<DesktopState>;
  /** One BMP frame of a monitor (primary when omitted); the page turns it into a blob URL. */
  desktopFrame?(monitor?: number): Promise<Blob>;
  /** The model line this process started with; a read-only snapshot. */
  providers(): Promise<ProviderReport>;
  /** The same read-only environment report as `h-agent doctor`. */
  doctor(): Promise<DoctorReport>;
  /** Totals from the derived session index; `available:false` before the first rebuild. */
  indexStats(): Promise<IndexReport>;
  /** Drop and re-derive the index from the append-only session logs. */
  rebuildIndex(): Promise<IndexReport>;
  /** Live `GET {base}/models` for the selected line; failures are 200 with ok:false. */
  providerCatalog(provider: string, account: string): Promise<ProviderCatalog>;
  /** Live `/models` for an unsaved form; uses its address/protocol/key. */
  providerCatalogDraft(request: ProviderCatalogDraftRequest): Promise<ProviderCatalog>;
  /** Save one model's generation defaults; restart is required before it applies. */
  saveProviderDefaults(request: ProviderDefaultsRequest): Promise<ProviderDefaultsReply>;
  /** Switch the running process's model; the next turn uses it, no restart. */
  selectModel(model: string): Promise<ModelSwitchReply>;
  /** The model the runner reads on the next turn, not the startup snapshot. */
  currentModel(): Promise<CurrentModelReply>;
  /** Switch to a line that already has a credential; restart is required. */
  selectProvider(provider: string, model: string, account: string): Promise<ProviderMutation>;
  /** Store an API key for one API-key line and switch to it. */
  setProviderKey(
    provider: string,
    key: string,
    model: string,
    account: string,
  ): Promise<ProviderMutation>;
  /** Start a browser OAuth login; returns a handle to poll. */
  startProviderOAuth(provider: string, account: string): Promise<ProviderOAuthStart>;
  /** Read the login's URL, user code and state; never a token. */
  providerOAuthStatus(id: string): Promise<ProviderOAuthStatus>;
  /** Make one minimal real request to a line; a failed probe is still a 200. */
  probeProvider(provider: string, model: string, account: string): Promise<ProviderProbe>;
  /** Team boards `h-agent team run` left in the data dir; one GET, no session. */
  teams(): Promise<TeamBoardReport>;
  /** The goal a session pursues, or null when it pursues none. */
  getGoal(id: string): Promise<Goal | null>;
  /** Record a goal at the end of the log; does not start a turn. */
  startGoal(id: string, text: string, maxRounds: number): Promise<Goal | null>;
  /** Record why the active goal stopped. */
  endGoal(
    id: string,
    reason: 'complete' | 'blocked' | 'cancelled',
    note?: string,
  ): Promise<Goal | null>;
  /** Both durable input queues, folded from `agent/inbox`. */
  inbox(id: string): Promise<InboxReport>;
  /** Remove one still-pending message by id; never clears the queue. */
  cancelInbox(id: string, messageId: string): Promise<InboxCancelReply>;
  /** Reorder inside one queue, or move into `toQueue` at an insertion index. */
  moveInbox(
    id: string,
    messageId: string,
    toIndex: number,
    toQueue?: InboxQueue,
  ): Promise<InboxMoveReply>;
  /** Pause or resume delivery for both queues. */
  pauseInbox(id: string, paused: boolean): Promise<InboxPauseReply>;
  /** Rewrite one pending message's text in place. */
  editInbox(id: string, messageId: string, text: string): Promise<InboxEditReply>;
  /** Move one queued next-turn message into the running turn's next step. */
  steerInbox(id: string, messageId: string): Promise<InboxSteerReply>;
  /** Files the model handed over with `present`; one GET, no session. */
  presents(): Promise<PresentReport>;
  schedules(): Promise<ScheduleReport>;
  addSchedule(input: {
    rule: string;
    prompt: string;
    target?: string;
    startMs?: number;
  }): Promise<ScheduleReport>;
  updateSchedule(
    id: string,
    input: {
      rule?: string;
      prompt?: string;
      startMs?: number;
      paused?: boolean;
    },
  ): Promise<ScheduleReport>;
  /** Queue one manual delivery for the next tick; the tick still executes it. */
  runSchedule(id: string): Promise<ScheduleReport>;
  removeSchedule(id: string): Promise<ScheduleReport>;
  /**
   * 在一个会话的工作区里按子串搜文本行（§4.22）。
   *
   * 会话 id 是必需的：工作区路径只记在会话日志的 session/start 里，没有它就没有
   * 搜索范围。空查询**不发请求**——服务端对它回 400，而那从来不是读者的意思。
   */
  searchWorkspace(id: string, query: string, limit?: number): Promise<WorkspaceSearch>;
  /**
   * 跨会话查找消息（GET /api/search）。
   *
   * 空查询服务端回 400，而空串从来不是读者要搜的词：调用方必须不发请求、直接 idle。
   * `limit` 省略时由服务端定上限，触到上限的答案为 `truncated=true`。
   */
  searchAll(query: string, limit?: number): Promise<SearchReport>;
  subagents(id: string): Promise<SubagentTree>;

  /**
   * The last CLI-recorded verify and pull-request reports for one session.
   * Read-only: this never starts `h-agent verify` or `h-agent pr`.
   */
  delivery(id: string): Promise<DeliveryReport>;
  publishPr(id: string, request: PublishRequest): Promise<PublishAccepted>;
  ciStatus(id: string, query?: CiStatusQuery): Promise<CiStatus>;
  rerunCi(id: string, request: CiRerunRequest): Promise<CiRerunAccepted>;
  reviewCi(id: string, request: CiReviewRequest): Promise<CiActionReceipt>;
  commentCi(id: string, request: CiCommentRequest): Promise<CiActionReceipt>;
  mergeCi(id: string, request: CiMergeRequest): Promise<CiActionReceipt>;
  /** Whether a GitHub token is saved in the OS credential store; never the token. */
  githubCredential(): Promise<GithubCredentialStatus>;
  /** Save one token; the server writes it to the OS store. */
  saveGithubCredential(token: string): Promise<GithubCredentialStatus>;
  /** Delete the saved token. */
  removeGithubCredential(): Promise<GithubCredentialStatus>;
  usage(id: string): Promise<SessionUsage>;
  /**
   * Token overview across sessions (`GET /api/usage?limit=`). `null` when the
   * reply is not a shape this build can read, so the caller can say so instead
   * of painting zeroes.
   */
  usageOverview?(limit?: number): Promise<UsageOverview | null>;
  /**
   * Where the last turn stopped, for the interrupted-turn banner. Optional so
   * a host API without the route still renders the banner without the detail.
   */
  recovery?(id: string): Promise<RecoveryPreview | null>;
  /** The skills scanner's roster plus disabled copies. */
  skills(): Promise<SkillsReport>;
  /** Read one skill body on demand for the editor. */
  skill(name: string): Promise<SkillDetail>;
  /** Rename SKILL.md in either direction; never deletes the skill. */
  setSkillEnabled(name: string, enabled: boolean): Promise<MutationReply>;
  /** Save name, description and body; a name change also moves the directory. */
  updateSkill(name: string, request: SkillUpdateRequest): Promise<MutationReply>;
  /** Replace the directories the scanner walks; empty restores the default. */
  updateSkillRoots(request: SkillRootsUpdateRequest): Promise<SkillsReport>;
  /** Copy one local directory into the first configured skill root. */
  installSkill(request: SkillInstallRequest): Promise<MutationReply>;
  /** Create a new skill directory and SKILL.md in a configured root. */
  createSkill(request: SkillCreateRequest): Promise<MutationReply>;
  /** Delete one skill directory after the UI confirms. */
  deleteSkill(name: string): Promise<MutationReply>;
  /** Open SKILL.md or the skill directory in the desktop shell. */
  openSkill(name: string, request: SkillOpenRequest): Promise<SkillOpenReply>;
  /** Config.json MCP entries, disabled ones included. */
  mcpServers(): Promise<McpReport>;
  setMcpEnabled(name: string, enabled: boolean): Promise<MutationReply>;
  updateMcp(name: string, request: McpUpdateRequest): Promise<MutationReply>;
  installMcp(request: McpInstallRequest): Promise<MutationReply>;
  /** Scan other coding tools' user configs for importable MCP servers. */
  scanMcpImports(): Promise<McpImportScan>;
  /** Add selected servers from one import source to config.json. */
  importMcp(request: McpImportRequest): Promise<McpImportReply>;
  removeMcp(name: string): Promise<MutationReply>;
  /** Dial one server, initialize MCP and list its tools. */
  probeMcp(name: string): Promise<McpProbeReply>;
  /** Recent connection attempts, newest first. */
  mcpLog(limit?: number): Promise<McpLogReport>;
  /** Token presence for an HTTP server with an `oauth` section. */
  mcpOAuthStatus(name: string): Promise<McpOAuthStatus>;
  /** Start the browser OAuth flow in the server process. */
  startMcpOAuth(name: string): Promise<MutationReply>;
  /** Delete the stored OAuth token. */
  logoutMcpOAuth(name: string): Promise<McpOAuthStatus>;
  /** Bundles installed under the CLI-owned `<dataDir>/market`. */
  market(): Promise<MarketReport>;
  /** Search an operator-supplied index; the host has no built-in store. */
  searchMarket(request: MarketSearchRequest): Promise<MarketSearchReply>;
  /** Download, verify and install one bundle; never executes it. */
  installMarket(request: MarketInstallRequest): Promise<MarketMutationReply>;
  /** Remove one bundle; edited files make this fail instead of being deleted. */
  removeMarket(name: string): Promise<MarketMutationReply>;
  /** Put back a kept snapshot: the newest, or `snapshotId` when given. */
  rollbackMarket(name: string, snapshotId?: string): Promise<MarketMutationReply>;
  /**
   * Append one turn to a continuable child. Answers once the CLI process is
   * started, not when the model finishes; refresh the tree for progress.
   */
  promptSubagent(id: string, child: string, text: string): Promise<PromptReply>;
  /** Create one new child session; answers once its process is started. */
  spawnSubagent(
    id: string,
    request: SubagentSpawnRequest,
  ): Promise<SubagentSpawnAccepted>;
  /**
   * Start a fresh child with a settled child's original prompt, label, mode
   * and tools; the old child's log stays untouched.
   */
  retrySubagent(id: string, child: string): Promise<SubagentSpawnAccepted>;
  /** Ask a running child to stop at its next cancel poll. */
  interruptSubagent(id: string, child: string): Promise<PromptReply>;
  /** Start one roster team on a fresh board; the answer names the board. */
  dispatchTeam(team: string, maxParallel?: number): Promise<TeamDispatchReply>;
  /** Re-run a team into an existing board; completed tasks are skipped. */
  retryTeam(board: string, team: string, maxParallel?: number): Promise<TeamDispatchReply>;
  /** Enqueue one task on an existing board; unknown blockers are refused server-side. */
  enqueueTask(board: string, request: TeamEnqueueRequest): Promise<TeamTaskReply>;
  /** Retry one failed task on an existing board; a non-failed task is a 409. */
  retryTeamTask(board: string, id: string): Promise<TeamTaskReply>;
  /** Reopen one in-progress task on an old board; another state is a 409. */
  reopenTeamTask(board: string, id: string): Promise<TeamTaskReply>;
  /** Read the CLI-owned roster for the dispatch form; never writes it. */
  teamRoster(): Promise<TeamRoster>;
  /** Read one dispatch's background log, bounded by the server. */
  teamLog(board: string): Promise<TeamLog>;
  /** Stop a team this server started; a finished board is a 409. */
  stopTeam(board: string): Promise<TeamStopReply>;
  /** The isolation checkouts under this session's workspace. */
  worktrees(id: string): Promise<WorktreeReport>;
  /** Create, remove, merge or reclaim one worktree. */
  worktreeAction(id: string, action: WorktreeAction, name: string): Promise<WorktreeReport>;
  /** The pre-edit snapshots under this session's workspace. */
  checkpoints(id: string): Promise<CheckpointReport>;
  /** Restore one snapshot; `partial` means at least one path failed. */
  restoreCheckpoint(id: string, checkpointId: string): Promise<RestoreReply>;
  /** Discard one snapshot without touching the workspace files. */
  discardCheckpoint(id: string, checkpointId: string): Promise<CheckpointReport>;
  /** The capability packs this process offers. The prompt bodies are not published. */
  workbenches(): Promise<WorkbenchCatalog>;
  /** One agent definition, with its prompt body, for the settings editor. */
  workbench(slug: string): Promise<WorkbenchDetail>;
  /** Create one agent definition as WORKBENCH.md in the first configured root. */
  createWorkbench(draft: WorkbenchDraft): Promise<WorkbenchDetail>;
  /** Save fields and prompt of an existing definition. The slug cannot change. */
  updateWorkbench(slug: string, draft: WorkbenchDraft): Promise<WorkbenchDetail>;
  /** Delete a user definition. Compiled-in packs are refused. */
  deleteWorkbench(slug: string): Promise<MutationReply>;
  /** One mode's external plugin configuration (`plugins.json`). */
  workbenchPlugins?(slug: string): Promise<WorkbenchPluginsConfig>;
  /** Replace one mode's external plugin configuration after server validation. */
  saveWorkbenchPlugins?(slug: string, draft: WorkbenchPluginsDraft): Promise<WorkbenchPluginsConfig>;
  /** Every plugin this host can see: built-in modules, installed packages and UI panels. */
  plugins?(): Promise<PluginCatalog>;
  /** Rescan modes and plugins; the next turn rebuilds its capability surface. */
  reloadPlugins?(): Promise<PluginCatalog>;
  /** Inspect or install one local plugin package on the server machine. */
  importPlugin?(request: PluginImportRequest): Promise<PluginImportReply>;
  /** Toggle a process/market plugin in `config.json` `plugins.enabled`. */
  setPluginEnabled?(name: string, enabled: boolean, trustNativeUi?: boolean): Promise<MutationReply>;
  /** Call one tool on an installed process plugin for its own UI panel. */
  callPlugin?(
    name: string,
    tool: string,
    args: Record<string, unknown>,
  ): Promise<{ output: string; isError: boolean }>;
  /**
   * 读一边记忆。`scope` 必须明说，因为服务端缺省是 global：不传 project 的那一份
   * 永远不会出现，而空列表会被读者读成「什么都没记住」。
   */
  memory(scope: MemoryScope, workspace?: string): Promise<MemoryList>;
  /** 只读历史审查：current 加 corrected/forgotten/expired 历史。 */
  memoryHistory?(scope: MemoryScope, workspace?: string): Promise<MemoryReview>;
  /** 为什么召回：给定 query 时每条活记忆的名次、命中的词与原因。 */
  memoryExplain?(scope: MemoryScope, workspace: string, query: string): Promise<MemoryExplain>;
  /**
   * 工作区里 git 认得的一处改动，或一个文件的 unified diff。
   *
   * 两条答案共用一条路由（api.md §4.19），靠 `path` 分辨：不传是列表，传了是单文件。
   * 合在一个方法里而不是拆成两个，是因为拆开之后两个方法读的是同一条 URL，读者会
   * 以为服务端有两条路由，从而在只实现一条的假服务上写出一个假通过的测试。
   */
  diff(id: string, path?: string): Promise<GitChange[] | GitFileDiff>;
  /** 把一个文件恢复成 git 已提交的字节（api.md §4.21）。 */
  revertFile(id: string, path: string): Promise<GitRevert>;
  /** 追加一条记忆，返回它落盘时的样子（含分配到的 seq）。 */
  remember(scope: MemoryScope, text: string, workspace?: string): Promise<MemoryEntry>;
  /** 忘记一条记忆。服务端为它追加一行 forget，不是重写文件。 */
  forget(id: string): Promise<MemoryForgetRow>;
  /**
   * 预览或执行历史重复整理。`dryRun` 为真时只回答计划，一行都不写。
   *
   * Optional so a test fake written before this route existed still satisfies
   * the interface; the panel hides the control when it is absent.
   */
  compact?(scope: MemoryScope, workspace: string, dryRun: boolean): Promise<MemoryCompactReport>;
  /** Preview or execute the destructive purge of forgotten/expired rows. */
  purge?(scope: MemoryScope, workspace: string, dryRun: boolean): Promise<MemoryPurgeReport>;
  /**
   * Start a session. No Idempotency-Key: unlike a message or a switch, the
   * server does not require one here (api.md §4.3), and sending one would
   * promise a deduplication the route does not implement.
   */
  createSession(request: CreateSessionRequest): Promise<CreateSessionResponse>;
  /** Copy this session through `atSeq` into a new one; 0 cuts after the last turn. */
  forkSession?(id: string, atSeq?: number): Promise<CreateSessionResponse>;
  /** Change the pack a session runs under. A running turn refuses with 409. */
  switchWorkbench(id: string, workbench: string): Promise<SwitchWorkbenchResponse>;
  /**
   * Change the approval mode a session runs under. Only a mode this process
   * exposed at startup is accepted; the change applies from the next turn.
   * Optional so a fake written before this route existed still compiles.
   */
  setApprove?(id: string, approve: string): Promise<SetApproveResponse>;
  /**
   * Switch this session to a named permission preset: the sandbox and the
   * approval mode move together, and widening the sandbox needs `confirm`.
   * Optional for the same reason as `setApprove`.
   */
  setPermission?(
    id: string,
    preset: string,
    confirm?: boolean,
  ): Promise<SetPermissionResponse>;
  /** 当前计划：从会话日志折出的最新一次带可读列表的 todo_write（§4.35）。 */
  todos(id: string): Promise<Plan>;
  /** 工具活动：每条调用及日志记下的结局，按 seq 降序（§4.36）。 */
  activity(id: string, limit?: number): Promise<Activity>;
  /** The subagent tree of one session, joined with each child's timing. */

}

function trimTrailingSlash(baseUrl: string): string {
  return baseUrl.endsWith('/') ? baseUrl.slice(0, -1) : baseUrl;
}

/** A fresh key for a state-changing POST that must not append twice on retry. */
function newIdempotencyKey(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${String(Date.now())}-${Math.random().toString(36).slice(2)}`;
}

export class AgentClient implements AgentApi {
  readonly baseUrl: string;
  readonly token: string;
  readonly protocolVersion: number;
  private readonly fetchImpl: typeof fetch;
  private readonly onError: ((error: ApiError) => void) | undefined;

  constructor(options: ClientOptions) {
    this.baseUrl = trimTrailingSlash(options.baseUrl ?? '');
    this.token = options.token;
    this.protocolVersion = options.protocolVersion ?? Version;
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
    this.onError = options.onError;
  }

  private headers(extra: Record<string, string> = {}): Record<string, string> {
    return {
      Accept: 'application/json',
      [HeaderVersion]: String(this.protocolVersion),
      ...(this.token === '' ? {} : { Authorization: `Bearer ${this.token}` }),
      ...extra,
    };
  }

  private async request<T>(path: string, init: RequestInit = {}): Promise<T> {
    const response = await this.fetchImpl(`${this.baseUrl}${path}`, {
      ...init,
      headers: this.headers({
        ...(init.body === undefined ? {} : { 'Content-Type': 'application/json' }),
        ...((init.headers as Record<string, string> | undefined) ?? {}),
      }),
    });
    await this.ensureOk(response);
    return (await response.json()) as T;
  }

  private async ensureOk(response: Response): Promise<void> {
    if (!response.ok) {
      // The envelope is {"error":{"code","message","details"?}}; a proxy or a
      // crashed server may return something else, which must not crash the UI.
      let code = `http_${String(response.status)}`;
      let message = response.statusText === '' ? tx("dyn.8fdc4112a4") : response.statusText;
      let details: Record<string, unknown> | undefined;
      try {
        const body: unknown = await response.json();
        if (typeof body === 'object' && body !== null && 'error' in body) {
          const error = (body as { error?: unknown }).error;
          if (typeof error === 'object' && error !== null) {
            const e = error as { code?: unknown; message?: unknown; details?: unknown };
            if (typeof e.code === 'string') code = e.code;
            if (typeof e.message === 'string') message = e.message;
            if (typeof e.details === 'object' && e.details !== null) {
              details = e.details as Record<string, unknown>;
            }
          }
        }
      } catch {
        // Keep the synthetic code from the status line.
      }
      const error = new ApiError(code, message, response.status, details);
      this.onError?.(error);
      throw error;
    }

    const echoed = response.headers.get(HeaderVersion);
    if (echoed !== null && echoed !== String(this.protocolVersion)) {
      throw new ApiError(
        'protocol_mismatch',
        tx("dyn.af23430c34", { v1: echoed, v2: String(this.protocolVersion) }),
        response.status,
      );
    }
  }

  private async requestBlob(path: string, accept: string): Promise<Blob> {
    const response = await this.fetchImpl(`${this.baseUrl}${path}`, {
      cache: 'no-store',
      headers: this.headers({ Accept: accept }),
    });
    await this.ensureOk(response);
    return response.blob();
  }

  desktopState(): Promise<DesktopState> {
    return this.request<unknown>('/api/desktop/state').then(parseDesktopState);
  }

  desktopFrame(monitor?: number): Promise<Blob> {
    const query = monitor === undefined ? '' : `?monitor=${encodeURIComponent(String(monitor))}`;
    return this.requestBlob(`/api/desktop/frame${query}`, 'image/bmp');
  }

  listSessions(options: ListSessionsOptions = {}): Promise<SessionList> {
    const query = new URLSearchParams();
    if (options.cursor !== undefined && options.cursor !== '') query.set('cursor', options.cursor);
    if (options.limit !== undefined) query.set('limit', String(options.limit));
    const suffix = query.toString();
    return this.request<SessionList>(`/api/sessions${suffix === '' ? '' : `?${suffix}`}`);
  }

  getSession(id: string): Promise<SessionDetail> {
    return this.request<SessionDetail>(`/api/sessions/${encodeURIComponent(id)}`);
  }

  events(id: string, after: number, limit = 200, before?: number, filter?: EventsFilter): Promise<EventsPage> {
    const query = new URLSearchParams({ after: String(after), limit: String(limit) });
    if (before !== undefined) query.set('before', String(before));
    const q = filter?.q?.trim();
    if (q !== undefined && q !== '') query.set('q', q);
    const type = filter?.type?.trim();
    if (type !== undefined && type !== '') query.set('type', type);
    return this.request<EventsPage>(`/api/sessions/${encodeURIComponent(id)}/events?${query.toString()}`);
  }

  guard(id: string): Promise<SessionGuardReport> {
    return this.request<unknown>(`/api/sessions/${encodeURIComponent(id)}/guard`).then(
      parseGuardReport,
    );
  }

  downloadLog(id: string): Promise<Blob> {
    const response = this.fetchImpl(
      `${this.baseUrl}/api/sessions/${encodeURIComponent(id)}/log`,
      { headers: this.headers() },
    );
    return response.then(async (answer) => {
      if (!answer.ok) {
        throw new ApiError(
          `http_${String(answer.status)}`,
          answer.statusText === '' ? 'could not download the session log' : answer.statusText,
          answer.status,
        );
      }
      return new Blob([await answer.text()], { type: 'application/x-ndjson' });
    });
  }

  compactSession(id: string): Promise<{ sessionId: string; compacted: boolean }> {
    return this.request<{ sessionId: string; compacted: boolean }>(
      `/api/sessions/${encodeURIComponent(id)}/compact`,
      { method: 'POST', body: '{}' },
    );
  }

  postMessage(
    id: string,
    text: string,
    attachments: readonly OutgoingAttachment[] = [],
    plan = false,
    mode?: 'prompt' | 'queue' | 'steer',
  ): Promise<PostMessageResponse> {
    // The key makes a retry safe: the same key never appends a second message.
    // `attachments` is left out entirely when there are none: the field is
    // optional, and a message without files must stay byte-identical to what it
    // was before attachments existed (api/core/client.test.ts asserts that body). An
    // empty array would be a different request for no gain.
    // Same reasoning for `plan`: false is the old request byte for byte, so a
    // message sent without the toggle is indistinguishable from before the
    // field existed.
    const withFiles = attachments.length === 0 ? { text } : { text, attachments };
    const withPlan = plan ? { ...withFiles, plan } : withFiles;
    // The Web surface always uses the durable inbox path (`prompt` unless a
    // caller asks for `queue`/`steer`). Keeping the old direct-turn body for
    // legacy clients is the server's job; this client must not bypass inbox.
    const body = { ...withPlan, mode: mode ?? 'prompt' };
    return this.request<PostMessageResponse>(`/api/sessions/${encodeURIComponent(id)}/messages`, {
      method: 'POST',
      headers: { [IdempotencyKeyHeader]: newIdempotencyKey() },
      body: JSON.stringify(body),
    });
  }

  retryLastTurn(id: string): Promise<PostMessageResponse> {
    // No request body: the server reads the question, attachments and plan flag
    // from the log, so a caller cannot substitute a different prompt on retry.
    return this.request<PostMessageResponse>(`/api/sessions/${encodeURIComponent(id)}/retry`, {
      method: 'POST',
      headers: { [IdempotencyKeyHeader]: newIdempotencyKey() },
    });
  }

  cancel(id: string): Promise<CancelResponse> {
    // No body and no key: cancelling twice is the same request, and the answer
    // says whether a turn was open in the log at the time (§4.9).
    return this.request<CancelResponse>(`/api/sessions/${encodeURIComponent(id)}/cancel`, {
      method: 'POST',
    });
  }

  steer(id: string, text: string): Promise<SteerResponse> {
    // Durable next-step inbox row, not the legacy immediate `user/message`
    // route: a crash, pre-step rejection or queue dock operation must see the
    // same pending item the resident agent will claim.
    return this.postMessage(id, text, [], false, 'steer');
  }

  decide(
    id: string,
    approvalId: string,
    decision: ApprovalDecision,
    note?: string,
  ): Promise<ApprovalDecisionResponse> {
    const body = note === undefined || note.trim() === '' ? { decision } : { decision, note };
    return this.request<ApprovalDecisionResponse>(
      `/api/sessions/${encodeURIComponent(id)}/approvals/${encodeURIComponent(approvalId)}`,
      { method: 'POST', body: JSON.stringify(body) },
    );
  }

  holdApproval(id: string, approvalId: string): Promise<boolean> {
    return this.request<{ approvalId: string; held: boolean }>(
      `/api/sessions/${encodeURIComponent(id)}/approvals/${encodeURIComponent(approvalId)}`,
      { method: 'POST', body: JSON.stringify({ decision: 'hold' }) },
    ).then((reply) => reply.held !== false);
  }

  /**
   * Save an edited buffer into a session's workspace (§4.20).
   *
   * Deliberately not part of `AgentApi`: that interface is what a session view
   * needs, and every one of its fakes would have to grow a method none of them
   * call. The workbench has its own seam (`WorkbenchApi`), and this is behind
   * it.
   *
   * No `Idempotency-Key`: a save is not retried by the transport, and a retry
   * that did land twice would be caught by `expectedSha256` on the second
   * attempt — the digest of the bytes the buffer was built from no longer
   * matches the file, which is exactly the case that key protects against on
   * `postMessage`. The answer carries the new digest so the editor can keep
   * saving without reloading.
   */
  saveFile(
    id: string,
    path: string,
    text: string,
    expectedSha256?: string,
  ): Promise<{ path: string; bytes: number; sha256: string }> {
    const body =
      expectedSha256 === undefined || expectedSha256 === ''
        ? { path, text }
        : { path, text, expectedSha256 };
    return this.request(`/api/sessions/${encodeURIComponent(id)}/file`, {
      method: 'PUT',
      body: JSON.stringify(body),
    });
  }

  /**
   * The changes git knows about, or one file's unified diff (§4.19).
   *
   * One method for one route: `?path=` is the only difference between the two
   * answers, and the caller reads the shape it asked for.
   *
   * The list degrades to `[]` for a body it cannot read — an older server that
   * does not know this route answers 404, and a pane must be able to draw "no
   * changes" without a second code path. The single-file answer does *not*
   * degrade: an empty string is the honest answer for an unchanged file, so a
   * body without `text` is a failed read and has to be reported as one.
   */
  diff(id: string, path?: string): Promise<GitChange[] | GitFileDiff> {
    const query = path === undefined || path === '' ? '' : `?path=${encodeURIComponent(path)}`;
    const request = this.request<unknown>(`/api/sessions/${encodeURIComponent(id)}/diff${query}`);
    if (path === undefined || path === '') return request.then((value) => parseGitChanges(value));
    return request.then((value) => parseGitFileDiff(value, path));
  }

  /**
   * Put a file back to its committed bytes.
   *
   * No digest travels with it: the server reads the committed version itself,
   * so there is nothing for the caller to be stale about. That is also why a
   * revert is safe to repeat — the second one restores the same bytes.
   */
  revertFile(id: string, path: string): Promise<{ path: string; bytes: number; sha256: string }> {
    return this.request(`/api/sessions/${encodeURIComponent(id)}/revert`, {
      method: 'POST',
      body: JSON.stringify({ path }),
    });
  }

  capabilities(): Promise<CapabilityReport> {
    // Decoded through parseReport rather than cast: this endpoint is newer than
    // the frozen protocol module, so an older or partial server must degrade to
    // empty groups instead of handing the panel `undefined`.
    return this.request<unknown>('/api/capabilities').then(parseReport);
  }

  /**
   * The same endpoint, still undecoded. `CapabilityReport` only names the six
   * configured groups; tools / routes / events exist in the snapshot but not in
   * that type. Callers that must draw all nine read this instead.
   */
  capabilitySnapshot(): Promise<unknown> {
    return this.request<unknown>('/api/capabilities');
  }

  providers(): Promise<ProviderReport> {
    // Same reason as `capabilities`: the route is newer than the frozen
    // protocol, and `available:false` is a fact the pane renders, not an error.
    return this.request<unknown>('/api/providers').then(parseProviders);
  }

  /** Operator-defined platforms. The answer never contains a key. */
  customProviders(): Promise<CustomProvidersReply> {
    return this.request<unknown>('/api/providers/custom').then(parseCustomProviders);
  }

  /** Create or update one custom platform; the `id` is the stable key. */
  saveCustomProvider(request: CustomProviderRequest): Promise<CustomProvidersReply> {
    return this.request<unknown>('/api/providers/custom', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then(parseCustomProviders);
  }

  /** Delete a custom platform and its stored credential. */
  deleteCustomProvider(id: string): Promise<CustomProvidersReply> {
    return this.request<unknown>(`/api/providers/custom/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    }).then(parseCustomProviders);
  }

  doctor(): Promise<DoctorReport> {
    // The doctor runs on demand and may take a second; the panel owns the
    // loading state. A 501 from a server embedded without a CLI is an error
    // here because there is no report to degrade to.
    return this.request<unknown>('/api/doctor').then(parseDoctorReport);
  }

  indexStats(): Promise<IndexReport> {
    return this.request<unknown>('/api/index').then(parseIndexReport);
  }

  rebuildIndex(): Promise<IndexReport> {
    // No body: the action is the route, and the server requires an Origin but
    // not a payload. The panel owns the busy state; a rebuild can take seconds
    // on a large data directory.
    return this.request<unknown>('/api/index/rebuild', { method: 'POST' }).then(parseIndexReport);
  }

  providerCatalog(provider: string, account: string): Promise<ProviderCatalog> {
    const query = new URLSearchParams();
    if (provider.trim() !== '') query.set('provider', provider.trim());
    if (account.trim() !== '') query.set('account', account.trim());
    const suffix = query.toString() === '' ? '' : `?${query.toString()}`;
    return this.request<unknown>(`/api/providers/catalog${suffix}`).then(parseCatalog);
  }

  providerCatalogDraft(request: ProviderCatalogDraftRequest): Promise<ProviderCatalog> {
    return this.request<unknown>('/api/providers/catalog/draft', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then(parseCatalog);
  }

  saveProviderDefaults(request: ProviderDefaultsRequest): Promise<ProviderDefaultsReply> {
    return this.request<unknown>('/api/providers/defaults', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then(parseProviderDefaults);
  }

  selectModel(model: string): Promise<ModelSwitchReply> {
    return this.request<unknown>('/api/providers/model', {
      method: 'POST',
      body: JSON.stringify({ model }),
    }).then(parseModelSwitch);
  }

  currentModel(): Promise<CurrentModelReply> {
    return this.request<unknown>('/api/providers/model').then(parseCurrentModel);
  }

  /** Set the reasoning level for the next turn; empty restores the default. */
  setProviderEffort(effort: string): Promise<ProviderEffortReply> {
    return this.request<unknown>('/api/providers/effort', {
      method: 'POST',
      body: JSON.stringify({ effort }),
    }).then(parseProviderEffort);
  }

  // The workspace chooser. The POST opens a native dialog on the machine that
  // serves this page and answers at once; the GET is polled until the person
  // answers. Polling lives in api/workspace/pick.ts, not in a component.
  beginWorkspacePick(start: string): Promise<WorkspacePickStart> {
    return this.request<unknown>('/api/workspaces/pick', {
      method: 'POST',
      body: JSON.stringify({ start }),
    }).then(parsePickStart);
  }

  workspacePickStatus(id: string): Promise<WorkspacePickStatus> {
    return this.request<unknown>(`/api/workspaces/pick/${encodeURIComponent(id)}`).then(
      parsePickStatus,
    );
  }

  selectProvider(provider: string, model: string, account: string): Promise<ProviderMutation> {
    return this.request<unknown>('/api/providers/select', {
      method: 'POST',
      body: JSON.stringify({ provider, model, account }),
    }).then(parseProviderMutation);
  }

  setProviderKey(
    provider: string,
    key: string,
    model: string,
    account: string,
  ): Promise<ProviderMutation> {
    return this.request<unknown>('/api/providers/key', {
      method: 'POST',
      body: JSON.stringify({ provider, key, model, account }),
    }).then(parseProviderMutation);
  }

  startProviderOAuth(provider: string, account: string): Promise<ProviderOAuthStart> {
    return this.request<unknown>('/api/providers/oauth', {
      method: 'POST',
      body: JSON.stringify({ provider, account }),
    }).then(parseProviderOAuthStart);
  }

  providerOAuthStatus(id: string): Promise<ProviderOAuthStatus> {
    return this.request<unknown>(`/api/providers/oauth/${encodeURIComponent(id)}`).then(
      parseProviderOAuthStatus,
    );
  }

  probeProvider(provider: string, model: string, account: string): Promise<ProviderProbe> {
    return this.request<unknown>('/api/providers/probe', {
      method: 'POST',
      body: JSON.stringify({ provider, model, account }),
    }).then(parseProviderProbe);
  }

  /** First-run wizard readiness snapshot; a 404 here degrades to no wizard. */
  wizardState(): Promise<WizardState> {
    return this.request<unknown>('/api/wizard/state').then(parseWizardState);
  }

  /** Validate a candidate workspace folder exists and is writable. */
  wizardCheckWorkspace(path: string): Promise<WizardWorkspaceCheck> {
    return this.request<unknown>('/api/wizard/workspace', {
      method: 'POST',
      body: JSON.stringify({ path }),
    }).then(parseWizardWorkspaceCheck);
  }

  /** One minimal real smoke request through the existing probe seam. */
  wizardSmoke(): Promise<WizardSmoke> {
    return this.request<unknown>('/api/wizard/smoke', { method: 'POST' }).then(parseWizardSmoke);
  }

  teams(): Promise<TeamBoardReport> {
    // Same reason as `capabilities`: newer than the protocol module, so the
    // answer is parsed defensively. A raise here would read as "the routes are
    // broken" when the truth is "nothing has run a team yet".
    return this.request<unknown>('/api/teams').then(parseBoards);
  }

  getGoal(id: string): Promise<Goal | null> {
    // `null` is the sentence "this session pursues no goal", which is a fact
    // about an empty log, not a fault to report. Parsed for the same reason as
    // `capabilities`: the route is newer than the frozen protocol module.
    return this.request<unknown>(`/api/sessions/${encodeURIComponent(id)}/goal`).then(parseGoal);
  }

  /**
   * Record a new goal at the end of this session's log.
   *
   * This does not start a turn. The server writes `goal/created`; the next
   * turn still has to be asked for. The UI must not label this "run".
   */
  startGoal(id: string, text: string, maxRounds: number): Promise<Goal | null> {
    return this.request<unknown>(`/api/sessions/${encodeURIComponent(id)}/goal`, {
      method: 'POST',
      body: JSON.stringify({ text, maxRounds }),
    }).then(parseGoal);
  }

  /** Record that the active goal stopped, with the operator's reason. */
  endGoal(
    id: string,
    reason: 'complete' | 'blocked' | 'cancelled',
    note?: string,
  ): Promise<Goal | null> {
    return this.request<unknown>(`/api/sessions/${encodeURIComponent(id)}/goal/end`, {
      method: 'POST',
      body: JSON.stringify(note === undefined ? { reason } : { reason, note }),
    }).then(parseGoal);
  }

  inbox(id: string): Promise<InboxReport> {
    // Parsed, not asserted: the route is newer than the frozen protocol module.
    // A malformed body reads as an empty queue, never as a broken panel.
    return this.request<unknown>(`/api/sessions/${encodeURIComponent(id)}/inbox`).then(parseInbox);
  }

  cancelInbox(id: string, messageId: string): Promise<InboxCancelReply> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/inbox/cancel`,
      {
        method: 'POST',
        body: JSON.stringify({ id: messageId }),
      },
    ).then(parseInboxCancel);
  }

  moveInbox(
    id: string,
    messageId: string,
    toIndex: number,
    toQueue?: InboxQueue,
  ): Promise<InboxMoveReply> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/inbox/move`,
      {
        method: 'POST',
        body: JSON.stringify(
          toQueue === undefined
            ? { id: messageId, toIndex }
            : { id: messageId, toIndex, toQueue },
        ),
      },
    ).then(parseInboxMove);
  }

  pauseInbox(id: string, paused: boolean): Promise<InboxPauseReply> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/inbox/pause`,
      {
        method: 'POST',
        body: JSON.stringify({ paused }),
      },
    ).then(parseInboxPause);
  }

  editInbox(id: string, messageId: string, text: string): Promise<InboxEditReply> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/inbox/edit`,
      {
        method: 'POST',
        body: JSON.stringify({ id: messageId, text }),
      },
    ).then(parseInboxSeq) as Promise<InboxEditReply>;
  }

  steerInbox(id: string, messageId: string): Promise<InboxSteerReply> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/inbox/steer`,
      {
        method: 'POST',
        body: JSON.stringify({ id: messageId }),
      },
    ).then(parseInboxSeq) as Promise<InboxSteerReply>;
  }

  presents(): Promise<PresentReport> {
    // Same reason as `teams`: newer than the frozen protocol module, so the
    // answer is parsed defensively. Raising here would read as "the route is
    // broken" when the truth is "nothing has been presented yet".
    return this.request<unknown>('/api/presents').then(parsePresentReport);
  }

  schedules(): Promise<ScheduleReport> {
    // Same reason as `teams` and `presents`: the route is newer than the frozen
    // protocol module, so the answer is parsed defensively. Raising here would
    // read as "the route is broken" when the truth is "nothing is scheduled".
    return this.request<unknown>('/api/schedules').then(parseSchedules);
  }

  /** Add one task; the answer is the whole registry, already re-read. */
  addSchedule(input: {
    rule: string;
    prompt: string;
    target?: string;
    startMs?: number;
  }): Promise<ScheduleReport> {
    return this.request<unknown>('/api/schedules', {
      method: 'POST',
      body: JSON.stringify(input),
    }).then(parseSchedules);
  }

  /** Remove one task; the answer is the whole registry after the remove. */
  updateSchedule(
    id: string,
    input: {
      rule?: string;
      prompt?: string;
      startMs?: number;
      paused?: boolean;
    },
  ): Promise<ScheduleReport> {
    return this.request<unknown>(`/api/schedules/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(input),
    }).then(parseSchedules);
  }

  /** Queue one manual delivery for the next tick. */
  runSchedule(id: string): Promise<ScheduleReport> {
    return this.request<unknown>(
      `/api/schedules/${encodeURIComponent(id)}/run`,
      { method: 'POST' },
    ).then(parseSchedules);
  }

  removeSchedule(id: string): Promise<ScheduleReport> {
    return this.request<unknown>(`/api/schedules/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    }).then(parseSchedules);
  }

  searchWorkspace(id: string, query: string, limit = 200): Promise<WorkspaceSearch> {
    // 解析而不是断言：这条路由比冻结的 protocol 模块新，一次降级只该少画几行，
    // 不该让整块面板拿到 undefined。200 是服务端的缺省与上限（api.md §4.22）。
    const params = new URLSearchParams({ q: query, limit: String(limit) });
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/search?${params.toString()}`,
    ).then(parseWorkspaceSearch);
  }

  searchAll(query: string, limit?: number): Promise<SearchReport> {
    // SearchReport 是冻结协议里现成的类型，但仍经 request 统一检查协议版本和错误信封。
    // q 必须在这里就写进 URL：空 q 是 400，不该由网络层把一次正常输入变成故障。
    const params = new URLSearchParams({ q: query });
    if (limit !== undefined) params.set('limit', String(limit));
    return this.request<SearchReport>(`/api/search?${params.toString()}`);
  }

  subagents(id: string): Promise<SubagentTree> {
    // Parsed, not cast: the route is newer than the frozen protocol module, so
    // a server that does not know it answers 404 and this degrades to an empty
    // tree instead of leaving the panel with `undefined`.
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/subagents`,
    ).then(parseTree);
  }

  delivery(id: string): Promise<DeliveryReport> {
    // Same reason as `subagents`: the route is newer than the frozen protocol
    // module, so a 404 or a cache replaced mid-read degrades to "not recorded"
    // rather than taking the session screen with it.
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/delivery`,
    ).then(parseDelivery);
  }

  skills(): Promise<SkillsReport> {
    return this.request<unknown>('/api/skills').then(parseSkills);
  }

  skill(name: string): Promise<SkillDetail> {
    return this.request<unknown>(`/api/skills/${encodeURIComponent(name)}`).then((value) => {
      const detail = parseSkillDetail(value);
      if (detail === null) {
        throw new ApiError('bad_skill_detail', '服务端没有返回可编辑的技能内容', 200);
      }
      return detail;
    });
  }

  updateSkillRoots(request: SkillRootsUpdateRequest): Promise<SkillsReport> {
    return this.request<unknown>('/api/skills', {
      method: 'PUT',
      body: JSON.stringify(request),
    }).then(parseSkills);
  }

  setSkillEnabled(name: string, enabled: boolean): Promise<MutationReply> {
    return this.request<unknown>(
      `/api/skills/${encodeURIComponent(name)}/${enabled ? 'enable' : 'disable'}`,
      { method: 'POST' },
    ).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_skill_reply', '服务端没有确认技能状态已改变', 200);
      }
      return reply;
    });
  }

  updateSkill(name: string, request: SkillUpdateRequest): Promise<MutationReply> {
    return this.request<unknown>(`/api/skills/${encodeURIComponent(name)}`, {
      method: 'PUT',
      body: JSON.stringify(request),
    }).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_skill_update', '服务端没有确认技能说明已保存', 200);
      }
      return reply;
    });
  }

  installSkill(request: SkillInstallRequest): Promise<MutationReply> {
    return this.request<unknown>('/api/skills/install', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_skill_install', '服务端没有确认技能已安装', 201);
      }
      return reply;
    });
  }

  createSkill(request: SkillCreateRequest): Promise<MutationReply> {
    return this.request<unknown>('/api/skills', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_skill_create', '服务端没有确认技能已创建', 201);
      }
      return reply;
    });
  }

  deleteSkill(name: string): Promise<MutationReply> {
    return this.request<unknown>(`/api/skills/${encodeURIComponent(name)}`, {
      method: 'DELETE',
    }).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_skill_delete', '服务端没有确认技能已删除', 200);
      }
      return reply;
    });
  }

  openSkill(name: string, request: SkillOpenRequest): Promise<SkillOpenReply> {
    return this.request<unknown>(`/api/skills/${encodeURIComponent(name)}/open`, {
      method: 'POST',
      body: JSON.stringify(request),
    }).then((value) => {
      if (typeof value !== 'object' || value === null) {
        throw new ApiError('bad_skill_open', '服务端没有返回打开结果', 200);
      }
      const row = value as Record<string, unknown>;
      return {
        name: typeof row.name === 'string' ? row.name : name,
        target: typeof row.target === 'string' ? row.target : request.target,
        path: typeof row.path === 'string' ? row.path : '',
        opened: row.opened === true,
        message: typeof row.message === 'string' ? row.message : '',
      };
    });
  }

  mcpServers(): Promise<McpReport> {
    return this.request<unknown>('/api/mcp').then(parseMcp);
  }

  setMcpEnabled(name: string, enabled: boolean): Promise<MutationReply> {
    return this.request<unknown>(
      `/api/mcp/${encodeURIComponent(name)}/${enabled ? 'enable' : 'disable'}`,
      { method: 'POST' },
    ).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_mcp_reply', '服务端没有确认 MCP 状态已改变', 200);
      }
      return reply;
    });
  }

  updateMcp(name: string, request: McpUpdateRequest): Promise<MutationReply> {
    return this.request<unknown>(`/api/mcp/${encodeURIComponent(name)}`, {
      method: 'PUT',
      body: JSON.stringify(request),
    }).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_mcp_update', '服务端没有确认 MCP 配置已保存', 200);
      }
      return reply;
    });
  }

  installMcp(request: McpInstallRequest): Promise<MutationReply> {
    return this.request<unknown>('/api/mcp/install', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_mcp_install', '服务端没有确认 MCP 条目已写入', 201);
      }
      return reply;
    });
  }

  scanMcpImports(): Promise<McpImportScan> {
    return this.request<unknown>('/api/mcp/import').then(parseMcpImportScan);
  }

  importMcp(request: McpImportRequest): Promise<McpImportReply> {
    return this.request<unknown>('/api/mcp/import', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then((value) => {
      const reply = parseMcpImportReply(value);
      if (reply === null) {
        throw new ApiError('bad_mcp_import', '服务端没有返回导入结果', 201);
      }
      return reply;
    });
  }

  removeMcp(name: string): Promise<MutationReply> {
    return this.request<unknown>(
      `/api/mcp/${encodeURIComponent(name)}/remove`,
      { method: 'POST' },
    ).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_mcp_remove', '服务端没有确认条目已删除', 200);
      }
      return reply;
    });
  }

  probeMcp(name: string): Promise<McpProbeReply> {
    return this.request<unknown>(`/api/mcp/${encodeURIComponent(name)}/probe`, {
      method: 'POST',
    }).then((value) => {
      const reply = parseMcpProbe(value);
      if (reply === null) {
        throw new ApiError('bad_mcp_probe', '服务端没有返回探测结果', 200);
      }
      return reply;
    });
  }

  mcpLog(limit?: number): Promise<McpLogReport> {
    const query = limit === undefined ? '' : `?limit=${encodeURIComponent(String(limit))}`;
    return this.request<unknown>(`/api/mcp/log${query}`).then((value) => {
      const report = parseMcpLog(value);
      if (report === null) {
        throw new ApiError('bad_mcp_log', '服务端没有返回 MCP 连接日志', 200);
      }
      return report;
    });
  }

  mcpOAuthStatus(name: string): Promise<McpOAuthStatus> {
    return this.request<unknown>(`/api/mcp/${encodeURIComponent(name)}/oauth`).then((value) => {
      const status = parseMcpOAuth(value);
      if (status === null) {
        throw new ApiError('bad_mcp_oauth', '服务端没有返回 OAuth 状态', 200);
      }
      return status;
    });
  }

  startMcpOAuth(name: string): Promise<MutationReply> {
    return this.request<unknown>(`/api/mcp/${encodeURIComponent(name)}/oauth/login`, {
      method: 'POST',
    }).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_mcp_oauth_login', '服务端没有确认登录已启动', 202);
      }
      return reply;
    });
  }

  logoutMcpOAuth(name: string): Promise<McpOAuthStatus> {
    return this.request<unknown>(`/api/mcp/${encodeURIComponent(name)}/oauth/logout`, {
      method: 'POST',
    }).then((value) => {
      const status = parseMcpOAuth(value);
      if (status === null) {
        throw new ApiError('bad_mcp_oauth_logout', '服务端没有返回退出结果', 200);
      }
      return status;
    });
  }

  market(): Promise<MarketReport> {
    return this.request<unknown>('/api/market').then(parseMarket);
  }

  searchMarket(request: MarketSearchRequest): Promise<MarketSearchReply> {
    return this.request<unknown>('/api/market/search', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then(parseMarketSearch);
  }

  installMarket(request: MarketInstallRequest): Promise<MarketMutationReply> {
    return this.request<unknown>('/api/market/install', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then((value) => {
      const reply = parseMarketMutation(value);
      if (reply === null) {
        throw new ApiError('bad_market_install', '服务端没有确认插件已安装', 201);
      }
      return reply;
    });
  }

  removeMarket(name: string): Promise<MarketMutationReply> {
    return this.request<unknown>('/api/market/remove', {
      method: 'POST',
      body: JSON.stringify({ name }),
    }).then((value) => {
      const reply = parseMarketMutation(value);
      if (reply === null) {
        throw new ApiError('bad_market_remove', '服务端没有确认插件已卸载', 200);
      }
      return reply;
    });
  }

  rollbackMarket(name: string, snapshotId?: string): Promise<MarketMutationReply> {
    const body: { name: string; snapshotId?: string } = { name };
    if (snapshotId !== undefined && snapshotId !== '') body.snapshotId = snapshotId;
    return this.request<unknown>('/api/market/rollback', {
      method: 'POST',
      body: JSON.stringify(body),
    }).then((value) => {
      const reply = parseMarketMutation(value);
      if (reply === null) {
        throw new ApiError('bad_market_rollback', '服务端没有确认插件已回滚', 200);
      }
      return reply;
    });
  }

  publishPr(id: string, request: PublishRequest): Promise<PublishAccepted> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/pr/publish`,
      { method: 'POST', body: JSON.stringify(request) },
    ).then((value) => {
      const reply = parsePublishAccepted(value);
      if (reply === null) {
        throw new ApiError('bad_pr_publish', '服务端没有确认发布进程已启动', 202);
      }
      return reply;
    });
  }

  ciStatus(id: string, query: CiStatusQuery = {}): Promise<CiStatus> {
    const params: string[] = [];
    if (query.repo !== undefined && query.repo.trim() !== '') {
      params.push(`repo=${encodeURIComponent(query.repo.trim())}`);
    }
    if (query.ref !== undefined && query.ref.trim() !== '') {
      params.push(`ref=${encodeURIComponent(query.ref.trim())}`);
    }
    if (query.pr !== undefined && query.pr > 0) {
      params.push(`pr=${String(query.pr)}`);
    }
    const suffix = params.length === 0 ? '' : `?${params.join('&')}`;
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/ci${suffix}`,
    ).then((value) => {
      const status = parseCiStatus(value);
      if (status === null) {
        throw new ApiError('bad_ci_status', '服务端没有返回 CI 状态', 200);
      }
      return status;
    });
  }

  rerunCi(id: string, request: CiRerunRequest): Promise<CiRerunAccepted> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/ci/rerun`,
      { method: 'POST', body: JSON.stringify(request) },
    ).then((value) => {
      const reply = parseCiRerunAccepted(value);
      if (reply === null) {
        throw new ApiError('bad_ci_rerun', '服务端没有确认已请求重跑', 202);
      }
      return reply;
    });
  }

  ciAction(
    id: string,
    action: 'review' | 'comment' | 'merge',
    request: CiReviewRequest | CiCommentRequest | CiMergeRequest,
  ): Promise<CiActionReceipt> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/ci/${action}`,
      { method: 'POST', body: JSON.stringify(request) },
    ).then((value) => {
      const receipt = parseCiActionReceipt(value);
      if (receipt === null) {
        throw new ApiError(`bad_ci_${action}`, '服务端没有返回 PR 写操作回执', 200);
      }
      return receipt;
    });
  }

  reviewCi(id: string, request: CiReviewRequest): Promise<CiActionReceipt> {
    return this.ciAction(id, 'review', request);
  }

  commentCi(id: string, request: CiCommentRequest): Promise<CiActionReceipt> {
    return this.ciAction(id, 'comment', request);
  }

  mergeCi(id: string, request: CiMergeRequest): Promise<CiActionReceipt> {
    return this.ciAction(id, 'merge', request);
  }

  githubCredential(): Promise<GithubCredentialStatus> {
    return this.request<unknown>('/api/github/credential').then(parseGithubCredential);
  }

  saveGithubCredential(token: string): Promise<GithubCredentialStatus> {
    return this.request<unknown>('/api/github/credential', {
      method: 'POST',
      body: JSON.stringify({ token }),
    }).then(parseGithubCredential);
  }

  removeGithubCredential(): Promise<GithubCredentialStatus> {
    return this.request<unknown>('/api/github/credential', {
      method: 'DELETE',
    }).then(parseGithubCredential);
  }

  usage(id: string): Promise<SessionUsage> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/usage`,
    ).then((value) => {
      const usage = parseUsage(value);
      if (usage === null) {
        throw new ApiError('bad_usage_report', '用量回执里没有会话标识', 200);
      }
      return usage;
    });
  }

  recovery(id: string): Promise<RecoveryPreview | null> {
    // Parsed, not asserted: the route is newer than the frozen protocol module,
    // and a body this build cannot read must leave the banner as it was rather
    // than look like a broken session.
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/recovery`,
    ).then(parseRecovery);
  }

  usageOverview(limit?: number): Promise<UsageOverview | null> {
    // Parsed, not asserted: a body this build cannot read becomes `null` and
    // the section says so rather than painting zeroes.
    const query = limit === undefined ? '' : `?${new URLSearchParams({ limit: String(limit) }).toString()}`;
    return this.request<unknown>(`/api/usage${query}`).then(parseUsageOverview);
  }

  spawnSubagent(
    id: string,
    request: SubagentSpawnRequest,
  ): Promise<SubagentSpawnAccepted> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/subagents`,
      { method: 'POST', body: JSON.stringify(request) },
    ).then((value) => {
      const reply = parseSpawnAccepted(value);
      if (reply === null) {
        throw new ApiError('bad_spawn_reply', '服务端没有确认子代理进程已启动', 202);
      }
      return reply;
    });
  }

  retrySubagent(id: string, child: string): Promise<SubagentSpawnAccepted> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/subagents/${encodeURIComponent(child)}/retry`,
      { method: 'POST' },
    ).then((value) => {
      const reply = parseSpawnAccepted(value);
      if (reply === null) {
        throw new ApiError('bad_retry_reply', '服务端没有确认重试子代理已启动', 202);
      }
      return reply;
    });
  }

  promptSubagent(id: string, child: string, text: string): Promise<PromptReply> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/subagents/${encodeURIComponent(child)}/prompt`,
      { method: 'POST', body: JSON.stringify({ text }) },
    ).then((value) => {
      const reply = parsePromptReply(child, value);
      if (!reply.accepted) {
        throw new ApiError('bad_prompt_reply', '服务端没有确认这一轮已被接受', 202);
      }
      return reply;
    });
  }

  interruptSubagent(id: string, child: string): Promise<PromptReply> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/subagents/${encodeURIComponent(child)}/interrupt`,
      { method: 'POST' },
    ).then((value) => {
      const reply = parseInterruptReply(child, value);
      if (!reply.accepted) {
        throw new ApiError('bad_interrupt_reply', '服务端没有确认取消标记已写入', 200);
      }
      return reply;
    });
  }

  dispatchTeam(team: string, maxParallel?: number): Promise<TeamDispatchReply> {
    return this.request<unknown>('/api/teams', {
      method: 'POST',
      body: JSON.stringify(
        maxParallel === undefined ? { team } : { team, maxParallel },
      ),
    }).then((value) => {
      const reply = parseTeamDispatch(value);
      if (reply === null) {
        // The server accepted with a body the browser cannot read. Saying so is
        // better than naming a board that was not in the answer.
        throw new ApiError('bad_team_dispatch', '派工回执里没有板名', 202);
      }
      return reply;
    });
  }

  retryTeam(board: string, team: string, maxParallel?: number): Promise<TeamDispatchReply> {
    return this.request<unknown>(
      `/api/teams/${encodeURIComponent(board)}/retry`,
      {
        method: 'POST',
        body: JSON.stringify(
          maxParallel === undefined ? { team } : { team, maxParallel },
        ),
      },
    ).then((value) => {
      const reply = parseTeamDispatch(value);
      if (reply === null) {
        throw new ApiError('bad_team_retry', '重试回执里没有板名', 202);
      }
      return reply;
    });
  }

  teamRoster(): Promise<TeamRoster> {
    return this.request<unknown>('/api/teams/roster').then(parseTeamRoster);
  }

  teamLog(board: string): Promise<TeamLog> {
    return this.request<unknown>(
      `/api/teams/${encodeURIComponent(board)}/log`,
    ).then((value) => parseTeamLog(board, value));
  }

  stopTeam(board: string): Promise<TeamStopReply> {
    return this.request<unknown>(
      `/api/teams/${encodeURIComponent(board)}/stop`,
      { method: 'POST' },
    ).then((value) => {
      const reply = parseTeamStop(board, value);
      if (!reply.requested) {
        throw new ApiError('bad_team_stop', '服务端没有确认收到了停止请求', 200);
      }
      return reply;
    });
  }

  enqueueTask(board: string, request: TeamEnqueueRequest): Promise<TeamTaskReply> {
    return this.request<unknown>(
      `/api/teams/${encodeURIComponent(board)}/tasks`,
      { method: 'POST', body: JSON.stringify(request) },
    ).then((value) => parseTeamTaskReply(board, value));
  }

  retryTeamTask(board: string, id: string): Promise<TeamTaskReply> {
    return this.request<unknown>(
      `/api/teams/${encodeURIComponent(board)}/tasks/${encodeURIComponent(id)}/retry`,
      { method: 'POST' },
    ).then((value) => parseTeamTaskReply(board, value));
  }

  reopenTeamTask(board: string, id: string): Promise<TeamTaskReply> {
    return this.request<unknown>(
      `/api/teams/${encodeURIComponent(board)}/tasks/${encodeURIComponent(id)}/reopen`,
      { method: 'POST' },
    ).then((value) => parseTeamTaskReply(board, value));
  }

  worktrees(id: string): Promise<WorktreeReport> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/worktrees`,
    ).then(parseWorktrees);
  }

  worktreeAction(id: string, action: WorktreeAction, name: string): Promise<WorktreeReport> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/worktrees`,
      {
        method: 'POST',
        body: JSON.stringify({ action, name }),
      },
    ).then(parseWorktrees);
  }

  checkpoints(id: string): Promise<CheckpointReport> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/checkpoints`,
    ).then(parseCheckpoints);
  }

  restoreCheckpoint(id: string, checkpointId: string): Promise<RestoreReply> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/checkpoints/${encodeURIComponent(checkpointId)}/restore`,
      { method: 'POST', body: '{}' },
    ).then(parseRestoreReply);
  }

  discardCheckpoint(id: string, checkpointId: string): Promise<CheckpointReport> {
    return this.request<unknown>(
      `/api/sessions/${encodeURIComponent(id)}/checkpoints/${encodeURIComponent(checkpointId)}`,
      { method: 'DELETE' },
    ).then(parseCheckpoints);
  }

  workbenches(): Promise<WorkbenchCatalog> {
    return this.request<WorkbenchCatalog>('/api/workbenches');
  }

  workbench(slug: string): Promise<WorkbenchDetail> {
    return this.request<WorkbenchDetail>(
      `/api/workbenches/${encodeURIComponent(slug)}`,
    );
  }

  createWorkbench(draft: WorkbenchDraft): Promise<WorkbenchDetail> {
    return this.request<WorkbenchDetail>('/api/workbenches', {
      method: 'POST',
      body: JSON.stringify(draft),
    });
  }

  updateWorkbench(slug: string, draft: WorkbenchDraft): Promise<WorkbenchDetail> {
    return this.request<WorkbenchDetail>(
      `/api/workbenches/${encodeURIComponent(slug)}`,
      { method: 'PUT', body: JSON.stringify(draft) },
    );
  }

  deleteWorkbench(slug: string): Promise<MutationReply> {
    return this.request<unknown>(
      `/api/workbenches/${encodeURIComponent(slug)}`,
      { method: 'DELETE' },
    ).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_workbench_delete', '服务端没有确认智能体定义已删除', 200);
      }
      return reply;
    });
  }

  workbenchPlugins(slug: string): Promise<WorkbenchPluginsConfig> {
    return this.request<WorkbenchPluginsConfig>(
      `/api/workbenches/${encodeURIComponent(slug)}/plugins`,
    );
  }

  saveWorkbenchPlugins(slug: string, draft: WorkbenchPluginsDraft): Promise<WorkbenchPluginsConfig> {
    return this.request<WorkbenchPluginsConfig>(
      `/api/workbenches/${encodeURIComponent(slug)}/plugins`,
      { method: 'PUT', body: JSON.stringify(draft) },
    );
  }

  plugins(): Promise<PluginCatalog> {
    return this.request<PluginCatalog>('/api/plugins');
  }

  reloadPlugins(): Promise<PluginCatalog> {
    return this.request<PluginCatalog>('/api/plugins/reload', {
      method: 'POST',
      body: JSON.stringify({}),
    });
  }

  importPlugin(request: PluginImportRequest): Promise<PluginImportReply> {
    return this.request<unknown>('/api/plugins/import', {
      method: 'POST',
      body: JSON.stringify(request),
    }).then(parsePluginImportReply);
  }

  setPluginEnabled(name: string, enabled: boolean, trustNativeUi = false): Promise<MutationReply> {
    return this.request<unknown>(
      `/api/plugins/${encodeURIComponent(name)}/${enabled ? 'enable' : 'disable'}`,
      trustNativeUi
        ? { method: 'POST', body: JSON.stringify({ trustNativeUi: true }) }
        : { method: 'POST' },
    ).then((value) => {
      const reply = parseMutation(value);
      if (reply === null) {
        throw new ApiError('bad_plugin_reply', '服务端没有确认插件状态已改变', 200);
      }
      return reply;
    });
  }

  callPlugin(
    name: string,
    tool: string,
    args: Record<string, unknown>,
  ): Promise<{ output: string; isError: boolean }> {
    return this.request<unknown>(`/api/plugins/${encodeURIComponent(name)}/call`, {
      method: 'POST',
      body: JSON.stringify({ tool, arguments: args }),
    }).then((value) => {
      const record = typeof value === 'object' && value !== null
        ? (value as Record<string, unknown>)
        : null;
      if (record === null || typeof record.output !== 'string') {
        throw new ApiError('bad_plugin_call_reply', '插件返回了无法识别的结果', 200);
      }
      return { output: record.output, isError: record.isError === true };
    });
  }

  /**
   * Forward an authenticated request to a plugin's own HTTP route namespace
   * (`/api/plugins/{name}/route/...`, answered by `http/handle`). The raw
   * Response is returned so a plugin can serve JSON, text, HTML or binary;
   * host errors still go through the common envelope check.
   */
  pluginRoute(
    name: string,
    method: string,
    path: string,
    init: { body?: BodyInit; headers?: Record<string, string>; signal?: AbortSignal } = {},
  ): Promise<Response> {
    const suffix = path.startsWith('/') ? path : `/${path}`;
    return this.fetchImpl(`${this.baseUrl}/api/plugins/${encodeURIComponent(name)}/route${suffix}`, {
      method,
      ...(init.body === undefined ? {} : { body: init.body }),
      ...(init.signal === undefined ? {} : { signal: init.signal }),
      headers: this.headers(init.headers ?? {}),
    }).then(async (response) => {
      await this.ensureOk(response);
      return response;
    });
  }

  todos(id: string): Promise<Plan> {
    // 不解析：这两个路由的 wire 类型在冻结的 protocol 模块里，服务端和界面
    // 同一次提交改；一个解不开的答案应该由读失败那一态说清楚，而不是变成空列表。
    return this.request<Plan>(`/api/sessions/${encodeURIComponent(id)}/todos`);
  }

  activity(id: string, limit = 100): Promise<Activity> {
    // 缺省与服务端一致（§4.36：limit 默认 100）。panel 传多少就发多少，
    // 不在这里悄悄改数：非正数的 400 是服务端该说的话。
    const query = new URLSearchParams({ limit: String(limit) });
    return this.request<Activity>(`/api/sessions/${encodeURIComponent(id)}/activity?${query.toString()}`);
  }

  memory(scope: MemoryScope, workspace = ''): Promise<MemoryList> {
    // workspace 只在 project 作用域下带：global 那一份没有工作区，多带一个参数
    // 会让 URL 看起来像是在按工作区筛全局记忆，而服务端根本不读它。
    const query = new URLSearchParams({ scope });
    if (scope === 'project') query.set('workspace', workspace);
    // 解析而不是断言：这条路由比冻结的 protocol 模块新，而一个只认识旧字段的
    // 服务端不该让整块面板拿到 undefined。
    return this.request<unknown>('/api/memory?' + query.toString()).then(parseMemoryList);
  }

  memoryHistory(scope: MemoryScope, workspace = ''): Promise<MemoryReview> {
    const query = new URLSearchParams({ scope });
    if (scope === 'project') query.set('workspace', workspace);
    return this.request<unknown>('/api/memory/history?' + query.toString()).then(parseMemoryReview);
  }

  memoryExplain(scope: MemoryScope, workspace = '', search = ''): Promise<MemoryExplain> {
    const query = new URLSearchParams({ scope });
    if (scope === 'project') query.set('workspace', workspace);
    query.set('query', search);
    // 服务端只做百分号解码，不把 `+` 当空格；URLSearchParams 会把空格写成 `+`。
    const encoded = query.toString().replace(/\+/g, '%20');
    return this.request<unknown>('/api/memory/explain?' + encoded).then(parseMemoryExplain);
  }

  remember(scope: MemoryScope, text: string, workspace = ''): Promise<MemoryEntry> {
    // 两个作用域发的是两种请求体：global 不带 workspace 键（服务端会把它强制成
    // 空串），project 必须带，否则服务端 422 且一行都不写。
    const body = scope === 'project' ? { scope, workspace, text } : { scope, text };
    return this.request<MemoryEntry>('/api/memory', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  }

  forget(id: string): Promise<MemoryForgetRow> {
    // 不带 Idempotency-Key：忘记一个已经被忘记的 id 是 404，而不是第二行。
    return this.request<MemoryForgetRow>('/api/memory/forget', {
      method: 'POST',
      body: JSON.stringify({ id }),
    });
  }

  compact(scope: MemoryScope, workspace = '', dryRun = false): Promise<MemoryCompactReport> {
    const body: MemoryCompactRequest = { scope, workspace, dryRun };
    return this.request<MemoryCompactReport>('/api/memory/compact', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  }

  purge(scope: MemoryScope, workspace = '', dryRun = false): Promise<MemoryPurgeReport> {
    const body: MemoryPurgeRequest = { scope, workspace, dryRun };
    return this.request<MemoryPurgeReport>('/api/memory/purge', {
      method: 'POST',
      body: JSON.stringify(body),
    });
  }

  createSession(request: CreateSessionRequest): Promise<CreateSessionResponse> {
    return this.request<CreateSessionResponse>('/api/sessions', {
      method: 'POST',
      body: JSON.stringify(request),
    });
  }

  forkSession(id: string, atSeq = 0): Promise<CreateSessionResponse> {
    const body: ForkSessionRequest = atSeq === 0 ? {} : { atSeq };
    return this.request<CreateSessionResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/fork',
      { method: 'POST', body: JSON.stringify(body) },
    );
  }

  switchWorkbench(id: string, workbench: string): Promise<SwitchWorkbenchResponse> {
    const body: SwitchWorkbenchRequest = { workbench };
    return this.request<SwitchWorkbenchResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/workbench',
      {
        method: 'POST',
        headers: { [IdempotencyKeyHeader]: newIdempotencyKey() },
        body: JSON.stringify(body),
      },
    );
  }

  setApprove(id: string, approve: string): Promise<SetApproveResponse> {
    const body: SetApproveRequest = { approve };
    return this.request<SetApproveResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/approve',
      {
        method: 'POST',
        headers: { [IdempotencyKeyHeader]: newIdempotencyKey() },
        body: JSON.stringify(body),
      },
    );
  }

  setPermission(
    id: string,
    preset: string,
    confirm = false,
  ): Promise<SetPermissionResponse> {
    const body: SetPermissionRequest = { preset, confirm };
    return this.request<SetPermissionResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/permission',
      {
        method: 'POST',
        headers: { [IdempotencyKeyHeader]: newIdempotencyKey() },
        body: JSON.stringify(body),
      },
    );
  }

  permissions(): Promise<PermissionCatalog> {
    return this.request<PermissionCatalog>('/api/permissions');
  }

  /**
   * Give a session a name the operator chose.
   *
   * The reply carries the title as it will be folded — the server clips and
   * trims it — so the caller shows what the log agrees with rather than what it
   * typed.
   */
  renameSession(id: string, title: string): Promise<RenameSessionResponse> {
    const body: RenameSessionRequest = { title };
    return this.request<RenameSessionResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/rename',
      {
        method: 'POST',
        headers: { [IdempotencyKeyHeader]: newIdempotencyKey() },
        body: JSON.stringify(body),
      },
    );
  }

  /**
   * Ask the model for a fresh title from all human prompts so far.
   *
   * Refused with 409 when the operator renamed the session or no user message
   * exists yet; the previous title stays in force.
   */
  regenerateTitle(id: string): Promise<RegenerateTitleResponse> {
    return this.request<RegenerateTitleResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/title',
      { method: 'POST' },
    );
  }

  /**
   * Declare that a session starts no new work.
   *
   * 201 appends the row, 200 means it was already archived — both leave the
   * session readable and listed. This is not a delete: the contract says so in
   * so many words (events-v1 §4.0), and a caller that treats it as one would be
   * wrong on the wire.
   */
  archiveSession(id: string, reason?: string): Promise<ArchiveSessionResponse> {
    const body: ArchiveSessionRequest = reason === undefined ? {} : { reason };
    return this.request<ArchiveSessionResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/archive',
      { method: 'POST', body: JSON.stringify(body) },
    );
  }

  /**
   * Remove a session's log from disk.
   *
   * Destructive and not undoable: the log is the session. The server answers 404
   * for an id that never existed, so a typo is reported as one instead of
   * looking like a successful delete.
   */
  deleteSession(id: string): Promise<DeleteSessionResponse> {
    return this.request<DeleteSessionResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/delete',
      { method: 'POST', body: JSON.stringify({}) },
    );
  }

  runCommand(id: string, command: string): Promise<CommandResponse> {
    const body: CommandRequest = { command };
    return this.request<CommandResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/command',
      {
        method: 'POST',
        headers: { [IdempotencyKeyHeader]: newIdempotencyKey() },
        body: JSON.stringify(body),
      },
    );
  }

  recordFeedback(
    id: string,
    targetSeq: number,
    rating: 'like' | 'dislike',
    note?: string,
  ): Promise<FeedbackResponse> {
    const body: FeedbackRequest = {
      targetSeq,
      rating,
      ...(note === undefined || note === '' ? {} : { note }),
    };
    return this.request<FeedbackResponse>(
      '/api/sessions/' + encodeURIComponent(id) + '/feedback',
      {
        method: 'POST',
        headers: { [IdempotencyKeyHeader]: newIdempotencyKey() },
        body: JSON.stringify(body),
      },
    );
  }

  /**
   * GET one JSON document under `/api/...`, through the same envelope and
   * protocol-version checks every other method uses.
   *
   * It exists so that api/workspace/workbench.ts (the `/files`, `/file` and `/diff`
   * routes) can be written without a second fetch wrapper: the error envelope,
   * the version echo and the Bearer header are decided here, once. Callers
   * still have to parse the answer — this returns `unknown` on purpose.
   */
  getJson<T>(path: string): Promise<T> {
    return this.request<T>(path);
  }

  postJson<T>(path: string, body: unknown = {}): Promise<T> {
    return this.request<T>(path, { method: 'POST', body: JSON.stringify(body) });
  }

  putJson<T>(path: string, body: unknown = {}): Promise<T> {
    return this.request<T>(path, { method: 'PUT', body: JSON.stringify(body) });
  }

  deleteJson<T>(path: string): Promise<T> {
    return this.request<T>(path, { method: 'DELETE' });
  }
}

/**
 * The WebSocket subprotocol that carries the protocol version. A page cannot
 * set `X-H-Agent-Protocol` on a handshake, so the version rides here and the
 * server echoes the choice in the 101 (RFC 6455 §4.2.2). The token cannot ride
 * here too: the server sets the HttpOnly `h_agent_token` cookie when it serves the
 * shell for the printed URL.
 */
export const WS_SUBPROTOCOL = 'h-agent.v1';

/**
 * WebSocket origin for a session socket, same origin unless baseUrl overrides.
 * Both sockets (stream and terminal) hang off the same server, so they resolve
 * the origin the same way.
 */
function wsOrigin(baseUrl: string): string {
  let origin = baseUrl;
  if (origin === '') {
    origin =
      typeof location === 'undefined'
        ? 'http://127.0.0.1'
        : `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}`;
  } else if (origin.startsWith('http://')) {
    origin = `ws://${origin.slice('http://'.length)}`;
  } else if (origin.startsWith('https://')) {
    origin = `wss://${origin.slice('https://'.length)}`;
  }
  return origin;
}

/** WebSocket URL for a session stream, same origin unless baseUrl overrides. */
export function streamUrl(baseUrl: string, sessionId: string, after: number): string {
  const query = new URLSearchParams({ after: String(after) });
  return `${wsOrigin(baseUrl)}/api/sessions/${encodeURIComponent(sessionId)}/stream?${query.toString()}`;
}

/**
 * WebSocket URL for a session terminal (GET /api/sessions/{id}/terminal).
 *
 * A read-only session answers 403 before the upgrade, which the browser can
 * only report as a failed connection: there is no status code on this side.
 */
export function terminalUrl(baseUrl: string, sessionId: string): string {
  return `${wsOrigin(baseUrl)}/api/sessions/${encodeURIComponent(sessionId)}/terminal`;
}

/** WebSocket URL for a persistent interactive PTY attached to one session. */
export function ptyTerminalUrl(
  baseUrl: string,
  sessionId: string,
  cols: number,
  rows: number,
): string {
  const query = new URLSearchParams({ cols: String(cols), rows: String(rows) });
  return `${wsOrigin(baseUrl)}/api/sessions/${encodeURIComponent(sessionId)}/pty?${query.toString()}`;
}

export const TOKEN_STORAGE_KEY = 'h-agent.token';

export interface TokenCaptureSources {
  /** Location-like object; defaults to the real window.location. */
  location?: { href: string; search: string; pathname: string; hash: string };
  storage?: Pick<Storage, 'getItem' | 'setItem'>;
  replaceState?: (url: string) => void;
}

/**
 * Read the token from ?token= once, persist it for this tab only and remove it
 * from the address bar. Returns '' when there is no token, which the UI treats
 * as "not authenticated yet".
 */
export function captureToken(sources: TokenCaptureSources = {}): string {
  const locationLike = sources.location ?? (typeof location === 'undefined' ? null : location);
  const storage =
    sources.storage ??
    (typeof sessionStorage === 'undefined' ? null : sessionStorage);
  const replaceState =
    sources.replaceState ??
    (typeof history === 'undefined'
      ? undefined
      : (url: string) => {
          history.replaceState(history.state, '', url);
        });

  if (locationLike !== null) {
    const params = new URLSearchParams(locationLike.search);
    const fromUrl = params.get('token');
    if (fromUrl !== null && fromUrl !== '') {
      storage?.setItem(TOKEN_STORAGE_KEY, fromUrl);
      params.delete('token');
      const query = params.toString();
      const stripped = `${locationLike.pathname}${query === '' ? '' : `?${query}`}${locationLike.hash}`;
      replaceState?.(stripped);
      return fromUrl;
    }
  }

  const stored = storage?.getItem(TOKEN_STORAGE_KEY) ?? '';
  return stored;
}

/** Parse one WS payload into a protocol frame (throws on garbage). */
export function parseFrame(raw: string): ServerFrame {
  return decodeFrame(raw);
}

export const PING_FRAME: PingFrame = { kind: 'ping' };