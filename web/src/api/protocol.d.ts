// Generated from crates/protocol/src/protocol/mod.rs — do not edit by hand.
// Regenerate:
//   UPDATE_GOLDEN=1 cargo test -p h-agent-protocol --test typescript
//
// The Rust file is the definition; this is its TypeScript view. `?` means the
// field is omitted rather than sent as null, per the protocol header comment.

export interface Health {
  status: string;
  protocol: number;
  version: string;
  uptimeMs: number;
}

export interface SessionSummary {
  id: string;
  title?: string;
  createdAt: number;
  updatedAt: number;
  status: string;
  lastSeq: number;
  turns: number;
  workspace: string;
  model: string;
  archived?: boolean;
}

export interface SessionDetail extends SessionSummary {
  pendingApproval?: PendingApproval;
  pendingQuestions?: PendingApproval[];
  workbench?: string;
  approve?: string;
  sandbox?: string;
}

export interface PendingApproval {
  approvalId: string;
  callId: string;
  tool: string;
  args?: unknown;
  reason?: string;
  requestedAt: number;
  timeoutMs?: number;
  kind?: string;
  timed?: boolean;
  waitMs?: number;
}

export interface SessionList {
  sessions: SessionSummary[];
  nextCursor?: string;
}

export interface CreateSessionRequest {
  workspace: string;
  model?: string;
  profile?: string;
  workbench?: string;
  approve?: string;
}

export interface WorkbenchCatalog {
  workbenches: WorkbenchInfo[];
  approvals?: string[];
  defaultApprove?: string;
}

export interface WorkbenchInfo {
  slug: string;
  name: string;
  description: string;
  emoji: string;
  dock: string;
  tabs: string[];
  tools: string[];
  deny: string[];
  mcp?: string[];
  skills: string[];
  experts: string[];
  plugins?: string[];
  ptc_root?: boolean;
  model?: string;
  builtin: boolean;
  path: string;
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
  mcp?: string[];
  search: boolean;
  core: string[];
  skills: string[];
  experts: string[];
  plugins?: string[];
  pluginDetails?: WorkbenchPluginDetail[];
  ptcRoot?: boolean;
  model: string;
  prompt: string;
  resolvedPrompt?: string;
  builtin: boolean;
  path: string;
}

export interface WorkbenchPluginDetail {
  id: string;
  name: string;
  description: string;
  tools: string[];
  prompt?: string;
  mode?: string;
  source?: string;
  status?: string;
  version?: string;
  permissions?: string[];
  ui?: PluginUi;
}

export interface WorkbenchPluginsConfig {
  slug: string;
  path: string;
  plugins: WorkbenchPluginConfig[];
}

export interface WorkbenchPluginConfig {
  id: string;
  name: string;
  description: string;
  status?: string;
  version?: string;
  declaredPermissions?: string[];
  permissions?: string[];
  config: unknown;
  env?: Record<string, string>;
}

export interface WorkbenchPluginsDraft {
  plugins: WorkbenchPluginConfigDraft[];
}

export interface WorkbenchPluginConfigDraft {
  id: string;
  config: unknown;
  env: Record<string, string>;
  permissions?: string[];
}

export interface PluginUi {
  entry: string;
  title?: string;
  revision?: string;
}

export interface PluginClient {
  entry: string;
  css?: string;
  revision?: string;
}

export interface PluginInfo {
  id: string;
  name: string;
  source: string;
  status: string;
  enabled: boolean;
  description: string;
  version?: string;
  homepage?: string;
  tools?: string[];
  commands?: PluginCommandInfo[];
  permissions?: string[];
  ui?: PluginUi;
  client?: PluginClient;
  path?: string;
}

export interface PluginCommandInfo {
  name: string;
  description: string;
  argumentHint?: string;
  tool: string;
}

export interface PluginCatalog {
  plugins: PluginInfo[];
  errors?: string[];
  notes?: string[];
}

export interface PluginCallReply {
  output: string;
  isError: boolean;
}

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

export interface SwitchWorkbenchRequest {
  workbench: string;
}

export interface SwitchWorkbenchResponse {
  sessionId: string;
  workbench: string;
  from?: string;
  seq: number;
}

