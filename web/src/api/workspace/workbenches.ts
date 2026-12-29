// The workbench routes: which capability packs this process offers, starting a
// session under one, and changing the pack a live session runs under.
//
//   GET  /api/workbenches
//   POST /api/sessions                  {workspace, model?, workbench?}
//   POST /api/sessions/{id}/workbench   {workbench}  + Idempotency-Key
//
// Rules inherited from api/workspace/workbench.ts:
//
//   * The transport is client.ts, never a second fetch wrapper: the error
//     envelope, the protocol-version echo and the Bearer header are decided in
//     one place, so an unknown pack reaches the caller as an ApiError carrying
//     details.known rather than as a bare 400.
//   * The answers are parsed, not cast. These routes are newer than the frozen
//     protocol module, so a partial answer degrades to an empty catalog instead
//     of handing a component undefined.
//   * The helpers take no client, so the client is module-level and injectable:
//     production leaves it unset and gets one built from the tab's token (or
//     from nothing, which leaves the HttpOnly cookie to authenticate); tests
//     point it at a fake fetch.
//
// Two facts the shapes alone do not say:
//
//   * Creating a session needs no Idempotency-Key (api.md 4.3). A switch does
//     (4.25): without one the server answers 428, and a replayed key answers
//     200 with the body of the row it already appended.
//   * The catalog carries no prompt body. A browser picks a pack; it does not
//     read the instructions the model will be given.

import { captureToken, AgentClient } from '../core/client';
import type { PluginImportReply, PluginImportRequest } from '../core/client';
import type {
  CreateSessionRequest,
  CreateSessionResponse,
  SessionSummary,
  SwitchWorkbenchResponse,
  PluginCatalog,
  WorkbenchDetail,
  WorkbenchDraft,
  WorkbenchInfo,
  WorkbenchPluginsConfig,
  WorkbenchPluginsDraft,
} from '../core/types';
import type { MutationReply } from '../control/capabilityAdmin';

let injected: AgentClient | null = null;
let fallback: AgentClient | null = null;

/** Point these helpers at a client, or pass null to restore the default. */
export function setWorkbenchesClient(client: AgentClient | null): void {
  injected = client;
}

