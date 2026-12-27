import { t as tx } from '../../i18n';
// The protocol shapes the browser speaks, mirroring `crates/protocol/src/protocol/mod.rs`.
// Protocol version: 1.
//
// This file used to be generated (`scripts/gen-protocol` over the Go oracle).
// That generator did not come across when the tree was rewritten in Rust, so the
// file is now maintained by hand: change it in the same commit as the Rust
// shapes, and let `docs/contracts/api.md` win where the two disagree.

/**
 * Version is the protocol version carried in X-H-Agent-Protocol and in every
 * server-sent WebSocket frame. A client that does not know this number must
 * refuse the connection rather than guess.
 */
export const Version = 1 as const;

/**
 * HeaderVersion is the request/response header a client uses to state the
 * version it speaks. The server echoes it on every response.
 */
export const HeaderVersion = "X-H-Agent-Protocol" as const;

/**
 * IdempotencyKeyHeader makes POST /messages retry-safe. A retried request with
 * the same key must not append a second user message.
 */
export const IdempotencyKeyHeader = "Idempotency-Key" as const;

/**
 * Error codes. These are stable identifiers: a client branches on the code, a
 * human reads the message. Adding a code is additive; renaming one is not.
 */
export const CodeBadRequest = "bad_request" as const;
export const CodeUnauthorized = "unauthorized" as const;
export const CodeForbidden = "forbidden" as const;
export const CodeNotFound = "not_found" as const;
export const CodeConflict = "conflict" as const;
export const CodeUnsupportedMedia = "unsupported_media_type" as const;
export const CodeUnprocessable = "unprocessable_entity" as const;
export const CodePreconditionFailed = "precondition_required" as const;
export const CodeMethodNotAllowed = "method_not_allowed" as const;
/** A route exists in this build but this process was not wired for it. */
export const CodeNotImplemented = "not_implemented" as const;
/** The response carries Retry-After; the client should wait before retrying. */
export const CodeRateLimited = "rate_limited" as const;
export const CodeInternal = "internal_error" as const;
export const CodeLogReadFailed = "log_read_failed" as const;

/** The closed set of ErrorCode values this protocol defines. */
export type ErrorCode =
  | typeof CodeBadRequest
  | typeof CodeUnauthorized
  | typeof CodeForbidden
  | typeof CodeNotFound
  | typeof CodeConflict
  | typeof CodeUnsupportedMedia
  | typeof CodeUnprocessable
  | typeof CodePreconditionFailed
  | typeof CodeMethodNotAllowed
  | typeof CodeNotImplemented
  | typeof CodeRateLimited
  | typeof CodeInternal
  | typeof CodeLogReadFailed;

/**
 * Session status values. Derived from the log, never stored: a projection that
 * disagrees with the log loses.
 */
export const StatusIdle = "idle" as const;
export const StatusRunning = "running" as const;
export const StatusAwaitingApproval = "awaiting_approval" as const;
export const StatusEnded = "ended" as const;
export const StatusAborted = "aborted" as const;

/** The closed set of SessionStatus values this protocol defines. */
export type SessionStatus =
  | typeof StatusIdle
  | typeof StatusRunning
  | typeof StatusAwaitingApproval
  | typeof StatusEnded
  | typeof StatusAborted;

/**
 * Approval decisions. The same two words appear in the approval/decision event
 * payload, which is deliberate: one vocabulary for one concept.
 */
export const DecisionAllow = "allow" as const;
export const DecisionDeny = "deny" as const;

/** The closed set of ApprovalDecision values this protocol defines. */
export type ApprovalDecision =
  | typeof DecisionAllow
  | typeof DecisionDeny;

/**
 * WebSocket frame kinds. The discriminator is always "kind" and always first in
 * the documented shape, because a client dispatches on it before decoding.
 */
export const KindSnapshot = "snapshot" as const;
export const KindEvent = "event" as const;
export const KindDelta = "delta" as const;
export const KindError = "error" as const;
export const KindPing = "ping" as const;
export const KindPong = "pong" as const;

/**
 * Terminal frame kinds. They share the `kind` vocabulary with the event stream
 * but never the socket: these six belong to GET /api/sessions/{id}/terminal, and
 * a stream frame arriving there (or the reverse) is a server that answered the
 * wrong route. Kept apart from FrameKind for that reason.
 */
export const KindRun = "run" as const;
export const KindCancel = "cancel" as const;
export const KindStart = "start" as const;
export const KindOutput = "output" as const;
export const KindExit = "exit" as const;
export const KindDenied = "denied" as const;

/** The closed set of TerminalFrameKind values this protocol defines. */
export type TerminalFrameKind =
  | typeof KindRun
  | typeof KindCancel
  | typeof KindStart
  | typeof KindOutput
  | typeof KindExit
  | typeof KindDenied;

