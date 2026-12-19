import { t as tx } from '../../i18n';
import type { AttachmentRef as ProtocolAttachmentRef } from './protocol';
// Event envelope and payload types.
//
// HAND-WRITTEN from docs/contracts/events-v1.md §2 (the envelope) and §4 (the
// payload table). NOT generated: `scripts/gen-protocol` renders
// internal/protocol (the HTTP/WS wire layer) and deliberately does not touch
// internal/session, which owns the on-disk envelope plus its I/O. If this file
// and the Go producer disagree, the Go code and tests/conformance are the
// truth (§11) — fix this file, not the log.
//
// Two rules from the contract that shape every type below:
//
//  * Payloads are DESCRIPTIVE, not enforced (events-v1.md §4, last paragraph):
//    a writer may add a member, a reader must not reject an event whose
//    payload is unexpected. Every payload member is therefore optional, and
//    the renderer must tolerate a missing `text`, a `tool/result` without a
//    `code`, and so on.
//  * Unknown `type` values MUST be accepted and rendered generically (§6), so
//    `Event` has an explicit `UnknownEvent` fallback. Nothing in the UI may
//    throw on, or silently drop, a type it has not heard of.
//
// `seq` is a uint64 on the wire. This client keeps it as a `number` and
// fail-closes above Number.MAX_SAFE_INTEGER (see decodeSeq): silently losing
// precision would corrupt ordering, and bigint plumbing would touch every
// comparison in the UI for a case a local session cannot reach. The check is
// the contract's "must handle it as BigInt above 2^53" honoured as a refusal
// rather than a wrong answer.

/** JSON value as it can appear in a payload. */
export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

/** Event envelope, events-v1.md §2. */
export interface EventEnvelope {
  /** Envelope version; always 1 for a log this client may read. */
  v: number;
  /** Dense, ascending, 1-based position in the log. */
  seq: number;
  /** Event identity, unique within the log. Opaque: never parsed. */
  id: string;
  /** Unix epoch milliseconds. */
  ts: number;
  /** Session id, identical for every event in one log. */
  session: string;
  /** Turn number; absent (not zero) when the event is not part of a turn. */
  turn?: number;
  /** Step number within the turn. */
  step?: number;
  /** Namespaced discriminant, e.g. "tool/call". */
  type: string;
  /** Type-specific body; shape is descriptive, never validated. */
  payload?: unknown;
}

// --- Payloads (events-v1.md §4) -------------------------------------------
// Every member is optional on purpose: a newer writer may add members, and the
// contract says a reader must render what it understands rather than fail.

export interface SessionStartPayload {
  workspace?: string;
  model?: string;
  profile?: string;
  startedBy?: string;
  /** Only present when a system prompt is configured. */
  system?: string;
  systemBytes?: number;
  systemTruncated?: boolean;
}

/** A slash command the surface accepted; the log has one row per command. */
export interface CommandRunPayload {
  command?: string;
  name?: string;
  outcome?: 'handled' | string;
  idempotencyKey?: string;
}

/** One line of a long task's progress; a fact for the reader, never a message. */
export interface ProgressUpdatePayload {
  text?: string;
  /** 0-100, absent when the work has no countable end. */
  percent?: number;
}

/** The pack prompt a resident loop uses, written once after an HTTP-created start. */
export interface SessionSystemPayload {
  system?: string;
  systemBytes?: number;
  systemFingerprint?: string;
  systemTruncated?: boolean;
  workbench?: string;
}

export interface SessionEndPayload {
  reason?: 'completed' | 'aborted' | string;
  turns?: number;
}

export interface TurnStartPayload {
  /** 1-based turn number; absent in older logs (fall back to arrival order). */
  number?: number;
}

export interface TurnEndPayload {
  reason?: 'completed' | 'cancelled' | 'blocked' | 'error' | 'interrupted' | string;
  steps?: number;
  cancelledBy?: string;
}

export interface StepStartPayload {
  /** 0-based within the turn. */
  index?: number;
  model?: string;
}

export interface StepEndPayload {
  index?: number;
  reason?: 'end_turn' | 'tool_use' | 'cancelled' | 'max_tokens' | 'error' | string;
}

export interface LLMCallPayload {
  model?: string;
  /** Message count of the request, not the messages themselves. */
  messages?: number;
  tools?: string[];
  temperature?: number;
  maxTokens?: number;
}

