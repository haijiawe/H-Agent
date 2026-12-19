// Projection: Event[] (+ pending deltas) → transcript rows.
//
// Rows exist for rendering, not for truth: everything here is derived from the
// log and can be rebuilt at any time (AGENTS.md law 1). The virtualizer needs a
// stable key per row, and a streamed turn must not change the key of rows above
// it, so a tool call and its result share one `tool:<callId>` row, and an
// approval request and decision share one `approval:<approvalId>` row.
//
// The default branch is generic on purpose: an unknown event type becomes an
// `event` row that prints its type, seq and payload (events-v1.md §6 — an old
// reader must survive a new log). A known type that the transcript does not
// need to draw at this size (step/start, llm/call, …) folds into a compact meta
// row unless verbose mode is on.
//
// A `context/compressed` block is a note about the transcript, not a turn: its
// row names the seq range and the summary, and the rows inside that range stay
// on screen marked `foldedBy` — the operator has to be able to see what the
// model was not sent, so a block never deletes or reorders a row.

import type { ApprovalDecision } from '../../api/core/types';
import type { Event, EventEnvelope } from '../../api/core/events';
import type { PendingDelta } from '../../api/core/stream';
import type { ProcessDetail } from '../preferences/preferences';

export interface RowBase {
  /** Stable identity across appends and prepends: the virtualizer keys on it. */
  key: string;
  seq: number;
  ts: number;
  /**
   * blockId of the compressed block that hid this row's seq from the model, set
   * by {@link RowAccumulator.setBlocks}. Absent means no block covers the row.
   */
  foldedBy?: string;
}

export interface UserAttachment {
  /** Blob id for an uploaded image/audio/video/diff; absent for a workspace file. */
  id?: string;
  /** The wire kind, kept so an image does not get drawn as a file card. */
  kind: 'file' | 'image' | 'audio' | 'video' | 'diff';
  name?: string;
  /** Workspace-relative path for `file` references. */
  path?: string;
  bytes: number;
  mediaType?: string;
}

export interface UserRow extends RowBase {
  kind: 'user';
  text: string;
  attachments: number;
  /** What the operator attached, as the log recorded it: a name and a size. */
  attachmentLabels: string[];
  /**
   * The same references with enough structure to draw an image. Older rows and
   * test fixtures may omit it; a message without this stays text-only.
   */
  attachmentItems?: UserAttachment[];
}

/**
 * What the provider reported for one model call. Every field is optional on
 * purpose: a provider that does not report usage must not be shown as zero
 * tokens, because zero is a claim and silence is not (events-v1.md §4.4).
 */
export interface AssistantUsage {
  inputTokens?: number;
  outputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  /**
   * The miss half of `inputTokens` (events-v1.md §4.0.15). Absent when the
   * provider reported no input count: missing is not zero, and a provider that
   * reports everything as cached writes a real zero here.
   */
  uncachedInputTokens?: number;
}

export interface AssistantRow extends RowBase {
  kind: 'assistant';
  text: string;
  /** True while text is still a delta and not yet backed by an event. */
  streaming: boolean;
  stopReason?: string;
  partial?: boolean;
  /** The writer marked a cancelled partial answer as interrupted. */
  interrupted?: boolean;
  /**
   * The model's reasoning for this step, verbatim (events-v1.md §4.0.15). Kept
   * apart from `text` because a thought is not an answer, and never merged
   * into it: the transcript shows one as a disclosure and the other as prose.
   */
  reasoning?: string;
  /** Provider-reported token counts. Absent when the event carried none. */
  usage?: AssistantUsage;
  /** How long the call took, in ms, as the writer recorded it. */
  durationMs?: number;
  /**
   * Ms from the request start to the first output delta (events-v1.md
   * §4.0.20). Absent means the writer could not measure a first token; the
   * decode speed must stay blank rather than treating the whole call as decode.
   */
  firstTokenMs?: number;
}

export interface ToolRow extends RowBase {
  kind: 'tool';
  callId: string;
  tool: string;
  args: unknown;
  /** Undefined until the result event arrives. */
  output?: string;
  ok?: boolean;
  truncated: boolean;
  /** Machine error code from the result, when the tool failed. */
  errorCode?: string;
  meta?: unknown;
  done: boolean;
  /**
   * Wall time between the call and its result, when both events carried a
   * usable timestamp. It is an observation from the log, not a budget: absent
   * means the writer could not make the two ends meet across a page.
   */
  durationMs?: number;
}

export interface ApprovalRow extends RowBase {
  kind: 'approval';
  approvalId: string;
  callId: string;
  tool: string;
  args: unknown;
  reason?: string;
  decision?: ApprovalDecision;
  note?: string;
}

/** One command a person ran in the IDE terminal, before the model ever sees it. */
export interface TerminalRow extends RowBase {
  kind: 'terminal';
  command: string;
  cwd?: string;
  decision?: string;
  denyReason?: string;
  done: boolean;
  exitCode?: number;
  durationMs?: number;
  cancelled?: boolean;
  stdoutTail?: string;
  stderrTail?: string;
  message?: string;
}

/**
 * What one request actually carried. The system prompt itself is not copied
 * per request; `systemText` is filled from `session/system` (written by a
 * resident loop whose HTTP-created `session/start` could not know the pack
 * prompt) or from `session/start.system` on CLI-created logs. `systemBytes`/
 * `systemFingerprint` stay here so a reader can tell two requests apart without
 * paying for the prompt twice.
 */
