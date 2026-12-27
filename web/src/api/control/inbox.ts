// `GET /api/sessions/{id}/inbox`: the two durable input queues.
//
// The queue is not server state. It is folded from `agent/inbox` splice rows by
// `h_agent_agent::inbox`, the same fold the turn loop uses. A message that has
// already been claimed is gone from this snapshot, which is why the panel says
// "pending" and not "sent".
//
// Nothing here throws. An unreadable row is skipped, and a missing queue is an
// empty one: a parser that threw would turn "nothing is queued" into "the route
// is broken", and the operator would go looking for a bug that does not exist.

/** One still-pending prompt. `id` is what the cancel route accepts. */
export interface InboxItem {
  id: string;
  text: string;
  /** Where it came from; `undefined` when the row predates the field. */
  source?: string;
  /** When it entered the queue, ms since the epoch; `undefined` if not recorded. */
  at?: number;
}

/** One of the two durable input queues. */
export type InboxQueue = 'nextTurn' | 'nextStep';

/** Both queues in the order the loop will consume them. */
export interface InboxReport {
  nextTurn: InboxItem[];
  nextStep: InboxItem[];
  /** The last log sequence this snapshot was folded through. */
  lastSeq: number;
  /** True when both queues are paused; messages are still listed. */
  paused: boolean;
}

/** The answer to a successful cancel. */
export interface InboxCancelReply {
  id: string;
  cancelled: boolean;
  seq: number;
}

/** The answer to a successful reorder. */
export interface InboxMoveReply {
  id: string;
  toIndex: number;
  seq: number;
}

/** The answer to a successful pause/resume. */
export interface InboxPauseReply {
  paused: boolean;
  /** `0` when the queue was already in that state and nothing was appended. */
  seq: number;
}

/** The answer to a successful in-place edit. */
export interface InboxEditReply {
  id: string;
  seq: number;
}

/** The answer to moving a queued item into the running turn's next step. */
export interface InboxSteerReply {
  id: string;
  seq: number;
}

function rows(value: unknown): InboxItem[] {
  if (!Array.isArray(value)) return [];
  const out: InboxItem[] = [];
  for (const row of value) {
    if (typeof row !== 'object' || row === null || Array.isArray(row)) continue;
    const item = row as Record<string, unknown>;
    if (typeof item.id !== 'string' || item.id === '') continue;
    const source =
      typeof item.source === 'string' && item.source !== '' ? item.source : undefined;
    const at =
      typeof item.at === 'number' && Number.isFinite(item.at) && item.at > 0
        ? item.at
        : undefined;
    out.push({
      id: item.id,
      text: typeof item.text === 'string' ? item.text : '',
      ...(source === undefined ? {} : { source }),
      ...(at === undefined ? {} : { at }),
    });
  }
  return out;
}

/** Decode one reply body without trusting its shape. Never throws. */
export function parseInbox(value: unknown): InboxReport {
  const body =
    typeof value === 'object' && value !== null && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {};
  return {
    nextTurn: rows(body.nextTurn),
    nextStep: rows(body.nextStep),
    lastSeq:
      typeof body.lastSeq === 'number' && Number.isFinite(body.lastSeq) ? body.lastSeq : 0,
    paused: body.paused === true,
  };
}

/** Decode a cancel answer; a malformed body reads as "not cancelled". */
export function parseInboxCancel(value: unknown): InboxCancelReply {
  const body =
    typeof value === 'object' && value !== null && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {};
  return {
    id: typeof body.id === 'string' ? body.id : '',
    cancelled: body.cancelled === true,
    seq: typeof body.seq === 'number' && Number.isFinite(body.seq) ? body.seq : 0,
  };
}

/** Decode a pause answer; a malformed body reads as "not paused". */
export function parseInboxPause(value: unknown): InboxPauseReply {
  const body =
    typeof value === 'object' && value !== null && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {};
  return {
    paused: body.paused === true,
    seq: typeof body.seq === 'number' && Number.isFinite(body.seq) ? body.seq : 0,
  };
}

/** Decode an edit/steer answer; a malformed body reads as seq 0. */
export function parseInboxSeq(value: unknown): { id: string; seq: number } {
  const body =
    typeof value === 'object' && value !== null && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {};
  return {
    id: typeof body.id === 'string' ? body.id : '',
    seq: typeof body.seq === 'number' && Number.isFinite(body.seq) ? body.seq : 0,
  };
}

/** Decode a move answer; a malformed body reads as "moved to 0". */
export function parseInboxMove(value: unknown): InboxMoveReply {
  const body =
    typeof value === 'object' && value !== null && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {};
  return {
    id: typeof body.id === 'string' ? body.id : '',
    toIndex:
      typeof body.toIndex === 'number' && Number.isFinite(body.toIndex) ? body.toIndex : 0,
    seq: typeof body.seq === 'number' && Number.isFinite(body.seq) ? body.seq : 0,
  };
}