/** The closed set of FrameKind values this protocol defines. */
export type FrameKind =
  | typeof KindSnapshot
  | typeof KindEvent
  | typeof KindDelta
  | typeof KindError
  | typeof KindPing
  | typeof KindPong;

/**
 * Attachment kinds accepted by POST /messages.
 */
export const AttachmentFile = "file" as const;
export const AttachmentImage = "image" as const;
export const AttachmentAudio = "audio" as const;
export const AttachmentVideo = "video" as const;
export const AttachmentDiff = "diff" as const;

/** The closed set of AttachmentKind values this protocol defines. */
export type AttachmentKind =
  | typeof AttachmentFile
  | typeof AttachmentImage
  | typeof AttachmentAudio
  | typeof AttachmentVideo
  | typeof AttachmentDiff;

/**
 * Health is GET /healthz with a valid token. Unauthenticated callers get only
 * status and protocol. It must not touch the disk: a process that can answer
 * it is alive, which is all it claims. It says nothing about model providers,
 * so a healthy process with no network still reports ok.
 */
export interface Health {
  status: string;
  protocol: number;
  version: string;
  uptimeMs: number;
}

/**
 * SessionSummary is one row of GET /api/sessions and the body returned when a
 * session is created. It carries no transcript: a list view that needs every
 * event is a list view that will be slow.
 */
export interface SessionSummary {
  id: string;
  /**
   * 会话标题，服务端从日志折出：第一条 user/message 的文本，连续空白压成
   * 一个空格，按字符截到 60 个，超出补 …。缺席（而不是空串）表示日志里还
   * 没有用户消息——左栏这时退回显示 id，不许画空白，也不许编一个标签。
   */
  title?: string;
  createdAt: number;
  updatedAt: number;
  status: SessionStatus;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  lastSeq: number;
  turns: number;
  workspace: string;
  model: string;
  /**
   * True once the log carries a `session/archived` row. Omitted when false.
   *
   * It is not a filter: an archived session still appears in the list, because
   * archiving says "this starts no new work", not "this is gone".
   */
  archived?: boolean;
}

/**
 * SessionDetail is GET /api/sessions/{id}: a summary plus the derived detail a
 * client needs to render the session without replaying the whole log.
 */
export interface SessionDetail extends SessionSummary {
  pendingApproval?: PendingApproval;
  /** Questions asked with a bounded wait that remain answerable after the turn moved on. */
  pendingQuestions?: PendingApproval[];
  /**
   * The capability pack in force, folded from the log. Absent when the log
   * recorded none — do not read that as "general": the default belongs to the
   * process, and a client that invents one claims knowledge the log lacks.
   */
  workbench?: string;
  /**
   * The approval mode in force, folded from `session/start`. Absent when the
   * log recorded none; readers then use the process default from the catalog.
   */
  approve?: string;
  /**
   * The sandbox mode in force, folded from `session/start.sandbox` and
   * `sandbox/mode`. Absent when the log recorded none; readers then use the
   * process default from the permission catalog.
   */
  sandbox?: string;
}

/**
 * PendingApproval is an approval/request with no matching approval/decision. It
 * is omitted unless something is actually waiting — an empty object would make a
 * client think it has something to answer.
 */
export interface PendingApproval {
  approvalId: string;
  callId: string;
  tool: string;
  args?: unknown;
  reason?: string;
  requestedAt: number;
  timeoutMs?: number;
  /** `"question"` when this approval is a question rather than a permission. */
  kind?: string;
  /** True for a question that stays answerable after its foreground wait. */
  timed?: boolean;
  /** The foreground wait in milliseconds, for timed questions. */
  waitMs?: number;
}

/**
 * SessionList is GET /api/sessions. NextCursor nil means this is the last page;
 * ordering is updatedAt descending with ties broken on id so paging is stable.
 */
export interface SessionList {
  sessions: SessionSummary[];
  nextCursor?: string;
}

/**
 * CreateSessionRequest is POST /api/sessions. Workspace is required and must be
 * an absolute path to an existing directory; model and profile fall back to
 * config when empty.
 */
export interface CreateSessionRequest {
  workspace: string;
  model?: string;
  profile?: string;
  /** The capability pack to start in. Omitted means the process default. */
  workbench?: string;
  /**
   * The approval mode to start in. Omitted means the process default. The
   * server refuses a mode the process did not expose, so this can only narrow
   * the startup decision.
   */
  approve?: string;
}

/**
 * WorkbenchInfo is one capability pack as GET /api/workbenches lists it: what it
 * is called, which dock page it opens, and which tools it may reach. The prompt
 * body is deliberately absent — a browser picks a pack, it does not read the
 * instructions the model will be given.
 */