/**
 * What a `user/message` event records about an attachment.
 *
 * The body is not in the event: `id` names a file in the data directory's blob
 * store, served by `GET /api/sessions/{id}/attachments/{id}`. A `kind: "file"`
 * attachment names a workspace path and carries no body at all. The wire shape
 * is `AttachmentRef` in protocol.ts; an old log may omit members that were
 * added later, so the event view is its partial form.
 */
export type AttachmentRef = Partial<ProtocolAttachmentRef>;

export interface UserMessagePayload {
  text?: string;
  attachments?: AttachmentRef[];
  /** True for a mid-turn row; the loop only shows it at the next step boundary. */
  steering?: boolean;
  /** True when the turn may look but not touch. */
  plan?: boolean;
}

export interface Usage {
  inputTokens?: number;
  outputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  /**
   * The miss half of {@link inputTokens} (events-v1.md §4.0.15). Absent when the
   * provider did not report an input count at all: missing is not zero.
   */
  uncachedInputTokens?: number;
}

export interface AssistantMessagePayload {
  text?: string;
  /**
   * The model's reasoning for this step, verbatim (events-v1.md §4.0.15). It is
   * never part of `text`: a thought is not an answer.
   */
  reasoning?: string;
  stopReason?: 'end_turn' | 'tool_use' | 'cancelled' | 'max_tokens' | 'error' | string;
  partial?: boolean;
  /** The stream was cancelled after emitting part of this answer. */
  interrupted?: boolean;
  usage?: Usage;
  durationMs?: number;
  /**
   * Milliseconds from the request start to the first non-empty output delta
   * (events-v1.md §4.0.20). Absent when the clock could not measure one.
   */
  firstTokenMs?: number;
}

export interface ToolCallPayload {
  callId?: string;
  tool?: string;
  args?: JsonValue;
}

export interface ToolResultPayload {
  callId?: string;
  tool?: string;
  ok?: boolean;
  /** Capped at 64 KB by the writer; may be truncated (see `truncated`). */
  output?: string;
  /** Machine-readable failure code, when ok is false. */
  code?: string;
  truncated?: boolean;
  /** Free-form tool facts: exitCode, bytes, durationMs, ... */
  meta?: Record<string, JsonValue>;
}

export interface ApprovalRequestPayload {
  approvalId?: string;
  callId?: string;
  tool?: string;
  args?: JsonValue;
  reason?: string;
  timeoutMs?: number;
  /** `question` when the tool is `ask_user`; the answer is the decision's note. */
  kind?: 'question' | string;
  /** True for a question that stays answerable after its foreground wait. */
  timed?: boolean;
  /** The foreground wait in milliseconds, for timed questions. */
  waitMs?: number;
}

export interface ApprovalDecisionPayload {
  approvalId?: string;
  callId?: string;
  decision?: 'allow' | 'deny' | string;
  decidedBy?: string;
  note?: string;
}

export interface CompactionPayload {
  summary?: string;
  replaces?: { from?: number; to?: number };
}

/** One compaction transaction opened before the summarizer runs. */
export interface CompactionStartPayload {
  from?: number;
  to?: number;
}

/** One compaction transaction closed, with the outcome the writer knows. */
export interface CompactionEndPayload {
  ok?: boolean;
  reason?: string;
}

/** A compaction that could not produce a summary; the history stays visible. */
export interface CompactionSummaryErrorPayload {
  reason?: string;
  message?: string;
}

/** What one request actually carried, without copying message bodies. */
export interface RequestContextPayload {
  provider?: string;
  model?: string;
  messages?: number;
  tools?: number;
  temperature?: number;
  maxTokens?: number;
  /**
   * The model window the operator stated for token-based compaction. Absent
   * means nobody stated one; the UI must not infer it from the model name.
   */
  contextWindow?: number;
  stop?: string[];
  /** Bytes in the complete model-facing system prompt. */
  systemBytes?: number;
  /** Stable fingerprint of the system prompt; not a checksum of trust. */
  systemFingerprint?: string;
  /** Same idea as {@link systemFingerprint}, over the tool table in send order. */
  toolsFingerprint?: string;
  /** Bytes in the serialised tool table this request carried. */
  toolsBytes?: number;
  /** Old tool results shortened for this request only (§4.0.9). */
  pruned?: number;
  /** Bytes those trims gave back; absent when nothing was trimmed. */
  prunedBytes?: number;
  /**
   * True when the operator asked for a trim and the line's policy refused it.
   * Saying "blocked" is the point: a silently skipped knob is a lie.
   */
  pruneBlocked?: boolean;
  /** What the line's cache promises, as the loop resolved it (§4.0.9). */
  cacheMode?: 'automatic' | 'explicit' | 'unknown' | string;
  cacheScope?: 'shared' | 'account' | 'unknown' | string;
  /** Whether the policy lets a request rewrite the prefix to save money. */
  cacheRewrite?: boolean;
}

