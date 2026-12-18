import { t as tx } from '../../i18n';
// The subagent tree of one session, as `GET /api/sessions/{id}/subagents` serves it.
//
// Two projections are joined on the server: the parent's `subagent/catalog`
// rows give the shape, and each child's own log gives the timing. The browser
// must not recompute either — it would then be a second owner of the same fact
// and the two would drift.
//
// Everything here is defensive on purpose. The route is newer than the frozen
// protocol module, so an older server answers 404 and a partial one may omit
// members; a panel that raised on either would read as a broken session screen.
// A child the server could not classify keeps its diagnostic and is rendered
// with it rather than dropped: "this child's log is corrupt" is information,
// and hiding the row would make it look like a child that never existed.

export interface SubagentTiming {
  settledMs: number;
  active: boolean;
  lastTurnCompleted?: number;
  turns: number;
}

export interface SubagentDiagnostic {
  kind: string;
  detail: string;
}

export interface SubagentReceipt {
  answer?: string;
  evidence?: { file?: string; line?: number; note?: string }[];
  tried?: string[];
  open?: string[];
  next?: string;
}

export interface SubagentRow {
  sessionId: string;
  name?: string;
  mode: string;
  label?: string;
  path: string;
  depth: number;
  timing?: SubagentTiming;
  /** The child's last accepted structured submission; what the parent acts on. */
  receipt?: SubagentReceipt;
  diagnostic?: SubagentDiagnostic;
  children: SubagentRow[];
}

export interface SubagentTree {
  session: string;
  count: number;
  subagents: SubagentRow[];
}

/**
 * Optional handoff sheet attached under the prompt, the same shape the parent's
 * `subagent` tool takes. The server renders it into the child's first user
 * message; empty fields are omitted.
 */
export interface SubagentBrief {
  goal?: string;
  context?: string;
  files?: string[];
  constraints?: string[];
  avoid?: string[];
  done?: string;
}

export interface SubagentSpawnRequest {
  prompt: string;
  label?: string;
  /**
   * `one-shot` ends the child's log when its turn finishes, so nothing can be
   * appended afterwards. `continuable` keeps the log open, which is what lets a
   * follow-up prompt resume a child that was interrupted or ran out of budget.
   */
  mode?: 'one-shot' | 'continuable';
  /**
   * Builtin tool names the child may use, or the presets `read-only`, `none`,
   * `all`. Omitted means the server default (`read-only`); `[]` means no tools.
   */
  tools?: string[];
  brief?: SubagentBrief;
}

export interface SubagentSpawnAccepted {
  session: string;
  child: string;
  name: string;
  accepted: boolean;
  log: string;
}

export function parseSpawnAccepted(value: unknown): SubagentSpawnAccepted | null {
  if (typeof value !== 'object' || value === null) return null;
  const body = value as Record<string, unknown>;
  if (body.accepted !== true) return null;
  const text = (raw: unknown): string => (typeof raw === 'string' ? raw : '');
  const child = text(body.child);
  if (child === '') return null;
  return {
    session: text(body.session),
    child,
    name: text(body.name),
    accepted: true,
    log: text(body.log),
  };
}

const EMPTY_TREE: SubagentTree = { session: '', count: 0, subagents: [] };

function optionalString(value: unknown): string | undefined {
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function optionalNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

function parseTiming(value: unknown): SubagentTiming | undefined {
  if (typeof value !== 'object' || value === null) return undefined;
  const record = value as Record<string, unknown>;
  const settledMs = optionalNumber(record['settledMs']);
  const turns = optionalNumber(record['turns']);
  if (settledMs === undefined || turns === undefined) return undefined;
  const timing: SubagentTiming = {
    settledMs,
    active: record['active'] === true,
    turns,
  };
  const lastTurnCompleted = optionalNumber(record['lastTurnCompleted']);
  if (lastTurnCompleted !== undefined) timing.lastTurnCompleted = lastTurnCompleted;
  return timing;
}

function parseDiagnostic(value: unknown): SubagentDiagnostic | undefined {
  if (typeof value !== 'object' || value === null) return undefined;
  const record = value as Record<string, unknown>;
  const kind = optionalString(record['kind']);
  if (kind === undefined) return undefined;
  return { kind, detail: optionalString(record['detail']) ?? '' };
}

function stringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === 'string' && item.trim() !== '');
}

/**
 * A receipt is whatever the child submitted, so an unknown server shape must
 * degrade to "no receipt" rather than to a half-filled card: a blank `answer`
 * that was never written is worse than no card at all.
 */
function parseReceipt(value: unknown): SubagentReceipt | undefined {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  const receipt: SubagentReceipt = {};
  const answer = optionalString(record['answer']);
  if (answer !== undefined) receipt.answer = answer;
  const next = optionalString(record['next']);
  if (next !== undefined) receipt.next = next;
  const tried = stringList(record['tried']);
  if (tried.length > 0) receipt.tried = tried;
  const open = stringList(record['open']);
  if (open.length > 0) receipt.open = open;
  if (Array.isArray(record['evidence'])) {
    const evidence: { file?: string; line?: number; note?: string }[] = [];
    for (const item of record['evidence']) {
      if (typeof item !== 'object' || item === null) continue;
      const entry = item as Record<string, unknown>;
      const line = optionalNumber(entry['line']);
      const note = optionalString(entry['note']);
      const file = optionalString(entry['file']);
      if (file === undefined && note === undefined && line === undefined) continue;
      evidence.push({
        ...(file === undefined ? {} : { file }),
        ...(line === undefined ? {} : { line }),
        ...(note === undefined ? {} : { note }),
      });
    }
    if (evidence.length > 0) receipt.evidence = evidence;
  }
  return Object.keys(receipt).length === 0 ? undefined : receipt;
}