export interface WorkbenchInfo {
  slug: string;
  name: string;
  description: string;
  emoji: string;
  /** "none" | "files" | "terminal" | "manuscript" */
  dock: string;
  tabs: string[];
  /** A single "*" means every tool this build provides. */
  tools: string[];
  deny: string[];
  /** MCP servers this pack may expose; empty means every configured server. */
  mcp?: string[];
  skills: string[];
  experts: string[];
  /** Built-in preset plugin ids composed by this pack. */
  plugins?: string[];
  /** True when a composed plugin requests the PTC root presentation. */
  ptcRoot?: boolean;
  model?: string;
  builtin: boolean;
  path: string;
}

/**
 * WorkbenchDetail is GET /api/workbenches/{slug}: the catalog card plus the
 * fields an editor needs, including the prompt body. Loading the catalog never
 * ships prompts; opening one definition does.
 */
export interface PluginUi {
  /** Entry page relative to the plugin's `ui/` directory. */
  entry: string;
  title?: string;
  /** Opaque fingerprint of the `ui/` directory; changes when an asset changes. */
  revision?: string;
}

/** Native same-origin ES module contribution (`contributes.client`). */
export interface PluginClient {
  /** Entry module relative to the plugin's `client/` directory. */
  entry: string;
  /** Optional stylesheet relative to the plugin's `client/` directory. */
  css?: string;
  /** Opaque fingerprint of the `client/` directory; changes when an asset changes. */
  revision?: string;
}

export interface WorkbenchPluginDetail {
  id: string;
  name: string;
  description: string;
  tools: string[];
  prompt?: string;
  mode?: string;
  /** `builtin`, `process`, `ui`, `market` or `missing`. */
  source?: string;
  /** `ready` or `missing`. */
  status?: string;
  version?: string;
  permissions?: string[];
  ui?: PluginUi;
}

/** One slash command contributed by a plugin. */
export interface PluginCommandInfo {
  name: string;
  description?: string;
  argumentHint?: string;
  tool: string;
}

/** One capability package in GET /api/plugins. */
export interface PluginInfo {
  id: string;
  name: string;
  source: string;
  status: string;
  /** Whether the host loads this plugin globally (`config.json` plugins.enabled). */
  enabled: boolean;
  description: string;
  version?: string;
  /** Optional upstream/project page declared by the plugin manifest. */
  homepage?: string;
  tools?: string[];
  /** Slash commands exposed by this plugin (imported external commands). */
  commands?: PluginCommandInfo[];
  permissions?: string[];
  ui?: PluginUi;
  /** Native client module contribution; served from `/api/periphery/client/...`. */
  client?: PluginClient;
  path?: string;
}

/** One mode-level plugin configuration entry (`plugins.json`). */
export interface WorkbenchPluginConfig {
  id: string;
  name: string;
  description: string;
  /** `ready` or `missing`. */
  status?: string;
  version?: string;
  /** Permissions declared by the plugin's own manifest; a mode may narrow them. */
  declaredPermissions?: string[];
  /** `null`/absent means every declared permission stays in force. */
  permissions?: string[] | null;
  config: unknown;
  env?: Record<string, string>;
}

/** `GET /api/workbenches/{slug}/plugins`. */
export interface WorkbenchPluginsConfig {
  slug: string;
  path: string;
  plugins: WorkbenchPluginConfig[];
}

/** One entry in a `PUT /api/workbenches/{slug}/plugins` request. */
export interface WorkbenchPluginConfigDraft {
  id: string;
  config: unknown;
  env: Record<string, string>;
  permissions?: string[] | null;
}

/** `PUT /api/workbenches/{slug}/plugins`. */
export interface WorkbenchPluginsDraft {
  plugins: WorkbenchPluginConfigDraft[];
}

export interface PluginCatalog {
  plugins: PluginInfo[];
  errors?: string[];
  notes?: string[];
}

/** `POST /api/plugins/{name}/call`: one tool result from an installed process plugin. */
export interface PluginCallReply {
  output: string;
  isError: boolean;
}

export interface WorkbenchDetail {
  slug: string;
  name: string;
  description: string;
  emoji: string;
  dock: string;
  tabs: string[];
  tools: string[];
  deny: string[];
  mcp: string[];
  search: boolean;
  core: string[];
  skills: string[];
  experts: string[];
  plugins?: string[];
  pluginDetails?: WorkbenchPluginDetail[];
  ptcRoot?: boolean;
  model: string;
  prompt: string;
  /** Final persona prompt after plugin sections are appended. */
  resolvedPrompt?: string;
  builtin: boolean;
  path: string;
}

/**
 * WorkbenchDraft is the editable half of a definition, sent to POST
 * /api/workbenches or PUT /api/workbenches/{slug}. `path` and `builtin` are
 * facts about the file and cannot be set by a client.
 */