/** One command a person ran in the IDE terminal, written before it starts. */
export interface TerminalRunPayload {
  command?: string;
  cwd?: string;
  decision?: 'allow' | 'deny' | string;
  reason?: string;
}

/** One finished terminal command, including its bounded output tails. */
export interface TerminalEndPayload {
  command?: string;
  cwd?: string;
  exitCode?: number;
  durationMs?: number;
  cancelled?: boolean;
  stdoutTail?: string;
  stderrTail?: string;
  message?: string;
}

/**
 * §4.0.3: the records in seq `from..to` inclusive were replaced, for this window
 * only, by `summary`. Every member stays optional here even though the writer
 * checks them: payload schemas are descriptive and not enforced (§4), so a
 * reader renders what it finds instead of rejecting the event.
 */
export interface ContextCompressedPayload {
  /** 32 lowercase hex; a key, never a path. */
  blockId?: string;
  /** First hidden seq, inclusive. */
  from?: number;
  /** Last hidden seq, inclusive. */
  to?: number;
  /** What the model reads instead of the range. */
  summary?: string;
  /** How many projected messages fell in the range: a diagnostic, not an address. */
  messages?: number;
}

export interface ErrorPayload {
  message?: string;
  code?: string;
  retryable?: boolean;
}

/** A child session this parent started, recorded once per child. */
export interface SubagentCatalogPayload {
  version?: number;
  childId?: string;
  mode?: 'one shot' | 'continuable' | string;
  label?: string;
  name?: string;
}

/** The closed set of event types this build renders specially. */
export interface KnownEventPayloads {
  'session/start': SessionStartPayload;
  'session/system': SessionSystemPayload;
  'session/end': SessionEndPayload;
  'turn/start': TurnStartPayload;
  'turn/end': TurnEndPayload;
  'step/start': StepStartPayload;
  'step/end': StepEndPayload;
  'llm/call': LLMCallPayload;
  'user/message': UserMessagePayload;
  'assistant/message': AssistantMessagePayload;
  'tool/call': ToolCallPayload;
  'tool/result': ToolResultPayload;
  'approval/request': ApprovalRequestPayload;
  'approval/decision': ApprovalDecisionPayload;
  'compaction/start': CompactionStartPayload;
  'compaction/summary': CompactionPayload;
  'compaction/summary-error': CompactionSummaryErrorPayload;
  'compaction/end': CompactionEndPayload;
  'request/context': RequestContextPayload;
  'terminal/run': TerminalRunPayload;
  'terminal/end': TerminalEndPayload;
  'context/compressed': ContextCompressedPayload;
  'subagent/catalog': SubagentCatalogPayload;
  'command/run': CommandRunPayload;
  'progress/update': ProgressUpdatePayload;
  error: ErrorPayload;
}

export type KnownEventType = keyof KnownEventPayloads;

export type EventOf<T extends KnownEventType> = EventEnvelope & {
  type: T;
  payload?: KnownEventPayloads[T];
};

/** One event of a type this build knows how to render. */
export type KnownEvent = {
  [K in KnownEventType]: EventOf<K>;
}[KnownEventType];

/**
 * Fallback member: a type this build has never heard of (events-v1.md §6).
 * It is rendered as a generic row showing `type` and `payload`.
 */
export interface UnknownEvent extends EventEnvelope {
  type: string;
  payload?: unknown;
}

/** Any event the transcript may have to render. */
export type Event = KnownEvent | UnknownEvent;

/** The known types as a runtime list, for type-guard membership tests. */
export const KNOWN_EVENT_TYPES: readonly KnownEventType[] = [
  'session/start',
  'session/end',
  'turn/start',
  'turn/end',
  'step/start',
  'step/end',
  'llm/call',
  'user/message',
  'assistant/message',
  'tool/call',
  'tool/result',
  'approval/request',
  'approval/decision',
  'compaction/start',
  'compaction/summary',
  'compaction/summary-error',
  'compaction/end',
  'request/context',
  'terminal/run',
  'terminal/end',
  'context/compressed',
  'subagent/catalog',
  'progress/update',
  'error',
] as const;