function parseRow(value: unknown): SubagentRow | null {
  if (typeof value !== 'object' || value === null) return null;
  const record = value as Record<string, unknown>;
  const sessionId = optionalString(record['sessionId']);
  if (sessionId === undefined) return null;
  const children: SubagentRow[] = [];
  const raw = record['children'];
  if (Array.isArray(raw)) {
    for (const item of raw) {
      const row = parseRow(item);
      if (row !== null) children.push(row);
    }
  }
  const row: SubagentRow = {
    sessionId,
    mode: optionalString(record['mode']) ?? 'unknown',
    path: optionalString(record['path']) ?? sessionId,
    depth: optionalNumber(record['depth']) ?? 1,
    children,
  };
  const name = optionalString(record['name']);
  if (name !== undefined) row.name = name;
  const label = optionalString(record['label']);
  if (label !== undefined) row.label = label;
  const timing = parseTiming(record['timing']);
  if (timing !== undefined) row.timing = timing;
  const receipt = parseReceipt(record['receipt']);
  if (receipt !== undefined) row.receipt = receipt;
  const diagnostic = parseDiagnostic(record['diagnostic']);
  if (diagnostic !== undefined) row.diagnostic = diagnostic;
  return row;
}

/**
 * The child's latest accepted receipt, read straight from its own events.
 *
 * The tree route already carries `receipt`, but the inline chat keeps polling
 * events: a receipt submitted during this visit must show up without a second
 * round trip. Same rule as the server — only an accepted `structured_output`
 * submission counts, and the last one wins on a continuable child.
 */
export function receiptOfEvents(
  events: readonly { type: string; payload?: unknown }[],
): SubagentReceipt | undefined {
  const calls = new Map<string, unknown>();
  const accepted: string[] = [];
  for (const event of events) {
    const payload = event.payload;
    if (typeof payload !== 'object' || payload === null) continue;
    const record = payload as Record<string, unknown>;
    if (record['tool'] !== 'structured_output') continue;
    const callId = optionalString(record['callId']);
    if (callId === undefined) continue;
    if (event.type === 'tool/call') calls.set(callId, record['args']);
    else if (event.type === 'tool/result' && record['ok'] === true) accepted.push(callId);
  }
  for (let index = accepted.length - 1; index >= 0; index -= 1) {
    const found = parseReceipt(calls.get(accepted[index]!));
    if (found !== undefined) return found;
  }
  return undefined;
}

/** Decode the answer. Anything unrecognisable degrades to an empty tree. */
export function parseTree(value: unknown): SubagentTree {
  if (typeof value !== 'object' || value === null) return { ...EMPTY_TREE };
  const record = value as Record<string, unknown>;
  const subagents: SubagentRow[] = [];
  const raw = record['subagents'];
  if (Array.isArray(raw)) {
    for (const item of raw) {
      const row = parseRow(item);
      if (row !== null) subagents.push(row);
    }
  }
  return {
    session: optionalString(record['session']) ?? '',
    count: optionalNumber(record['count']) ?? countRows(subagents),
    subagents,
  };
}

function countRows(rows: readonly SubagentRow[]): number {
  let total = 0;
  for (const row of rows) total += 1 + countRows(row.children);
  return total;
}

/**
 * Depth-first order, one entry per row. The tree is rendered flat because a
 * nested list buys nothing a left margin does not, and flattening keeps the
 * row keys stable.
 */
export function flatten(rows: readonly SubagentRow[]): SubagentRow[] {
  const out: SubagentRow[] = [];
  for (const row of rows) {
    out.push(row);
    out.push(...flatten(row.children));
  }
  return out;
}

/** `1.5 s` / `420 ms` — how long a child took, from the log, not from a timer. */
export function formatSettled(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return '—';
  if (ms < 1000) return `${String(Math.round(ms))} ms`;
  const seconds = ms / 1000;
  return seconds >= 10 ? `${String(Math.round(seconds))} s` : `${seconds.toFixed(1)} s`;
}

/** `one-shot` / `continuable` in the language the rest of the UI speaks. */
export function modeLabel(mode: string): string {
  if (mode === 'continuable') return tx('可持续对话');
  if (mode === 'one-shot') return tx('一次性');
  return mode;
}

/** The one-line state of a child: working, finished, or unreadable. */
export function describeState(row: SubagentRow): string {
  if (row.diagnostic !== undefined) {
    return `${row.diagnostic.kind}${row.diagnostic.detail === '' ? '' : `: ${row.diagnostic.detail}`}`;
  }
  const timing = row.timing;
  if (timing === undefined) return tx("dyn.6ef4f1027e");
  if (timing.active) return tx("dyn.1a4ee2913c");
  return tx("dyn.91c6a0a5cd", { v1: formatSettled(timing.settledMs), v2: String(timing.turns) });
}