export interface WorkbenchDraft {
  slug: string;
  name: string;
  description: string;
  emoji: string;
  dock: string;
  tabs: string[];
  tools: string[];
  deny: string[];
  mcp: string[];
  search: boolean;
  core: string[];
  skills: string[];
  experts: string[];
  plugins: string[];
  model: string;
  prompt: string;
}

/** WorkbenchCatalog is GET /api/workbenches. */
export interface WorkbenchCatalog {
  workbenches: WorkbenchInfo[];
  /**
   * Approval modes this process allows a new session to choose. Empty means the
   * process did not expose the choice; the create request must then omit it.
   */
  approvals: string[];
  /** The mode a create request that names none runs under. */
  defaultApprove: string;
}

/** SwitchWorkbenchRequest is POST /api/sessions/{id}/workbench. */
export interface SwitchWorkbenchRequest {
  workbench: string;
}

/**
 * SwitchWorkbenchResponse is 201 from a switch, or 200 for a replayed
 * Idempotency-Key (which appended nothing). The from member is absent when the
 * log had recorded no pack before this row.
 */
export interface SwitchWorkbenchResponse {
  sessionId: string;
  workbench: string;
  from?: string;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
}

/** SetApproveRequest is POST /api/sessions/{id}/approve. */
export interface SetApproveRequest {
  approve: string;
}

/**
 * PermissionPreset is one named bundle of a sandbox mode and an approval mode.
 * The host owns the name; built-ins are localized by `value` on the client.
 */
export interface PermissionPreset {
  value: string;
  name: string;
  description?: string;
  sandbox: string;
  approve: string;
}

/** PermissionCatalog is GET /api/permissions. */
export interface PermissionCatalog {
  presets: PermissionPreset[];
  defaultPreset: string;
  defaultSandbox: string;
  defaultApprove: string;
}

/** SetPermissionRequest is POST /api/sessions/{id}/permission. */
export interface SetPermissionRequest {
  preset: string;
  /** Required when the preset widens the sandbox; the risk gate's wire form. */
  confirm?: boolean;
}

/** Seqs appended by a permission switch; absent means that knob did not move. */
export interface PermissionChangeSeqs {
  sandbox?: number;
  approve?: number;
}

/** SetPermissionResponse is 201, or 200 when nothing changed. */
export interface SetPermissionResponse {
  sessionId: string;
  preset: string;
  sandbox: string;
  approve: string;
  seqs: PermissionChangeSeqs;
}

/**
 * SetApproveResponse is 201 from a change, or 200 for a replayed
 * Idempotency-Key (which appended nothing). `from` is absent when the log had
 * recorded no mode before this row.
 */
export interface SetApproveResponse {
  sessionId: string;
  approve: string;
  from?: string;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
}

/** 200 from POST /api/sessions/{id}/delete: the log is gone. */
export interface DeleteSessionResponse {
  sessionId: string;
  /** Always true — a delete that did nothing answers 404 instead. */
  deleted: boolean;
}

/** ArchiveSessionRequest is POST /api/sessions/{id}/archive. Reason is optional. */
export interface ArchiveSessionRequest {
  reason?: string;
}

/**
 * ArchiveSessionResponse is 201 when a row was appended and 200 when the session
 * was already archived. Both mean the session now starts no new work.
 */
export interface ArchiveSessionResponse {
  sessionId: string;
  archived: boolean;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
}

/** RenameSessionRequest is POST /api/sessions/{id}/rename. */
export interface RenameSessionRequest {
  title: string;
}

/**
 * RenameSessionResponse is 201 from a rename: the row is in the log before this
 * is sent. `title` is the title as it will be folded — clipped and trimmed by
 * the server — so a client that sent 200 characters learns which 60 were kept.
 */
export interface RenameSessionResponse {
  sessionId: string;
  title: string;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
}

/** RegenerateTitleResponse is POST /api/sessions/{id}/title. */
export interface RegenerateTitleResponse {
  sessionId: string;
  title: string;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
}

/** CommandRequest is POST /api/sessions/{id}/command. */
export interface CommandRequest {
  command: string;
}

/**
 * CommandResponse is 201 from the command route, or 200 for a replayed
 * Idempotency-Key (which appended nothing).
 */
export interface CommandResponse {
  sessionId: string;
  command: string;
  name: string;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
}

/** FeedbackRequest is POST /api/sessions/{id}/feedback. */
export interface FeedbackRequest {
  /** The assistant/message row being judged; it must already exist. */
  targetSeq: number;
  rating: 'like' | 'dislike';
  note?: string;
}

/** FeedbackResponse is 201 from the feedback route, or 200 for a replay. */
export interface FeedbackResponse {
  sessionId: string;
  targetSeq: number;
  rating: 'like' | 'dislike';
  /** The seq of the appended feedback/record row; unchanged on replay. */
  seq: number;
}