export interface SetApproveRequest {
  approve: string;
}

export interface SetApproveResponse {
  sessionId: string;
  approve: string;
  from?: string;
  seq: number;
}

export interface PermissionPreset {
  value: string;
  name: string;
  description?: string;
  sandbox: string;
  approve: string;
}

export interface PermissionCatalog {
  presets: PermissionPreset[];
  defaultPreset: string;
  defaultSandbox: string;
  defaultApprove: string;
}

export interface SetPermissionRequest {
  preset: string;
  confirm: boolean;
}

export interface PermissionChangeSeqs {
  sandbox?: number;
  approve?: number;
}

export interface SetPermissionResponse {
  sessionId: string;
  preset: string;
  sandbox: string;
  approve: string;
  seqs: PermissionChangeSeqs;
}

export interface DeleteSessionResponse {
  sessionId: string;
  deleted: boolean;
}

export interface ArchiveSessionRequest {
  reason: string;
}

export interface ArchiveSessionResponse {
  sessionId: string;
  archived: boolean;
  seq: number;
}

export interface RenameSessionRequest {
  title: string;
}

export interface RenameSessionResponse {
  sessionId: string;
  title: string;
  seq: number;
}

export interface RegenerateTitleResponse {
  sessionId: string;
  title: string;
  seq: number;
}

export interface CommandRequest {
  command: string;
}

export interface CommandResponse {
  sessionId: string;
  command: string;
  name: string;
  seq: number;
}

export interface FeedbackRequest {
  targetSeq: number;
  rating: string;
  note?: string;
}

export interface FeedbackResponse {
  sessionId: string;
  targetSeq: number;
  rating: string;
  seq: number;
}

export interface CreateSessionResponse {
  session: SessionSummary;
  lastSeq: number;
}

export interface ForkSessionRequest {
  atSeq: number;
}

export interface EventsPage {
  sessionId: string;
  from: number;
  to: number;
  lastSeq: number;
  events: unknown[];
  nextAfter: number;
  types?: string[];
}

export interface Attachment {
  kind: string;
  path?: string;
  data?: string;
  mediaType?: string;
  name?: string;
}

export interface PostMessageRequest {
  text: string;
  attachments?: Attachment[];
  plan: boolean;
  mode?: string;
}

export interface FileWriteRequest {
  path: string;
  text: string;
  expectedSha256?: string;
}

export interface FileRevertRequest {
  path: string;
}

export interface AttachmentRef {
  kind: string;
  id?: string;
  mediaType?: string;
  name?: string;
  bytes: number;
  path?: string;
}

export interface PostMessageResponse {
  seq: number;
  accepted: boolean;
  deduplicated: boolean;
}

export interface SteerRequest {
  text: string;
}

export interface SteerResponse {
  seq: number;
  accepted: boolean;
  deduplicated: boolean;
}

export interface CancelResponse {
  cancelled: boolean;
  seq: number;
}

export interface ApprovalDecisionRequest {
  decision: string;
  note?: string;
}

export interface ApprovalDecisionResponse {
  approvalId: string;
  decision: string;
  seq: number;
}

export interface APIError {
  code: string;
  message: string;
  details?: unknown;
}

export interface ErrorResponse {
  error: APIError;
}

export interface StreamSession {
  id: string;
  createdAt: number;
  updatedAt: number;
  status: string;
  lastSeq: number;
  turns: number;
  workspace: string;
  model: string;
}

export interface SnapshotFrame {
  kind: string;
  protocol: number;
  lastSeq: number;
  session: StreamSession;
}

export interface EventFrame {
  kind: string;
  protocol: number;
  event: unknown;
}

export interface DeltaFrame {
  kind: string;
  protocol: number;
  turn: number;
  step: number;
  seq: number;
  text: string;
  reasoning?: string;
}

export interface ErrorFrame {
  kind: string;
  protocol: number;
  fatal: boolean;
  error: APIError;
}

export interface PongFrame {
  kind: string;
  protocol: number;
}

export interface PingFrame {
  kind: string;
}

