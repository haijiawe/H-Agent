// Shared reader for a child agent's own session log. Both the classic
// SubagentWindow and the board's in-place subagent conversation read the same
// `events` route, paged from zero and then appended from the last seq.
import type { AgentApi } from '../../api/core/client';
import { decodeEvent, type Event } from '../../api/core/events';

/** One page is the server maximum: a child log is normally far smaller. */
export const SUBAGENT_PAGE_SIZE = 1000;
/** A guard against a pathological child log freezing the reader. */
export const SUBAGENT_MAX_EVENTS = 20_000;

export interface SubagentLogBatch {
  events: Event[];
  next: number;
  truncated: boolean;
}

/**
 * Read from `after` to the head, one page at a time. The server's `after` is a
 * seq, not an offset, so a page boundary cannot duplicate a row.
 */
export async function readSubagentLog(
  api: AgentApi,
  child: string,
  after: number,
): Promise<SubagentLogBatch> {
  const events: Event[] = [];
  let cursor = after;
  let truncated = false;
  for (let page = 0; page < 20; page += 1) {
    const answer = await api.events(child, cursor, SUBAGENT_PAGE_SIZE);
    for (const raw of answer.events) events.push(decodeEvent(raw));
    if (answer.events.length === 0) break;
    if (answer.nextAfter <= cursor) {
      // A server that cannot advance would otherwise make this loop read the
      // same page twenty times. Trust `lastSeq` and stop; the next poll will
      // ask from the new head.
      cursor = answer.lastSeq;
      break;
    }
    cursor = answer.nextAfter;
    if (cursor >= answer.lastSeq) break;
    if (events.length >= SUBAGENT_MAX_EVENTS) {
      truncated = true;
      break;
    }
  }
  return { events, next: cursor, truncated };
}