/**
 * CreateSessionResponse is 201 from POST /api/sessions. The new session already
 * has one event (session/start), so LastSeq is 1 and the summary says so.
 */
export interface CreateSessionResponse {
  session: SessionSummary;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  lastSeq: number;
}

/**
 * ForkSessionRequest is POST /api/sessions/{id}/fork. AtSeq is the last event
 * copied into the child; 0 means "after the last completed turn".
 */
export interface ForkSessionRequest {
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  atSeq?: number;
}

/**
 * EventsPage is GET /api/sessions/{id}/events. Events are verbatim log objects
 * (json.RawMessage) so the server can never accidentally re-shape history: what
 * the log says is what the client sees.
 */
export interface EventsPage {
  sessionId: string;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  from: number;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  to: number;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  lastSeq: number;
  events: unknown[];
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  nextAfter: number;
  /** Distinct event types in the whole log (not narrowed by `type`/`q`). */
  types?: string[];
}

/**
 * Attachment is one entry of PostMessageRequest.Attachments. Data is base64 for
 * image attachments and empty for file attachments, whose content the server
 * reads from Path under the session workspace.
 */
export interface Attachment {
  kind: AttachmentKind;
  path?: string;
  data?: string;
  mediaType?: string;
  name?: string;
}

/**
 * AttachmentRef is what a `user/message` event records: the body lives in the
 * data directory's blob store, never in the log.
 */
export interface AttachmentRef {
  kind: string;
  /** 32 hex characters naming the blob; absent when the attachment is a path. */
  id?: string;
  mediaType?: string;
  name?: string;
  bytes: number;
  /** Workspace-relative path a `kind: "file"` attachment referred to. */
  path?: string;
}

/** FileWriteRequest is PUT /api/sessions/{id}/files. */
export interface FileWriteRequest {
  path: string;
  text: string;
  expectedSha256?: string;
}

/** FileRevertRequest is POST /api/sessions/{id}/revert. */
export interface FileRevertRequest {
  path: string;
}

/** Absent means fact; todo marks an unfinished item to pick up later. */
export type MemoryKind = 'fact' | 'todo';

/** MemoryEntry is one live row of `/api/memory`. */
export interface MemoryEntry {
  v: number;
  seq: number;
  id: string;
  ts: number;
  scope: string;
  workspace: string;
  text: string;
  /** Set when a near-duplicate write replaced this entry's predecessor. */
  supersedes?: string;
  /** Session that first stated this fact, when the writer knew it. */
  sourceSession?: string;
  /** Writer's confidence, 0-100 integer. */
  confidence?: number;
  /** Unix ms after which the entry is no longer live; absent means never. */
  expiresAt?: number;
  /** Absent means fact; todo marks an unfinished item to resume later. */
  kind?: MemoryKind;
}

/** MemoryForgetRow is one appended forget row. */
export interface MemoryForgetRow {
  v: number;
  seq: number;
  id: string;
  ts: number;
  scope: string;
  workspace: string;
  forget: string;
}

/** MemoryList is GET /api/memory. */
export interface MemoryList {
  entries: MemoryEntry[];
  path: string;
}

/** Reason codes recall attaches to one entry (see Rust `memory_reason`). */
export type MemoryRecallReason =
  | 'current'
  | 'scope'
  | 'query-match'
  | 'no-query-match'
  | 'newest-first';

/** One recalled entry with its 1-based rank and why it was kept. */
export interface MemoryExplainEntry {
  entry: MemoryEntry;
  rank: number;
  score: number;
  matchedTerms: string[];
  reasons: MemoryRecallReason[];
}

/** MemoryExplain is GET /api/memory/explain. */
export interface MemoryExplain {
  scope: string;
  workspace: string;
  query: string;
  order: 'relevance' | 'newest-first';
  entries: MemoryExplainEntry[];
}

/** One entry that compact is about to retire, and the entry it leaves behind. */
export interface ForgottenMemory {
  id: string;
  seq: number;
  text: string;
  keptId: string;
  keptSeq: number;
  keptText: string;
}

/**
 * MemoryCompactReport is POST /api/memory/compact.
 *
 * `dryRun: true` means `forgotten` is a plan and the file was not touched.
 */
export interface MemoryCompactReport {
  dryRun: boolean;
  considered: number;
  kept: number;
  forgotten: ForgottenMemory[];
  path: string;
}

/** MemoryCompactRequest is POST /api/memory/compact. */
export interface MemoryCompactRequest {
  scope: string;
  workspace?: string;
  dryRun?: boolean;
}

/** MemoryPurgeRequest is POST /api/memory/purge. */
export interface MemoryPurgeRequest {
  scope: string;
  workspace?: string;
  dryRun?: boolean;
}