function http(): AgentClient {
  if (injected !== null) return injected;
  fallback ??= new AgentClient({ token: captureToken() });
  return fallback;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function count(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

function strings(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((entry): entry is string => typeof entry === 'string')
    : [];
}

/**
 * One pack, or null when the entry cannot be selected at all.
 *
 * A missing slug is the one fatal defect: every route that names a pack names
 * it by slug, so an entry without one is a card nobody can click. Everything
 * else falls back to a value the card can still draw.
 */
export function parseInfo(value: unknown): WorkbenchInfo | null {
  const row = asRecord(value);
  if (row === null) return null;
  const slug = text(row.slug).trim();
  if (slug === '') return null;
  const name = text(row.name);
  const dock = text(row.dock);
  const model = text(row.model);
  return {
    slug,
    name: name === '' ? slug : name,
    description: text(row.description),
    emoji: text(row.emoji),
    dock: dock === '' ? 'none' : dock,
    tabs: strings(row.tabs),
    tools: strings(row.tools),
    deny: strings(row.deny),
    mcp: strings(row.mcp),
    skills: strings(row.skills),
    experts: strings(row.experts),
    ...(model === '' ? {} : { model }),
    builtin: row.builtin === true,
    path: text(row.path),
  };
}

/** The packs a process offers, plus the approval choices it exposes. */
export interface CatalogOptions {
  packs: WorkbenchInfo[];
  approvals: string[];
  defaultApprove: string;
}

/**
 * The packs and create-time options this process offers.
 *
 * A missing `approvals` array is not a failure: an older server did not expose
 * the choice, and the caller then omits `approve` rather than inventing one.
 */
export async function catalogOptions(): Promise<CatalogOptions> {
  const value = await http().getJson<unknown>('/api/workbenches');
  const body = asRecord(value);
  const rows = body === null ? null : body.workbenches;
  const packs: WorkbenchInfo[] = [];
  if (Array.isArray(rows)) {
    for (const row of rows) {
      const info = parseInfo(row);
      if (info !== null) packs.push(info);
    }
  }
  const approvals = body === null ? [] : strings(body.approvals);
  const defaultApprove = body === null ? '' : text(body.defaultApprove);
  return { packs, approvals, defaultApprove };
}

/** The packs this process offers, in the order it listed them. */
export async function catalog(): Promise<WorkbenchInfo[]> {
  return (await catalogOptions()).packs;
}

/**
 * Start a session, or null when the answer cannot be navigated to.
 *
 * null is not a failure the server reported — those arrive as ApiError. It is
 * an answer this client cannot read, and the caller says so rather than
 * guessing an id.
 */
export async function createSession(
  request: CreateSessionRequest,
): Promise<CreateSessionResponse | null> {
  const value = await http().createSession(request);
  const body = asRecord(value);
  if (body === null) return null;
  const session = asRecord(body.session);
  if (session === null || text(session.id) === '') return null;
  // SessionSummary is a frozen protocol shape mirrored in api/core/types.ts, and the
  // server is its authority. The guard above is on the one member navigation
  // needs, so a partial answer cannot send the tab to an empty route.
  return { session: session as unknown as SessionSummary, lastSeq: count(body.lastSeq) };
}

/** Switch the pack of one session. Same null rule as createSession. */
export async function switchWorkbench(
  sessionId: string,
  slug: string,
): Promise<SwitchWorkbenchResponse | null> {
  const value = await http().switchWorkbench(sessionId, slug);
  const body = asRecord(value);
  if (body === null) return null;
  const workbench = text(body.workbench);
  if (workbench === '') return null;
  const answered = text(body.sessionId);
  const from = text(body.from);
  return {
    sessionId: answered === '' ? sessionId : answered,
    workbench,
    ...(from === '' ? {} : { from }),
    seq: count(body.seq),
  };
}

/** One definition, including the prompt body the catalog never ships. */
export async function workbenchDetail(slug: string): Promise<WorkbenchDetail> {
  return http().workbench(slug);
}

/** Create a definition; the server returns the file it actually wrote. */
export async function createWorkbench(draft: WorkbenchDraft): Promise<WorkbenchDetail> {
  return http().createWorkbench(draft);
}

/** Save an existing definition. The slug must match the URL. */
export async function saveWorkbench(
  slug: string,
  draft: WorkbenchDraft,
): Promise<WorkbenchDetail> {
  return http().updateWorkbench(slug, draft);
}

/** Delete one user definition; built-in packs are refused server-side. */
export async function removeWorkbench(slug: string): Promise<MutationReply> {
  return http().deleteWorkbench(slug);
}

/** One mode's external plugin configuration (`plugins.json`) for the graphical editor. */
export async function workbenchPlugins(slug: string): Promise<WorkbenchPluginsConfig> {
  const api = http();
  if (!api.workbenchPlugins) {
    throw new Error('mode plugin configuration is not available in this client');
  }
  return api.workbenchPlugins(slug);
}

/** Replace one mode's plugin configuration; the server validates and writes `plugins.json`. */
export async function saveWorkbenchPlugins(
  slug: string,
  draft: WorkbenchPluginsDraft,
): Promise<WorkbenchPluginsConfig> {
  const api = http();
  if (!api.saveWorkbenchPlugins) {
    throw new Error('mode plugin configuration is not available in this client');
  }
  return api.saveWorkbenchPlugins(slug, draft);
}

/** The host's plugin catalog: built-in modules, installed packages and UI panels. */
export async function pluginCatalog(): Promise<PluginCatalog> {
  const api = http();
  if (!api.plugins) {
    throw new Error('plugin catalog is not available in this client');
  }
  return api.plugins();
}

/** Rescan modes and plugins and publish a fresh capability epoch to the next turn. */
export async function reloadPluginCatalog(): Promise<PluginCatalog> {
  const api = http();
  if (!api.reloadPlugins) {
    throw new Error('plugin reload is not available in this client');
  }
  return api.reloadPlugins();
}

/** Preview or install a local plugin package through `/api/plugins/import`. */
export async function importPlugin(request: PluginImportRequest): Promise<PluginImportReply> {
  const api = http();
  if (!api.importPlugin) {
    throw new Error('plugin import is not available in this client');
  }
  return api.importPlugin(request);
}

/** Toggle one process/market plugin in `config.json` `plugins.enabled`. */
export async function setPluginEnabled(
  name: string,
  enabled: boolean,
  trustNativeUi = false,
): Promise<MutationReply> {
  const api = http();
  if (!api.setPluginEnabled) {
    throw new Error('plugin toggling is not available in this client');
  }
  if (trustNativeUi) return api.setPluginEnabled(name, enabled, true);
  return api.setPluginEnabled(name, enabled);
}

/** Call one tool on an installed process plugin on behalf of its panel. */
export async function callPluginTool(
  name: string,
  tool: string,
  args: Record<string, unknown>,
): Promise<{ output: string; isError: boolean }> {
  const api = http();
  if (!api.callPlugin) {
    throw new Error('plugin tool calls are not available in this client');
  }
  return api.callPlugin(name, tool, args);
}