export interface RequestContextRow extends RowBase {
  kind: 'context';
  provider?: string;
  model?: string;
  messages?: number;
  tools?: number;
  temperature?: number;
  maxTokens?: number;
  /** The model window the operator stated; absent means nobody did. */
  contextWindow?: number;
  systemBytes?: number;
  systemFingerprint?: string;
  systemText?: string;
  systemTruncated?: boolean;
  /** Tool-table fingerprint, when the writer recorded one. */
  toolsFingerprint?: string;
  /** Bytes in the serialised tool table, when the writer recorded them. */
  toolsBytes?: number;
  /** Old tool results this request dropped, and the bytes they gave back. */
  pruned?: number;
  prunedBytes?: number;
  /** The operator asked for a trim and the line's policy refused it. */
  pruneBlocked?: boolean;
  /** Cache policy the loop actually used; absent on logs older than the field. */
  cacheMode?: string;
  cacheScope?: string;
  cacheRewrite?: boolean;
}

/** One slash command the surface accepted; rendered as a command node. */
export interface CommandRunRow extends RowBase {
  kind: 'command';
  command: string;
  name: string;
  outcome: string;
}

/**
 * One line a long task reported about itself. It is a note in the reading
 * column, not a message: the model never saw it, so it must not look like one.
 */
export interface ProgressRow extends RowBase {
  kind: 'progress';
  text: string;
  /** 0-100; absent when the work has no countable end. */
  percent?: number;
}

/** A compaction transaction bracket; summary/error rows remain their own notes. */
export interface CompactionTxnRow extends RowBase {
  kind: 'compaction';
  compactionPhase: 'start' | 'error' | 'end';
  from?: number;
  to?: number;
  ok?: boolean;
  reason?: string;
  message?: string;
}

export interface SummaryRow extends RowBase {
  kind: 'summary';
  text: string;
  from?: number;
  to?: number;
}

/**
 * A `context/compressed` note: for this window only, the model was sent
 * `summary` instead of the records in seq `from..to` inclusive (events-v1.md
 * §4.0.3). The hidden rows are still on screen, marked `foldedBy`.
 */
export interface CompressedRow extends RowBase {
  kind: 'compressed';
  /** 32 hex chars when the writer followed the contract; `''` when it did not. */
  blockId: string;
  /** First hidden seq, inclusive. Absent when the payload did not carry one. */
  from?: number;
  /** Last hidden seq, inclusive. Absent when the payload did not carry one. */
  to?: number;
  /** The replacement text: what the model reads instead of the range. */
  summary: string;
  /** How many projected messages fell in the range, when the writer said. */
  messages?: number;
  /** True when the payload cannot describe a complete block: shown, never dropped. */
  incomplete: boolean;
  /** What is wrong with the payload, for the operator. Absent when complete. */
  problem?: string;
}

/**
 * A compressed block as the transcript needs it: a closed, usable seq range.
 * Built by {@link compressedBlocks} from the log, which is the only source.
 */
export interface CompressedBlock {
  blockId: string;
  /** First hidden seq, inclusive. */
  from: number;
  /** Last hidden seq, inclusive. */
  to: number;
  /** The seq of the event that wrote the block. */
  seq: number;
  /**
   * True when `to` is past the highest seq this reader has seen. The range is
   * then still open here: the writer covered records this window has not been
   * sent yet, so rows that arrive later inside the range get marked too (see
   * `compressedBlocks`). Not an error, and not worth a banner.
   */
  toBeyondHead: boolean;
  messages?: number;
}

export interface ErrorRow extends RowBase {
  kind: 'error';
  message: string;
  code?: string;
  retryable?: boolean;
}

export interface TurnRow extends RowBase {
  kind: 'turn';
  turn: number;
  phase: 'start' | 'end';
  reason?: string;
}

/** The generic fallback: any type the transcript has no renderer for. */
export interface EventRow extends RowBase {
  kind: 'event';
  type: string;
  payload: unknown;
  /** Known types folded out of the main transcript in compact mode. */
  folded: boolean;
}

export type Row =
  | UserRow
  | AssistantRow
  | TerminalRow
  | RequestContextRow
  | CommandRunRow
  | ProgressRow
  | ToolRow
  | ApprovalRow
  | SummaryRow
  | CompactionTxnRow
  | CompressedRow
  | ErrorRow
  | TurnRow
  | EventRow;

export interface ProjectionOptions {
  /** Show step/start, step/end, llm/call and session/* rows. Default false. */
  verbose?: boolean;
}

function payloadOf(event: EventEnvelope): Record<string, unknown> {
  const payload: unknown = event.payload;
  return typeof payload === 'object' && payload !== null && !Array.isArray(payload)
    ? (payload as Record<string, unknown>)
    : {};
}

function str(value: unknown): string | undefined {
  return typeof value === 'string' ? value : undefined;
}