/** MemoryPurgeReport is POST /api/memory/purge: counts for a dry run or a real rewrite. */
export interface MemoryPurgeReport {
  scope: string;
  workspace: string;
  dryRun: boolean;
  removed: number;
  rowsRemoved: number;
  kept: number;
  path: string;
}

/** MemoryRememberRequest is POST /api/memory. */
export interface MemoryRememberRequest {
  scope: string;
  workspace?: string;
  text: string;
  /** Optional provenance; the server records it but never invents it. */
  sourceSession?: string;
  confidence?: number;
  /** `fact` or `todo`; absent means fact, anything else is 422. */
  kind?: string;
  /** Optional lifetime in seconds (1..=31536000); stored as `expiresAt`. */
  ttlSeconds?: number;
}

/** Lifecycle state of one memory record in GET /api/memory/history. */
export type MemoryRecordState = 'current' | 'corrected' | 'forgotten' | 'expired';

/** One memory entry with its review state and provenance. */
export interface MemoryRecord {
  entry: MemoryEntry;
  state: MemoryRecordState;
  supersededBy?: string;
  forgottenAt?: number;
  expiredAt?: number;
  detail: string;
}

/** MemoryReview is GET /api/memory/history. */
export interface MemoryReview {
  scope: string;
  workspace: string;
  current: MemoryRecord[];
  history: MemoryRecord[];
  path: string;
}

/** MemoryForgetRequest is POST /api/memory/forget. */
export interface MemoryForgetRequest {
  id: string;
}

/** SearchHit is one hit of GET /api/search. */
export interface SearchHit {
  sessionId: string;
  title: string;
  seq: number;
  type: string;
  snippet: string;
  turn: number;
}

/** SearchReport is GET /api/search. */
export interface SearchReport {
  query: string;
  sessions: number;
  truncated: boolean;
  hits: SearchHit[];
  diagnostics?: string[];
}

/** PlanItem is one `todo_write` item. `status` is pending/in_progress/completed. */
export interface PlanItem {
  text: string;
  status: string;
}

/** Plan is GET /api/sessions/{id}/todos. */
export interface Plan {
  todos: PlanItem[];
  updatedAtSeq: number;
}

/** ActivityCall is one tool call in GET /api/sessions/{id}/activity. */
export interface ActivityCall {
  callId: string;
  tool: string;
  state: string;
  turn: number;
  seq: number;
}

/** Activity is GET /api/sessions/{id}/activity, newest first. */
export interface Activity {
  calls: ActivityCall[];
}

/**
 * PostMessageRequest is POST /api/sessions/{id}/messages.
 */
export interface PostMessageRequest {
  text: string;
  attachments?: Attachment[];
  /**
   * This turn may look but not touch: the agent gets observing tools only and
   * writes are refused. Per message, not session state, so a mode never
   * outlives the turn that asked for it.
   */
  plan?: boolean;
  /**
   * Delivery mode. `prompt` enqueues a durable next-turn prompt and wakes the
   * resident agent; `queue` queues behind a running turn; `steer` inserts into
   * the running turn's next step. Omitted keeps the legacy direct-turn path.
   */
  mode?: 'prompt' | 'queue' | 'steer';
}

/**
 * PostMessageResponse is 202 (accepted) or 200 (a replay of the same
 * Idempotency-Key). Deduplicated is what tells the client which one it got.
 * `POST .../retry` returns this same shape; its `seq` is the new retry's
 * `user/message`, not the failed turn's row.
 */
export interface PostMessageResponse {
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
  accepted: boolean;
  deduplicated: boolean;
}

/**
 * SteerRequest is POST /api/sessions/{id}/steer: text injected into the turn
 * that is already running, instead of opening the next one. Unlike a message it
 * has no attachments: steering a running turn with files is not a thing the
 * loop can honour mid-turn.
 */
export interface SteerRequest {
  text: string;
}

/**
 * SteerResponse is 202 (appended and queued for the running turn) or 200 (a
 * replay of the same Idempotency-Key, nothing appended). Seq is the seq of the
 * user/message event that carries the steered text.
 */
export interface SteerResponse {
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
  accepted: boolean;
  deduplicated: boolean;
}

/**
 * CancelResponse is 202 from POST /api/sessions/{id}/cancel. Seq is the last seq
 * of the log when the cancel was delivered; the turn's own turn/end record is
 * written afterwards by the turn loop, which owns that record.
 */
export interface CancelResponse {
  cancelled: boolean;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
}

/**
 * ApprovalDecisionRequest is POST /api/sessions/{id}/approvals/{approvalId}.
 */
export interface ApprovalDecisionRequest {
  decision: ApprovalDecision;
  note?: string;
}