export interface TerminalRunFrame {
  kind: string;
  command: string;
  cwd?: string;
}

export interface TerminalCancelFrame {
  kind: string;
}

export interface TerminalStartFrame {
  kind: string;
  protocol: number;
  command: string;
  cwd: string;
}

export interface TerminalOutputFrame {
  kind: string;
  protocol: number;
  stream: string;
  text: string;
}

export interface TerminalExitFrame {
  kind: string;
  protocol: number;
  exitCode: number;
  durationMs: number;
  cancelled: boolean;
  stdoutTail: string;
  stderrTail: string;
}

export interface TerminalDeniedFrame {
  kind: string;
  protocol: number;
  reason: string;
}

export interface PtyInputFrame {
  kind: string;
  text: string;
}

export interface PtyResizeFrame {
  kind: string;
  cols: number;
  rows: number;
}

export interface PtyKillFrame {
  kind: string;
}

export interface PtyReadyFrame {
  kind: string;
  protocol: number;
  pid: number;
  cwd: string;
  cols: number;
  rows: number;
}

export interface PtyOutputFrame {
  kind: string;
  protocol: number;
  data: string;
}

export interface PtyExitFrame {
  kind: string;
  protocol: number;
  exitCode: number;
}

export interface PtyDeniedFrame {
  kind: string;
  protocol: number;
  reason: string;
}

export interface MemoryEntry {
  v: number;
  seq: number;
  id: string;
  ts: number;
  scope: string;
  workspace: string;
  text: string;
  supersedes?: string;
  sourceSession?: string;
  confidence?: number;
  expiresAt?: number;
  kind?: MemoryKind;
}

export interface MemoryRecord {
  entry: MemoryEntry;
  state: MemoryRecordState;
  supersededBy?: string;
  forgottenAt?: number;
  expiredAt?: number;
  detail: string;
}

export interface MemoryReview {
  scope: string;
  workspace: string;
  current: MemoryRecord[];
  history: MemoryRecord[];
  path: string;
}

export interface MemoryExplainEntry {
  entry: MemoryEntry;
  rank: number;
  score: number;
  matchedTerms: string[];
  reasons: MemoryRecallReason[];
}

export interface MemoryExplain {
  scope: string;
  workspace: string;
  query: string;
  order: string;
  entries: MemoryExplainEntry[];
}

export interface MemoryForgetRow {
  v: number;
  seq: number;
  id: string;
  ts: number;
  scope: string;
  workspace: string;
  forget: string;
}

export interface MemoryList {
  entries: MemoryEntry[];
  path: string;
}

export interface MemoryRememberRequest {
  scope: string;
  workspace: string;
  text: string;
  sourceSession?: string;
  confidence?: number;
  kind?: string;
  ttlSeconds?: number;
}

export interface MemoryForgetRequest {
  id: string;
}

export interface ForgottenMemory {
  id: string;
  seq: number;
  text: string;
  keptId: string;
  keptSeq: number;
  keptText: string;
}

export interface MemoryCompactReport {
  dryRun: boolean;
  considered: number;
  kept: number;
  forgotten: ForgottenMemory[];
  path: string;
}

export interface MemoryCompactRequest {
  scope: string;
  workspace: string;
  dryRun: boolean;
}

export interface MemoryPurgeRequest {
  scope: string;
  workspace: string;
  dryRun: boolean;
}

export interface MemoryPurgeReport {
  scope: string;
  workspace: string;
  dryRun: boolean;
  removed: number;
  rowsRemoved: number;
  kept: number;
  path: string;
}

export interface SearchReport {
  query: string;
  sessions: number;
  truncated: boolean;
  hits: SearchHit[];
  diagnostics?: string[];
}

export interface SearchHit {
  sessionId: string;
  title: string;
  seq: number;
  type: string;
  snippet: string;
  turn: number;
}

export interface PlanItem {
  text: string;
  status: string;
}

export interface Plan {
  todos: PlanItem[];
  updatedAtSeq: number;
}

export interface ActivityCall {
  callId: string;
  tool: string;
  state: string;
  turn: number;
  seq: number;
}

export interface Activity {
  calls: ActivityCall[];
}

