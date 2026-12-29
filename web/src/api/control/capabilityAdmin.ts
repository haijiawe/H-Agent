// The write half of the capabilities section: skills on disk and MCP entries in
// config.json. Both are owned by the CLI; this module only types what the server
// answers, and refuses to invent an entry the server did not send.

export interface SkillEntry {
  name: string;
  description: string;
  root: string;
  dir: string;
  path: string;
  enabled: boolean;
}

export interface SkillsReport {
  roots: string[];
  skills: SkillEntry[];
  warnings: string[];
  skipped: string[];
}

export interface SkillAdvanced {
  argumentHint: string;
  userInvocable: boolean | null;
  disableModelInvocation: boolean | null;
  context: string;
  paths: string[];
  allowedTools: string;
  license: string;
  compatibility: string;
}

export interface SkillDetail {
  name: string;
  description: string;
  body: string;
  root: string;
  dir: string;
  path: string;
  enabled: boolean;
  advanced: SkillAdvanced;
}

export interface McpEntry {
  name: string;
  transport: string;
  command: string[];
  url: string;
  env: string[];
  headers: Record<string, string>;
  timeoutMs: number;
  allowedTools: string[];
  deniedTools: string[];
  oauth: boolean;
  enabled: boolean;
  complete: boolean;
  problem: string;
}

export interface McpReport {
  servers: McpEntry[];
}

export interface McpTool {
  name: string;
  description: string;
  /** False when the server entry's allow/deny lists hide this tool. */
  allowed: boolean;
}

export interface McpProbeReply {
  name: string;
  ok: boolean;
  status: string;
  serverName: string;
  serverVersion: string;
  error: string;
  tools: McpTool[];
  elapsedMs: number;
}

export interface McpLogEntry {
  at: string;
  server: string;
  transport: string;
  source: string;
  status: string;
  ok: boolean;
  toolCount: number;
  hiddenTools: number;
  error: string;
}

export interface McpLogReport {
  entries: McpLogEntry[];
}

export interface McpOAuthStatus {
  name: string;
  configured: boolean;
  authorized: boolean;
  expiresAt: number;
  tokenPath: string;
  error: string;
}

export interface MutationReply {
  name: string;
  enabled: boolean;
  message: string;
}

export interface SkillInstallRequest {
  from: string;
  rename?: string;
  force?: boolean;
}

export interface SkillCreateRequest {
  name: string;
  description: string;
  body?: string;
  root?: string;
}

export interface SkillOpenRequest {
  target: 'file' | 'folder';
}

export interface SkillOpenReply {
  name: string;
  target: string;
  path: string;
  opened: boolean;
  message: string;
}

export interface SkillUpdateRequest {
  description: string;
  /** The markdown after the frontmatter; omitted leaves the body alone. */
  body?: string;
  /** Non-empty moves the directory and frontmatter name together. */
  newName?: string;
  /** Omitted leaves optional frontmatter fields alone. */
  advanced?: SkillAdvanced;
}

export interface SkillRootsUpdateRequest {
  roots: string[];
}

export interface McpInstallRequest {
  name: string;
  transport?: string;
  command?: string[];
  url?: string;
  env?: string[];
  headers?: Record<string, string>;
  timeoutMs?: number;
}

export interface McpImportCandidate {
  id: string;
  name: string;
  project: string;
  transport: string;
  command: string[];
  url: string;
  disabled: boolean;
  blocked: boolean;
  reason: string;
}

export interface McpImportSource {
  kind: string;
  label: string;
  path: string;
  /** `missing`, `unreadable` or `read`. */
  state: string;
  error: string;
  servers: McpImportCandidate[];
}

export interface McpImportScan {
  sources: McpImportSource[];
}

export interface McpImportRequest {
  from: string;
  ids: string[];
}

export interface McpImportSkip {
  name: string;
  reason: string;
}

export interface McpImportReply {
  imported: string[];
  skipped: McpImportSkip[];
  message: string;
}

export interface McpUpdateRequest {
  name: string;
  /** Non-empty moves the entry key after a conflict check. */
  newName?: string;
  transport?: string;
  command?: string[];
  url?: string;
  env?: string[];
  headers?: Record<string, string>;
  timeoutMs?: number;
  allowedTools?: string[];
  deniedTools?: string[];
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function strings(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((item): item is string => typeof item === 'string')
    : [];
}

function pairs(value: unknown): Record<string, string> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return {};
  const out: Record<string, string> = {};
  for (const [key, item] of Object.entries(value as Record<string, unknown>)) {
    if (typeof item === 'string') out[key] = item;
  }
  return out;
}

function count(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? Math.max(0, value) : 0;
}

function optionalBool(value: unknown): boolean | null {
  return typeof value === 'boolean' ? value : null;
}

function parseAdvanced(value: unknown): SkillAdvanced {
  const row = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  return {
    argumentHint: text(row.argumentHint),
    userInvocable: optionalBool(row.userInvocable),
    disableModelInvocation: optionalBool(row.disableModelInvocation),
    context: text(row.context),
    paths: strings(row.paths),
    allowedTools: text(row.allowedTools),
    license: text(row.license),
    compatibility: text(row.compatibility),
  };
}

export function parseSkills(value: unknown): SkillsReport {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  const skills: SkillEntry[] = [];
  for (const raw of Array.isArray(body.skills) ? body.skills : []) {
    if (typeof raw !== 'object' || raw === null) continue;
    const row = raw as Record<string, unknown>;
    const name = text(row.name);
    if (name === '') continue;
    skills.push({
      name,
      description: text(row.description),
      root: text(row.root),
      dir: text(row.dir),
      path: text(row.path),
      enabled: row.enabled !== false,
    });
  }
  return {
    roots: strings(body.roots),
    skills,
    warnings: strings(body.warnings),
    skipped: strings(body.skipped),
  };
}