/**
 * ApprovalDecisionResponse is 200 from the approvals endpoint. A second POST for
 * the same approvalId is 409, not a second decision: a double-click must not
 * append two events.
 */
export interface ApprovalDecisionResponse {
  approvalId: string;
  decision: ApprovalDecision;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
}

/**
 * APIError is the machine-readable part of a failure. Details is free-form and
 * may be empty; a client must not depend on its members.
 */
export interface APIError {
  code: ErrorCode;
  message: string;
  details?: Record<string, unknown>;
}

/**
 * ErrorResponse is the envelope of every non-2xx body that has one.
 */
export interface ErrorResponse {
  error: APIError;
}

/**
 * StreamSession is the frozen protocol-1 session object inside a snapshot:
 * exactly these eight members. title / workbench / pendingApproval live on the
 * HTTP surface only (SessionDetail); the ws recording corpus freezes these
 * bytes, so they must not leak into the snapshot. Mirrors
 * crates/protocol/src/protocol/mod.rs StreamSession.
 */
export interface StreamSession {
  id: string;
  createdAt: number;
  updatedAt: number;
  status: SessionStatus;
  lastSeq: number;
  turns: number;
  workspace: string;
  model: string;
}

/**
 * SnapshotFrame is always the first frame on a new connection. It carries the
 * derived session state so a client can render before the first event arrives.
 * The session object is the frozen StreamSession: applySnapshot must MERGE it
 * over the HTTP detail, never replace it, or the title / workbench /
 * pendingApproval fetched over HTTP would be dropped on every reconnect.
 */
export interface SnapshotFrame {
  kind: "snapshot";
  protocol: number;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  lastSeq: number;
  session: StreamSession;
}

/**
 * EventFrame is one appended event, verbatim from the log, in strictly
 * increasing seq order with no gaps. A gap is a server bug: the client should
 * reconnect with ?after= and re-read via GET /events.
 */
export interface EventFrame {
  kind: "event";
  protocol: number;
  event: unknown;
}

/**
 * DeltaFrame is streaming assistant text, batched per (turn, step) and flushed
 * at most every 50 ms. It is advisory: the authoritative text is the
 * assistant/message event, so a client that reconnects rebuilds from events
 * alone and never keeps a delta it cannot back with an event.
 */
export interface DeltaFrame {
  kind: "delta";
  protocol: number;
  turn: number;
  step: number;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  seq: number;
  text: string;
  /**
   * Advisory thinking text for the same (turn, step). Kept separate from
   * `text`: a thought is rendered in its own disclosure, never as the answer.
   * Omitted when empty, so old servers stay compatible.
   */
  reasoning?: string;
}

/**
 * ErrorFrame reports a stream-level problem. Fatal false means the connection
 * stays open and the client may continue.
 */
export interface ErrorFrame {
  kind: "error";
  protocol: number;
  fatal: boolean;
  error: APIError;
}

/**
 * PongFrame answers a client PingFrame. Server pings every 30 s are RFC 6455
 * control frames, not these JSON frames; these exist so a client can probe an
 * otherwise idle stream.
 */
export interface PongFrame {
  kind: "pong";
  protocol: number;
}

/**
 * PingFrame is the only client-to-server frame besides pong. Every mutation goes
 * through HTTP, which keeps the WebSocket a one-way pipe and makes retries a
 * problem the HTTP layer already solved.
 */
export interface PingFrame {
  kind: "ping";
}

/** Every frame the server can push over the event stream. Narrow it with `kind`. */
export type ServerFrame = SnapshotFrame | EventFrame | DeltaFrame | ErrorFrame | PongFrame;

/** Every frame a client can send. */
export type ClientFrame = PingFrame;

/**
 * TerminalRunFrame asks the terminal to run one command line. Cwd is a path
 * relative to the session workspace and may be omitted or empty for the root.
 */
export interface TerminalRunFrame {
  kind: "run";
  command: string;
  cwd?: string;
}

/**
 * TerminalCancelFrame asks the terminal to interrupt the running command. It is
 * advisory: the command may already have exited, in which case it is ignored.
 */
export interface TerminalCancelFrame {
  kind: "cancel";
}

/**
 * TerminalStartFrame means the command was recorded and its process is about to
 * start. It arrives before any output, at most once per run.
 */
export interface TerminalStartFrame {
  kind: "start";
  protocol: number;
  command: string;
  cwd: string;
}

/**
 * TerminalOutputFrame is one chunk of a running command, in arrival order. A
 * chunk boundary is a pipe buffer boundary, not a line boundary: a client must
 * buffer and split on newlines itself.
 */
export interface TerminalOutputFrame {
  kind: "output";
  protocol: number;
  stream: "stdout" | "stderr";
  text: string;
}