/**
 * Every type `EventType::ALL` defines, including rows the chat surface does not
 * model yet. The execution graph uses this to tell "the protocol grew a row we
 * have not drawn" from "this log contains a type this build has never heard
 * of"; only the latter is a schema-drift warning.
 */
export const PROTOCOL_EVENT_TYPES: ReadonlySet<string> = new Set([
  'session/start',
  'session/system',
  'session/end',
  'session/archived',
  'session/renamed',
  'turn/start',
  'turn/end',
  'user/message',
  'assistant/message',
  'tool/call',
  'tool/result',
  'approval/request',
  'approval/decision',
  'compaction/summary',
  'error',
  'step/start',
  'step/end',
  'llm/call',
  'goal/created',
  'goal/continued',
  'goal/ended',
  'context/compressed',
  'hook/rewrite',
  'subagent/catalog',
  'subagent/descriptor',
  'compaction/start',
  'compaction/end',
  'compaction/summary-error',
  'request/header',
  'request/context',
  'assistant/attempt',
  'agent/inbox',
  'agent/status',
  'file/write',
  'file/revert',
  'terminal/run',
  'terminal/end',
  'workbench/switch',
  'command/run',
  'progress/update',
]);

export function isKnownEventType(type: string): type is KnownEventType {
  return (KNOWN_EVENT_TYPES as readonly string[]).includes(type);
}

/**
 * Narrow an envelope to one concrete known type without a cast in the caller.
 * Returns null when the event is a different (or unknown) type.
 */
export function eventAs<T extends KnownEventType>(
  event: EventEnvelope,
  type: T,
): EventOf<T> | null {
  if (event.type !== type) return null;
  return event as EventOf<T>;
}

/**
 * Read a payload as a partial struct. A non-object payload yields `{}`: the
 * contract does not guarantee the payload is an object, and a renderer that
 * crashes on that is the bug (§4).
 */
export function payloadOf<P extends object>(event: EventEnvelope): Partial<P> {
  const raw = event.payload;
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) return {};
  return raw as Partial<P>;
}

/** Error thrown when a frame or event does not satisfy the envelope contract. */
export class ProtocolError extends Error {
  override readonly name = 'ProtocolError';
  constructor(message: string) {
    super(message);
  }
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

/**
 * `seq` is a uint64 on the wire; refuse values a JS number cannot hold exactly
 * rather than compare two different seqs as equal (api.md §1).
 */
export function decodeSeq(value: unknown): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw new ProtocolError(tx("dyn.1b1237c78e", { v1: String(value) }));
  }
  if (!Number.isSafeInteger(value)) {
    throw new ProtocolError(
      `seq ${value} exceeds Number.MAX_SAFE_INTEGER; this client cannot order it`,
    );
  }
  return value;
}

/**
 * Decode one event from the wire (an `EventsPage.events` element or an
 * `event` frame). Unknown envelope members and unknown payload shapes are
 * preserved; only the invariants a reader must check fail.
 */
export function decodeEvent(raw: unknown): Event {
  const obj = asRecord(raw);
  if (obj === null) throw new ProtocolError(tx("dyn.7d6d0855e7"));
  const version = obj['v'];
  if (version !== 1) {
    throw new ProtocolError(tx("dyn.a892737d2e", { v1: String(version) }));
  }
  const id = obj['id'];
  const session = obj['session'];
  const type = obj['type'];
  const ts = obj['ts'];
  if (typeof id !== 'string' || id === '') throw new ProtocolError(tx("dyn.a99d1dbfa5"));
  if (typeof session !== 'string' || session === '') {
    throw new ProtocolError(tx("dyn.1146c7f37d"));
  }
  if (typeof type !== 'string' || type === '') throw new ProtocolError(tx("dyn.880580ff00"));
  if (typeof ts !== 'number' || !Number.isFinite(ts) || ts <= 0) {
    throw new ProtocolError(tx("dyn.c6b19cd6bd"));
  }
  const seq = decodeSeq(obj['seq']);
  const event: EventEnvelope = {
    v: 1,
    seq,
    id,
    ts,
    session,
    type,
    ...(typeof obj['turn'] === 'number' ? { turn: obj['turn'] } : {}),
    ...(typeof obj['step'] === 'number' ? { step: obj['step'] } : {}),
    ...('payload' in obj ? { payload: obj['payload'] } : {}),
  };
  return event;
}