export function parseSkillDetail(value: unknown): SkillDetail | null {
  if (typeof value !== 'object' || value === null) return null;
  const row = value as Record<string, unknown>;
  const name = text(row.name);
  if (name === '') return null;
  return {
    name,
    description: text(row.description),
    body: text(row.body),
    root: text(row.root),
    dir: text(row.dir),
    path: text(row.path),
    enabled: row.enabled !== false,
    advanced: parseAdvanced(row.advanced),
  };
}

export function parseMcpImportScan(value: unknown): McpImportScan {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('服务端没有返回可导入的 MCP 来源');
  }
  const root = value as Record<string, unknown>;
  const rawSources = Array.isArray(root.sources) ? root.sources : [];
  const sources: McpImportSource[] = rawSources
    .filter((item): item is Record<string, unknown> => typeof item === 'object' && item !== null)
    .map((item) => {
      const rawServers = Array.isArray(item.servers) ? item.servers : [];
      const servers: McpImportCandidate[] = rawServers
        .filter((server): server is Record<string, unknown> => typeof server === 'object' && server !== null)
        .map((server) => ({
          id: text(server.id),
          name: text(server.name),
          project: text(server.project),
          transport: text(server.transport),
          command: strings(server.command),
          url: text(server.url),
          disabled: server.disabled === true,
          blocked: server.blocked === true,
          reason: text(server.reason),
        }));
      return {
        kind: text(item.kind),
        label: text(item.label),
        path: text(item.path),
        state: text(item.state),
        error: text(item.error),
        servers,
      };
    });
  return { sources };
}

export function parseMcpImportReply(value: unknown): McpImportReply | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  const row = value as Record<string, unknown>;
  if (!Array.isArray(row.imported)) return null;
  const rawSkipped = Array.isArray(row.skipped) ? row.skipped : [];
  const skipped: McpImportSkip[] = rawSkipped
    .filter((item): item is Record<string, unknown> => typeof item === 'object' && item !== null)
    .map((item) => ({ name: text(item.name), reason: text(item.reason) }));
  return {
    imported: strings(row.imported),
    skipped,
    message: text(row.message),
  };
}

export function parseMcp(value: unknown): McpReport {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  const servers: McpEntry[] = [];
  for (const raw of Array.isArray(body.servers) ? body.servers : []) {
    if (typeof raw !== 'object' || raw === null) continue;
    const row = raw as Record<string, unknown>;
    const name = text(row.name);
    if (name === '') continue;
    servers.push({
      name,
      transport: text(row.transport),
      command: strings(row.command),
      url: text(row.url),
      env: strings(row.env),
      headers: pairs(row.headers),
      timeoutMs: count(row.timeoutMs),
      allowedTools: strings(row.allowedTools),
      deniedTools: strings(row.deniedTools),
      oauth: row.oauth === true,
      enabled: row.enabled !== false,
      complete: row.complete === true,
      problem: text(row.problem),
    });
  }
  return { servers };
}

export function parseMcpProbe(value: unknown): McpProbeReply | null {
  if (typeof value !== 'object' || value === null) return null;
  const row = value as Record<string, unknown>;
  const name = text(row.name);
  if (name === '') return null;
  const tools: McpTool[] = [];
  for (const raw of Array.isArray(row.tools) ? row.tools : []) {
    if (typeof raw !== 'object' || raw === null) continue;
    const tool = raw as Record<string, unknown>;
    const toolName = text(tool.name);
    if (toolName === '') continue;
    tools.push({
        name: toolName,
        description: text(tool.description),
        allowed: tool.allowed !== false,
      });
  }
  return {
    name,
    ok: row.ok === true,
    status: text(row.status),
    serverName: text(row.serverName),
    serverVersion: text(row.serverVersion),
    error: text(row.error),
    tools,
    elapsedMs: count(row.elapsedMs),
  };
}

export function parseMcpLog(value: unknown): McpLogReport | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  const row = value as Record<string, unknown>;
  const entries: McpLogEntry[] = [];
  for (const raw of Array.isArray(row.entries) ? row.entries : []) {
    if (typeof raw !== 'object' || raw === null) continue;
    const entry = raw as Record<string, unknown>;
    const server = text(entry.server);
    if (server === '') continue;
    entries.push({
      at: text(entry.at),
      server,
      transport: text(entry.transport),
      source: text(entry.source),
      status: text(entry.status),
      ok: entry.ok === true,
      toolCount: count(entry.toolCount),
      hiddenTools: count(entry.hiddenTools),
      error: text(entry.error),
    });
  }
  return { entries };
}

export function parseMcpOAuth(value: unknown): McpOAuthStatus | null {
  if (typeof value !== 'object' || value === null) return null;
  const row = value as Record<string, unknown>;
  const name = text(row.name);
  if (name === '') return null;
  return {
    name,
    configured: row.configured === true,
    authorized: row.authorized === true,
    expiresAt: count(row.expiresAt),
    tokenPath: text(row.tokenPath),
    error: text(row.error),
  };
}

export function parseMutation(value: unknown): MutationReply | null {
  if (typeof value !== 'object' || value === null) return null;
  const body = value as Record<string, unknown>;
  const name = text(body.name);
  if (name === '') return null;
  return { name, enabled: body.enabled === true, message: text(body.message) };
}