/**
 * TerminalExitFrame is the last frame of one command. ExitCode -1 means the
 * process never started (so stdoutTail and stderrTail are usually empty).
 */
export interface TerminalExitFrame {
  kind: "exit";
  protocol: number;
  /** -1 when the command never started. */
  exitCode: number;
  /** Values above 2^53 lose precision in JavaScript (Number.MAX_SAFE_INTEGER). */
  durationMs: number;
  cancelled: boolean;
  stdoutTail: string;
  stderrTail: string;
}

/**
 * TerminalDeniedFrame refuses one frame. The command did not run, but the
 * socket is still usable: send a different run, or cancel.
 */
export interface TerminalDeniedFrame {
  kind: "denied";
  protocol: number;
  reason: string;
}

/** Every frame the terminal server can push. Narrow it with `kind`. */
export type TerminalServerFrame =
  | TerminalStartFrame
  | TerminalOutputFrame
  | TerminalExitFrame
  | TerminalDeniedFrame;

/** Every frame a client can send to a terminal. */
export type TerminalClientFrame = TerminalRunFrame | TerminalCancelFrame;

/** PTYReadyFrame is the server's first frame on the interactive terminal. */
export interface PtyReadyFrame {
  kind: "ready";
  protocol: number;
  pid: number;
  cwd: string;
  cols: number;
  rows: number;
}

/** PTYOutputFrame carries terminal bytes, base64 encoded so split UTF-8 survives. */
export interface PtyOutputFrame {
  kind: "output";
  protocol: number;
  data: string;
}

/** PTYExitFrame is the last frame for one shell process. */
export interface PtyExitFrame {
  kind: "exit";
  protocol: number;
  exitCode: number;
}

/** PTYDeniedFrame refuses one action; the socket remains usable. */
export interface PtyDeniedFrame {
  kind: "denied";
  protocol: number;
  reason: string;
}

export type PtyServerFrame = PtyReadyFrame | PtyOutputFrame | PtyExitFrame | PtyDeniedFrame;

export interface PtyInputFrame {
  kind: "input";
  text: string;
}

export interface PtyResizeFrame {
  kind: "resize";
  cols: number;
  rows: number;
}

export interface PtyKillFrame {
  kind: "kill";
}

export type PtyClientFrame = PtyInputFrame | PtyResizeFrame | PtyKillFrame;

/** Parse one interactive PTY frame; unknown kinds are an error. */
export function decodePtyFrame(raw: string): PtyServerFrame {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error("pty frame is not valid JSON");
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new Error("pty frame is not a JSON object");
  }
  const kind = (parsed as { kind?: unknown }).kind;
  if (
    kind !== "ready" &&
    kind !== "output" &&
    kind !== "exit" &&
    kind !== "denied"
  ) {
    throw new Error(tx("dyn.62d267d4c6", { v1: String(kind) }));
  }
  return parsed as PtyServerFrame;
}

/**
 * decodeFrame parses one server frame and returns it narrowed by `kind`.
 *
 * It throws rather than returning null: an unknown kind means this client and
 * the server disagree about the protocol, and a frame dropped in silence would
 * surface later as a session that never finishes.
 */
export function decodeFrame(raw: string): ServerFrame {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error("frame is not valid JSON");
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new Error("frame is not a JSON object");
  }
  const kind = (parsed as { kind?: unknown }).kind;
  if (typeof kind !== "string") {
    throw new Error("frame has no kind discriminator");
  }
  switch (kind) {
    case "snapshot":
      return parsed as SnapshotFrame;
    case "event":
      return parsed as EventFrame;
    case "delta":
      return parsed as DeltaFrame;
    case "error":
      return parsed as ErrorFrame;
    case "pong":
      return parsed as PongFrame;
    default:
      throw new Error(tx("dyn.62d267d4c6", { v1: kind }));
  }
}

/**
 * decodeTerminalFrame parses one terminal frame and returns it narrowed by
 * `kind`.
 *
 * The terminal gets its own decoder rather than sharing decodeFrame: the two
 * sockets never carry each other's frames, so a snapshot arriving here is a
 * server that answered the wrong route, and accepting it would hide that.
 */
export function decodeTerminalFrame(raw: string): TerminalServerFrame {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error("frame is not valid JSON");
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new Error("frame is not a JSON object");
  }
  const kind = (parsed as { kind?: unknown }).kind;
  if (typeof kind !== "string") {
    throw new Error("frame has no kind discriminator");
  }
  switch (kind) {
    case "start":
      return parsed as TerminalStartFrame;
    case "output":
      return parsed as TerminalOutputFrame;
    case "exit":
      return parsed as TerminalExitFrame;
    case "denied":
      return parsed as TerminalDeniedFrame;
    default:
      throw new Error(tx("dyn.fcc5a09f89") + kind);
  }
}