function num(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

/** `tool/result.meta.durationMs` is the tool's own measurement; it wins over the
 * timestamp gap, which is only what the two log rows can prove. */
function metaDurationMs(value: unknown): number | undefined {
  if (typeof value !== 'object' || value === null) return undefined;
  const duration = num((value as Record<string, unknown>)['durationMs']);
  return duration !== undefined && duration >= 0 ? duration : undefined;
}

/** A seq in the shape the log writes it: a safe integer of at least 1. */
function seqNumber(value: unknown): number | undefined {
  const parsed = num(value);
  if (parsed === undefined || !Number.isSafeInteger(parsed) || parsed < 1) {
    return undefined;
  }
  return parsed;
}

/** `name (12 KB)`, or `image (12 KB)` when the client sent no name. */
function attachmentLabel(entry: unknown): string {
  const item = attachmentOf(entry);
  if (item === null) return 'attachment';
  const name = item.name ?? item.path ?? item.kind;
  return item.bytes === 0 ? name : `${name} (${formatBytes(item.bytes)})`;
}

/** A log attachment reference, with every member optional except kind. */
function attachmentOf(entry: unknown): UserAttachment | null {
  if (typeof entry !== 'object' || entry === null) return null;
  const record = entry as Record<string, unknown>;
  const kind = record['kind'];
  if (
    kind !== 'file' &&
    kind !== 'image' &&
    kind !== 'audio' &&
    kind !== 'video' &&
    kind !== 'diff'
  ) {
    return null;
  }
  const bytes = num(record['bytes']);
  if (bytes === undefined || bytes < 0) return null;
  const id = str(record['id']);
  const name = str(record['name']);
  const path = str(record['path']);
  const mediaType = str(record['mediaType']);
  return {
    kind,
    bytes,
    ...(id === undefined ? {} : { id }),
    ...(name === undefined ? {} : { name }),
    ...(path === undefined ? {} : { path }),
    ...(mediaType === undefined ? {} : { mediaType }),
  };
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${String(bytes)} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function seqOf(event: EventEnvelope): number {
  return typeof event.seq === 'number' ? event.seq : 0;
}

function tsOf(event: EventEnvelope): number {
  return typeof event.ts === 'number' ? event.ts : 0;
}

function genericRow(event: EventEnvelope, folded: boolean): EventRow {
  return {
    kind: 'event',
    key: `evt:${String(seqOf(event))}`,
    seq: seqOf(event),
    ts: tsOf(event),
    type: event.type,
    payload: event.payload,
    folded,
  };
}

/** One event → zero or one primary row (mergeable rows are handled by caller). */
/** Token counts from an `assistant/message` payload, dropping anything unreadable. */
function usageOf(value: unknown): AssistantUsage | undefined {
  if (typeof value !== 'object' || value === null) return undefined;
  const record = value as Record<string, unknown>;
  const usage: AssistantUsage = {};
  let saw = false;
  for (const key of ['inputTokens', 'outputTokens', 'cacheReadTokens', 'cacheWriteTokens', 'uncachedInputTokens'] as const) {
    const count = record[key];
    if (typeof count === 'number' && Number.isFinite(count) && count >= 0) {
      usage[key] = count;
      saw = true;
    }
  }
  return saw ? usage : undefined;
}

export function rowFromEvent(
  event: EventEnvelope,
  options: ProjectionOptions = {},
  sessionSystem?: { text: string; truncated: boolean },
): Row | null {
  const payload = payloadOf(event);
  const base = {
    key: `evt:${String(seqOf(event))}`,
    seq: seqOf(event),
    ts: tsOf(event),
  };
  const verbose = options.verbose === true;

  switch (event.type) {
    case 'session/system':
      // The body is attached to the request rows that follow; showing it as a
      // standalone step would duplicate the same prompt in the transcript.
      return null;
    case 'user/message': {
      // The log records metadata, not bodies: `id` names a file in the data
      // directory's blob store. A row therefore shows what was attached, never
      // the bytes themselves — those would be a base64 copy of every upload in
      // every reader's memory.
      const refs = Array.isArray(payload['attachments']) ? (payload['attachments'] as unknown[]) : [];
      const items = refs.map((entry) => attachmentOf(entry)).filter((item): item is UserAttachment => item !== null);
      const labels = refs.map((entry) => attachmentLabel(entry));
      return {
        ...base,
        kind: 'user',
        text: str(payload['text']) ?? '',
        attachments: refs.length,
        attachmentLabels: labels,
        attachmentItems: items,
      };
    }
    case 'assistant/message': {
      const usage = usageOf(payload['usage']);
      const duration = payload['durationMs'];
      const firstToken = payload['firstTokenMs'];
      return {
        ...base,
        kind: 'assistant',
        text: str(payload['text']) ?? '',
        streaming: false,
        ...(str(payload['stopReason']) === undefined ? {} : { stopReason: str(payload['stopReason']) }),
        ...(typeof payload['reasoning'] === 'string' && payload['reasoning'].trim() !== ''
          ? { reasoning: payload['reasoning'] }
          : {}),
        ...(typeof payload['partial'] === 'boolean' ? { partial: payload['partial'] } : {}),
        ...(payload['interrupted'] === true ? { interrupted: true } : {}),
        ...(usage === undefined ? {} : { usage }),
        ...(typeof duration === 'number' && Number.isFinite(duration) && duration >= 0 ? { durationMs: duration } : {}),
        ...(typeof firstToken === 'number' && Number.isFinite(firstToken) && firstToken >= 0
          ? { firstTokenMs: firstToken }
          : {}),
      };
    }
    case 'terminal/run': {
      const command = str(payload['command']) ?? '';
      const cwd = str(payload['cwd']) || undefined;
      return {
        ...base,
        kind: 'terminal',
        command,
        ...(cwd === undefined ? {} : { cwd }),
        ...(str(payload['decision']) === undefined ? {} : { decision: str(payload['decision']) }),
        ...(str(payload['reason']) === undefined ? {} : { denyReason: str(payload['reason']) }),
        done: false,
      };
    }
    case 'terminal/end': {
      const command = str(payload['command']) ?? '';
      const cwd = str(payload['cwd']) || undefined;
      const exitCode = num(payload['exitCode']);
      const durationMs = num(payload['durationMs']);
      return {
        ...base,
        key: `terminal:end:${String(seqOf(event))}`,
        kind: 'terminal',
        command,
        ...(cwd === undefined ? {} : { cwd }),
        done: true,
        ...(exitCode === undefined ? {} : { exitCode }),
        ...(durationMs === undefined ? {} : { durationMs }),
        ...(payload['cancelled'] === true ? { cancelled: true } : {}),
        ...(str(payload['stdoutTail']) === undefined ? {} : { stdoutTail: str(payload['stdoutTail']) }),
        ...(str(payload['stderrTail']) === undefined ? {} : { stderrTail: str(payload['stderrTail']) }),
        ...(str(payload['message']) === undefined ? {} : { message: str(payload['message']) }),
      };
    }
    case 'command/run': {
      const command = str(payload['command']) ?? '';
      const name = str(payload['name']) ?? command.replace(/^\//, '');
      if (command === '' || name === '') return genericRow(event, verbose);
      return {
        ...base,
        kind: 'command',
        command,
        name,
        outcome: str(payload['outcome']) ?? 'handled',
      };
    }
    case 'request/context': {
      const messages = num(payload['messages']);
      const tools = num(payload['tools']);
      const temperature = num(payload['temperature']);
      const maxTokens = num(payload['maxTokens']);
      const contextWindow = num(payload['contextWindow']);
      const systemBytes = num(payload['systemBytes']);
      const toolsFingerprint = str(payload['toolsFingerprint']);
      const toolsBytes = num(payload['toolsBytes']);
      const pruned = num(payload['pruned']);
      const prunedBytes = num(payload['prunedBytes']);
      const cacheMode = str(payload['cacheMode']);
      const cacheScope = str(payload['cacheScope']);
      return {
        ...base,
        kind: 'context',
        ...(str(payload['provider']) === undefined ? {} : { provider: str(payload['provider']) }),
        ...(str(payload['model']) === undefined ? {} : { model: str(payload['model']) }),
        ...(messages === undefined ? {} : { messages }),
        ...(tools === undefined ? {} : { tools }),
        ...(temperature === undefined ? {} : { temperature }),
        ...(maxTokens === undefined ? {} : { maxTokens }),
        ...(contextWindow === undefined ? {} : { contextWindow }),
        ...(systemBytes === undefined ? {} : { systemBytes }),
        ...(str(payload['systemFingerprint']) === undefined
          ? {}
          : { systemFingerprint: str(payload['systemFingerprint']) }),
        ...(toolsFingerprint === undefined ? {} : { toolsFingerprint }),
        ...(toolsBytes === undefined ? {} : { toolsBytes }),
        ...(pruned === undefined ? {} : { pruned }),
        ...(prunedBytes === undefined ? {} : { prunedBytes }),
        ...(typeof payload['pruneBlocked'] === 'boolean' ? { pruneBlocked: payload['pruneBlocked'] } : {}),
        ...(cacheMode === undefined ? {} : { cacheMode }),
        ...(cacheScope === undefined ? {} : { cacheScope }),
        ...(typeof payload['cacheRewrite'] === 'boolean' ? { cacheRewrite: payload['cacheRewrite'] } : {}),
        ...(sessionSystem === undefined
          ? {}
          : { systemText: sessionSystem.text, systemTruncated: sessionSystem.truncated }),
      };
    }
    case 'compaction/start': {
      const from = seqNumber(payload['from']);
      const to = seqNumber(payload['to']);
      return {
        ...base,
        kind: 'compaction',
        compactionPhase: 'start',
        ...(from === undefined ? {} : { from }),
        ...(to === undefined ? {} : { to }),
      };
    }
    case 'compaction/summary-error':
      return {
        ...base,
        kind: 'compaction',
        compactionPhase: 'error',
        ...(str(payload['reason']) === undefined ? {} : { reason: str(payload['reason']) }),
        ...(str(payload['message']) === undefined ? {} : { message: str(payload['message']) }),
      };
    case 'compaction/end':
      return {
        ...base,
        kind: 'compaction',
        compactionPhase: 'end',
        ...(typeof payload['ok'] === 'boolean' ? { ok: payload['ok'] } : {}),
        ...(str(payload['reason']) === undefined ? {} : { reason: str(payload['reason']) }),
      };
    case 'tool/call':
      return {
        ...base,
        kind: 'tool',
        key: `tool:${str(payload['callId']) ?? base.key}`,
        callId: str(payload['callId']) ?? '',
        tool: str(payload['tool']) ?? 'tool',
        args: payload['args'],
        truncated: false,
        done: false,
      };
    case 'tool/result': {
      const durationMs = metaDurationMs(payload['meta']);
      return {
        ...base,
        kind: 'tool',
        key: `tool:${str(payload['callId']) ?? base.key}`,
        callId: str(payload['callId']) ?? '',
        tool: str(payload['tool']) ?? 'tool',
        args: undefined,
        output: str(payload['output']) ?? '',
        ok: payload['ok'] === true,
        truncated: payload['truncated'] === true,
        ...(str(payload['code']) === undefined ? {} : { errorCode: str(payload['code']) }),
        ...(payload['meta'] === undefined ? {} : { meta: payload['meta'] }),
        ...(durationMs === undefined ? {} : { durationMs }),
        done: true,
      };
    }
    case 'progress/update': {
      const text = str(payload['text'])?.trim();
      if (text === undefined || text === '') return null;
      const percent = num(payload['percent']);
      return {
        ...base,
        kind: 'progress',
        text,
        ...(percent !== undefined && percent >= 0 && percent <= 100 ? { percent } : {}),
      };
    }
    case 'approval/request':
      return {
        ...base,
        kind: 'approval',
        key: `approval:${str(payload['approvalId']) ?? base.key}`,
        approvalId: str(payload['approvalId']) ?? '',
        callId: str(payload['callId']) ?? '',
        tool: str(payload['tool']) ?? 'tool',
        args: payload['args'],
        ...(str(payload['reason']) === undefined ? {} : { reason: str(payload['reason']) }),
      };
    case 'approval/decision':
      return {
        ...base,
        kind: 'approval',
        key: `approval:${str(payload['approvalId']) ?? base.key}`,
        approvalId: str(payload['approvalId']) ?? '',
        callId: str(payload['callId']) ?? '',
        tool: str(payload['tool']) ?? 'tool',
        args: undefined,
        ...(payload['decision'] === 'allow' || payload['decision'] === 'deny'
          ? { decision: payload['decision'] }
          : {}),
        ...(str(payload['note']) === undefined ? {} : { note: str(payload['note']) }),
      };
    case 'context/compressed': {
      // §4.0.3: blockId, from, to (inclusive seq), summary, optional messages.
      // Payload schemas are descriptive, not enforced (§4), and this window may
      // also be reading a log written by a newer harness, so every field is
      // optional here. A block that cannot describe itself still becomes a row:
      // it prints what it could not read and says `incomplete`, because a
      // silently dropped block would hide the fact that rows are hidden.
      const blockId = str(payload['blockId']) ?? '';
      const summary = str(payload['summary']);
      const from = seqNumber(payload['from']);
      const to = seqNumber(payload['to']);
      const messages = num(payload['messages']);
      const problems: string[] = [];
      if (blockId === '') problems.push('no blockId');
      if (from === undefined) problems.push('no from seq');
      if (to === undefined) problems.push('no to seq');
      if (from !== undefined && to !== undefined && from > to) {
        problems.push('from is after to');
      }
      if (summary === undefined || summary === '') problems.push('no summary');
      return {
        ...base,
        kind: 'compressed',
        blockId,
        ...(from === undefined ? {} : { from }),
        ...(to === undefined ? {} : { to }),
        summary: summary ?? '',
        ...(messages === undefined ? {} : { messages }),
        incomplete: problems.length > 0,
        ...(problems.length === 0 ? {} : { problem: problems.join(', ') }),
      };
    }
    case 'compaction/summary': {
      const replaces = payload['replaces'];
      const range =
        typeof replaces === 'object' && replaces !== null
          ? (replaces as { from?: unknown; to?: unknown })
          : {};
      const from = num(range.from);
      const to = num(range.to);
      return {
        ...base,
        kind: 'summary',
        text: str(payload['summary']) ?? '',
        ...(from === undefined ? {} : { from }),
        ...(to === undefined ? {} : { to }),
      };
    }
    case 'error':
      return {
        ...base,
        kind: 'error',
        message: str(payload['message']) ?? 'error',
        ...(str(payload['code']) === undefined ? {} : { code: str(payload['code']) }),
        ...(typeof payload['retryable'] === 'boolean' ? { retryable: payload['retryable'] } : {}),
      };
    case 'turn/start':
      return {
        ...base,
        kind: 'turn',
        turn: num(payload['number']) ?? (event.turn ?? 0),
        phase: 'start',
      };
    case 'turn/end':
      return {
        ...base,
        kind: 'turn',
        turn: event.turn ?? 0,
        phase: 'end',
        ...(str(payload['reason']) === undefined ? {} : { reason: str(payload['reason']) }),
      };
    default:
      // step/start, step/end, llm/call, session/start, session/end and every
      // type this build has never heard of land here, and are folded unless
      // verbose mode asks for them.
      return genericRow(event, !verbose);
  }
}

/** True when the two rows describe the same identity (callId / approvalId). */
function mergeKey(row: Row): string | null {
  if (row.kind === 'tool') return `tool:${row.callId}`;
  if (row.kind === 'approval') return `approval:${row.approvalId}`;
  return null;
}

/** Merge a `terminal/end` into the unfinished `terminal/run` it closes. */
function mergeTerminal(existing: TerminalRow, incoming: TerminalRow): TerminalRow {
  return {
    ...existing,
    done: true,
    ...(incoming.exitCode === undefined ? {} : { exitCode: incoming.exitCode }),
    ...(incoming.durationMs === undefined ? {} : { durationMs: incoming.durationMs }),
    ...(incoming.cancelled === true ? { cancelled: true } : {}),
    ...(incoming.stdoutTail === undefined ? {} : { stdoutTail: incoming.stdoutTail }),
    ...(incoming.stderrTail === undefined ? {} : { stderrTail: incoming.stderrTail }),
    ...(incoming.message === undefined ? {} : { message: incoming.message }),
  };
}

/** Fold a compaction error/end into the open start row; one transaction, one row. */
function mergeCompaction(existing: CompactionTxnRow, incoming: CompactionTxnRow): CompactionTxnRow {
  return {
    ...existing,
    compactionPhase: incoming.compactionPhase === 'end' ? 'end' : 'error',
    ...(incoming.reason === undefined ? {} : { reason: incoming.reason }),
    ...(incoming.message === undefined ? {} : { message: incoming.message }),
    ...(incoming.ok === undefined ? {} : { ok: incoming.ok }),
  };
}

/** True when an end row names the same command and working directory. */
function sameTerminal(existing: TerminalRow, incoming: TerminalRow): boolean {
  if (existing.command !== incoming.command) return false;
  return existing.cwd === undefined || incoming.cwd === undefined || existing.cwd === incoming.cwd;
}

function mergeRows(existing: Row, incoming: Row): Row {
  if (existing.kind === 'tool' && incoming.kind === 'tool') {    const merged: ToolRow = {
      ...existing,
      // A result row carries the authoritative output; a late call row must
      // not erase it, so only fill the fields the result brought.
      args: existing.args === undefined ? incoming.args : existing.args,
      ...(incoming.output === undefined ? {} : { output: incoming.output }),
      ...(incoming.ok === undefined ? {} : { ok: incoming.ok }),
      truncated: existing.truncated || incoming.truncated,
      ...(incoming.errorCode === undefined ? {} : { errorCode: incoming.errorCode }),
      ...(incoming.meta === undefined ? {} : { meta: incoming.meta }),
      done: existing.done || incoming.done,
      // Call and result share a row. The tool's own `meta.durationMs` is the
      // measurement; the timestamp gap is only a fallback for logs that did not
      // record one. A non-positive gap is left out rather than rendered as a
      // fake "0 ms" measurement.
      ...(incoming.durationMs !== undefined
        ? { durationMs: incoming.durationMs }
        : incoming.ts > existing.ts
          ? { durationMs: incoming.ts - existing.ts }
          : {}),
    };
    return merged;
  }
  if (existing.kind === 'approval' && incoming.kind === 'approval') {
    const merged: ApprovalRow = {
      ...existing,
      args: existing.args === undefined ? incoming.args : existing.args,
      ...(incoming.decision === undefined ? {} : { decision: incoming.decision }),
      ...(incoming.note === undefined ? {} : { note: incoming.note }),
    };
    return merged;
  }
  return incoming;
}

/**
 * The compressed blocks written in these events, sorted by `from`.
 *
 * O(events): a single walk for the highest seq and a single walk for the
 * blocks, never a rescan per block, so the store can call this on every flush
 * (the same cost as `latestToolNames`).
 *
 * A block whose payload does not describe a usable range (`from`/`to` missing,
 * inverted, non-integer) is left out: a note that cannot say what it hides must
 * not hide anything. Its row still renders, marked `incomplete`.
 *
 * `headSeq` is the highest seq this reader has been sent — the store passes the
 * stream's `lastSeq`, which knows about seqs no event has described yet.
 */
export function compressedBlocks(
  events: readonly Event[],
  headSeq?: number,
): CompressedBlock[] {
  return blocksFromScan(collectBlocks(emptyBlockScan(), events, headSeq));
}

/**
 * What a transcript reader has already walked for compressed blocks.
 *
 * The store publishes once per animation frame, and the log only ever grows, so
 * re-walking it every frame is work that grows with the session and never
 * shrinks: at 100k events that was 100k row decodes per frame for a handful of
 * blocks. This keeps the walk's result and how far it got, so a flush costs the
 * events that arrived since the last one.
 */
export interface BlockScan {
  /** Ranges found so far, sorted by `from`. */
  ranges: BlockRange[];
  /** How many of the reader's events have been walked. */
  scanned: number;
  /** Highest seq seen, including the stream's own head. */
  head: number;
}

/** A block without the reader-relative `toBeyondHead` judgement. */
export type BlockRange = Omit<CompressedBlock, 'toBeyondHead'>;

export function emptyBlockScan(): BlockScan {
  return { ranges: [], scanned: 0, head: 0 };
}

/**
 * Extend a scan with the events it has not walked yet.
 *
 * `scan.scanned` indexes into the reader's event array, which only grows — the
 * stream machine pushes onto it and never reassigns. If that ever changes, an
 * `events` shorter than `scan.scanned` starts the walk again instead of keeping
 * a stale tail.
 */
export function collectBlocks(
  scan: BlockScan,
  events: readonly Event[],
  headSeq?: number,
): BlockScan {
  const reset = events.length < scan.scanned;
  const ranges = reset ? [] : scan.ranges;
  let head = reset ? 0 : scan.head;
  if (typeof headSeq === 'number' && Number.isFinite(headSeq) && headSeq > head) {
    head = headSeq;
  }
  let added = false;
  for (let index = reset ? 0 : scan.scanned; index < events.length; index += 1) {
    const event = events[index];
    if (event === undefined) continue;
    const seq = seqOf(event);
    if (seq > head) head = seq;
    if (event.type !== 'context/compressed') continue;
    const row = rowFromEvent(event);
    if (row === null || row.kind !== 'compressed') continue;
    const { from, to } = row;
    if (from === undefined || to === undefined || from > to) continue;
    ranges.push({
      blockId: row.blockId,
      from,
      to,
      seq: row.seq,
      ...(row.messages === undefined ? {} : { messages: row.messages }),
    });
    added = true;
  }
  if (added) ranges.sort((left, right) => left.from - right.from || left.to - right.to);
  return { ranges, scanned: events.length, head };
}

/**
 * The blocks a scan describes, with `toBeyondHead` judged against its own head.
 *
 * Kept separate from {@link collectBlocks} because the head grows after a block
 * was found: a range that ran past the reader's events stops doing so once those
 * events arrive, and a cached `true` would then be stale forever.
 */
export function blocksFromScan(scan: BlockScan): CompressedBlock[] {
  return scan.ranges.map((range) => ({
    ...range,
    toBeyondHead: range.to > scan.head,
  }));
}

/**
 * The block hiding `seq`, if any. `blocks` comes from {@link compressedBlocks}:
 * sorted by `from`, and non-overlapping per §4.0.3 invariant 2, so one binary
 * search finds the only candidate — O(log blocks), and the accumulator only
 * asks when its block list changes, not per row per frame.
 *
 * A log that breaks the no-overlap invariant falls back to a scan, so a bad
 * writer cannot make a hidden row look as if the model was sent it.
 */
export function blockHiding(
  seq: number,
  blocks: readonly CompressedBlock[],
): CompressedBlock | undefined {
  let low = 0;
  let high = blocks.length - 1;
  let candidate: CompressedBlock | undefined;
  while (low <= high) {
    const middle = (low + high) >> 1;
    const block = blocks[middle];
    if (block === undefined) break;
    if (block.from <= seq) {
      candidate = block;
      low = middle + 1;
    } else {
      high = middle - 1;
    }
  }
  if (candidate !== undefined && seq <= candidate.to) return candidate;
  return blocks.find((block) => block.from <= seq && seq <= block.to);
}

/** A copy of `row` carrying `blockId` as its fold mark, or no mark at all. */
function foldRow<T extends RowBase>(row: T, blockId: string | undefined): T {
  const marked: T = { ...row };
  if (blockId === undefined) {
    delete marked.foldedBy;
  } else {
    marked.foldedBy = blockId;
  }
  return marked;
}

/**
 * Project a full transcript. Used on first paint, on resync and by the tests;
 * the streaming path appends through RowAccumulator instead.
 */
export function projectRows(
  events: readonly Event[],
  deltas: readonly PendingDelta[] = [],
  options: ProjectionOptions = {},
): Row[] {
  const accumulator = new RowAccumulator(options);
  accumulator.rebuild(events);
  accumulator.setBlocks(compressedBlocks(events));
  accumulator.setDeltas(deltas);
  return accumulator.rows;
}

/**
 * Incremental projection for the streaming path: one event appended per frame
 * costs O(1) amortized, not a re-projection of the whole transcript.
 *
 * Event rows and delta rows are kept apart so a delta can never end up above an
 * event: a delta describes a seq the server has not committed yet, so it always
 * trails the transcript, and the next event simply appends to the event list.
 */
export class RowAccumulator {
  private eventRows: Row[] = [];
  private deltaRows: AssistantRow[] = [];
  private composed: Row[] | null = null;
  private composedKeys: string[] | null = null;
  private readonly options: ProjectionOptions;
  private position = new Map<string, number>();
  private blocks: readonly CompressedBlock[] = [];
  private blockSignature = '';
  private sessionSystem: { text: string; truncated: boolean } | undefined;

  constructor(options: ProjectionOptions = {}) {
    this.options = options;
  }

  /** Event rows followed by the streaming rows, cached until something moves. */
  get rows(): Row[] {
    if (this.composed === null) {
      this.composed = this.deltaRows.length === 0 ? this.eventRows : [...this.eventRows, ...this.deltaRows];
    }
    return this.composed;
  }

  rebuild(events: readonly Event[]): void {
    this.eventRows = [];
    this.position = new Map<string, number>();
    this.composed = null;
    this.composedKeys = null;
    this.blockSignature = '';
    this.sessionSystem = undefined;
    for (const event of events) this.push(event);
    this.setBlocks(this.blocks);
  }

  /**
   * Mark the rows the model was not sent, from the block list the store rebuilt
   * for this flush.
   *
   * The whole pass is O(rows) and only runs when the block set moved; a row is
   * cloned only when its mark actually changes, so a memoized row view keeps its
   * identity while nothing about the fold changed. Rows are never removed: the
   * mark says "the model did not get this", it does not hide it from the
   * operator.
   */
  setBlocks(blocks: readonly CompressedBlock[]): void {
    const signature = blocks
      .map((block) => `${block.blockId}:${String(block.from)}:${String(block.to)}`)
      .join(';');
    if (signature === this.blockSignature) return;
    this.blockSignature = signature;
    this.blocks = blocks;
    for (let at = 0; at < this.eventRows.length; at += 1) {
      const row = this.eventRows[at];
      if (row === undefined) continue;
      // A compressed row is a note about the log, not a record the model was
      // ever sent, so a range that happens to contain it does not mark it: a
      // note that hides itself reads as a bug, not as information.
      if (row.kind === 'compressed') continue;
      const desired = blockHiding(row.seq, blocks)?.blockId;
      if (row.foldedBy !== desired) this.eventRows[at] = foldRow(row, desired);
    }
    this.composed = null;
  }

  /** Apply one event; returns the event-row index that changed (new or merged). */
  push(event: Event): number {
    // `session/start` carries the prompt on CLI-created logs; an HTTP-created
    // log gets `session/system` from the resident loop before its first request.
    // Keep it beside the projector so request rows can show the real body without
    // copying it into every request event.
    if (event.type === 'session/start' || event.type === 'session/system') {
      const payload = payloadOf(event);
      const text = str(payload['system']);
      this.sessionSystem = text === undefined || text === ''
        ? undefined
        : { text, truncated: payload['systemTruncated'] === true };
    } else if (event.type === 'workbench/switch') {
      // A switch rebuilds the host with a new pack prompt, and the log records
      // only the slug, not the new body. Keeping the old prompt beside a new
      // fingerprint would show text the model no longer receives; drop it and
      // let the request row say the body is not on the log.
      this.sessionSystem = undefined;
    }
    const row = rowFromEvent(event, this.options, this.sessionSystem);
    if (row === null) return -1;
    this.composed = null;
    this.composedKeys = null;
    if (row.kind === 'terminal' && row.done) {
      for (let at = this.eventRows.length - 1; at >= 0; at -= 1) {
        const existing = this.eventRows[at];
        if (existing === undefined || existing.kind !== 'terminal' || existing.done) continue;
        if (!sameTerminal(existing, row)) continue;
        this.eventRows[at] = mergeTerminal(existing, row);
        this.markRow(at);
        return at;
      }
    }
    if (row.kind === 'compaction' && row.compactionPhase !== 'start') {
      for (let at = this.eventRows.length - 1; at >= 0; at -= 1) {
        const existing = this.eventRows[at];
        if (existing === undefined || existing.kind !== 'compaction') continue;
        if (existing.compactionPhase === 'end') continue;
        this.eventRows[at] = mergeCompaction(existing, row);
        this.markRow(at);
        return at;
      }
    }
    const identity = mergeKey(row);
    if (identity !== null) {
      const at = this.position.get(identity);
      if (at !== undefined) {
        const existing = this.eventRows[at];
        if (existing !== undefined) this.eventRows[at] = mergeRows(existing, row);
        this.markRow(at);
        return at;
      }
      this.position.set(identity, this.eventRows.length);
    }
    this.eventRows.push(row);
    const inserted = this.eventRows.length - 1;
    this.markRow(inserted);
    return inserted;
  }

  /**
   * Fold one event row, if the current block list covers it. Cheap enough for
   * the push path (O(log blocks)) and the reason `setBlocks` can skip its whole
   * pass when nothing about the blocks moved: a row that arrives inside a range
   * that is still open is marked here, without re-walking the transcript.
   */
  private markRow(at: number): void {
    if (this.blocks.length === 0) return;
    const row = this.eventRows[at];
    if (row === undefined) return;
    // A compressed row is a note about the log, not a record the model was ever
    // sent, so a range that happens to contain it does not mark it.
    if (row.kind === 'compressed') return;
    const desired = blockHiding(row.seq, this.blocks)?.blockId;
    if (row.foldedBy !== desired) this.eventRows[at] = foldRow(row, desired);
  }

  /**
   * Replace the advisory delta rows. A delta that is already backed by an event
   * is not in this list: StreamMachine drops it when the event lands.
   */
  setDeltas(deltas: readonly PendingDelta[]): void {
    this.composed = null;
    this.composedKeys = null;
    this.deltaRows = deltas.map((delta) => {
      const row: AssistantRow = {
        kind: 'assistant',
        key: `delta:${String(delta.turn)}:${String(delta.step)}`,
        seq: delta.seq,
        ts: 0,
        text: delta.text,
        streaming: true,
        ...(delta.reasoning === '' ? {} : { reasoning: delta.reasoning }),
      };
      // A delta normally sits past every block, but a block whose `to` runs past
      // the head covers seqs this window has not been sent yet — including the
      // streaming text. Marking it keeps the deltas as honest as the rows below.
      const block = blockHiding(delta.seq, this.blocks);
      return block === undefined ? row : foldRow(row, block.blockId);
    });
  }

  /** Row keys in render order, for the virtualizer. Stable while rows are. */
  rowKeys(): string[] {
    if (this.composedKeys !== null) return this.composedKeys;
    const keys = new Array<string>(this.eventRows.length + this.deltaRows.length);
    let at = 0;
    for (const row of this.eventRows) {
      keys[at] = row.key;
      at += 1;
    }
    for (const row of this.deltaRows) {
      keys[at] = row.key;
      at += 1;
    }
    this.composedKeys = keys;
    return keys;
  }
}
/**
 * 过程可见性三档下，这一行画不画。
 *
 * 这是**视图**判断，不是投影判断：rows 数组永远不因为换档而变短，切回 verbose 时
 * 一行不少——用户丢掉的过程记录无法从界面恢复，而重画一行是免费的。投影只回答
 * 「日志里有什么」，这里只回答「这一档看不看它」。
 *
 * 三档的边界是三种读者问的不同问题：
 *
 * - brief：会话里「我说了什么、它回了什么、有什么要我动手」。tool 卡、turn 页脚、
 *   压缩摘要都是过程，收起来。
 * - standard（默认）：再加上工具卡与轮结束页脚——读代码的人要知道它跑了什么、这一
 *   轮在哪结束。event（step/start、llm/call、未知类型……）与 summary 仍是过程，
 *   留到 verbose。turn/start 也算 event：它和上一条 turn/end 说的是同一件事。
 * - verbose：今天的全部行为，包含未知事件（法则 2：未知事件是数据，必须能看见）。
 */
export function rowVisibleAtDetail(row: Row, detail: ProcessDetail): boolean {
  if (detail === 'verbose') return true;
  const body =
    row.kind === 'user' ||
    row.kind === 'assistant' ||
    row.kind === 'approval' ||
    row.kind === 'error' ||
    row.kind === 'command' ||
    row.kind === 'compressed';
  if (detail === 'brief') return body;
  if (row.kind === 'turn') return row.phase === 'end';
  // A successful compaction is represented by its summary row; showing the
  // start/end bracket too would draw the same transaction twice. A failed or
  // in-flight one has no summary, so the bracket is the only honest row.
  if (row.kind === 'compaction') return row.compactionPhase !== 'end' || row.ok !== true;
  return body || row.kind === 'tool' || row.kind === 'terminal' || row.kind === 'progress';
}

/** {@link rowsForDetail} 的返回值：rows 与 rowKeys 等长且一一对应。 */
export interface DetailRows {
  rows: Row[];
  rowKeys: string[];
}

/**
 * 按过程档位过滤 rows 与 rowKeys，输出两个等长且一一对应的数组。
 *
 * key 用的是**输入里的那一个字符串**（输入缺位时才退回 row.key），所以同一行在任何
 * 档位下 key 都相同：换档对虚拟化器是「行集合变了」，而不是「这些行换成了别的行」，
 * 切回 verbose 时不会整片重挂载，之前量到的高度也还按 key 命中。
 *
 * 只做一次 O(rows) 遍历，输入只读。调用方用 useMemo 缓存住三元身份即可：
 * RowAccumulator 只在行真的变了时换数组身份，所以换一帧不产生新数组。
 */
export function rowsForDetail(
  rows: readonly Row[],
  rowKeys: readonly string[],
  detail: ProcessDetail,
): DetailRows {
  const keptRows: Row[] = [];
  const keptKeys: string[] = [];
  for (let at = 0; at < rows.length; at += 1) {
    const row = rows[at];
    if (row === undefined) continue;
    if (!rowVisibleAtDetail(row, detail)) continue;
    keptRows.push(row);
    keptKeys.push(rowKeys[at] ?? row.key);
  }
  return { rows: keptRows, rowKeys: keptKeys };
}