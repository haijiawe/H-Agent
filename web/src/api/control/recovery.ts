// `GET /api/sessions/{id}/recovery`: where the last turn stopped.
//
// Read-only projection from the backend (`crates/server/src/session/recovery_route.rs`),
// folded from the session log by `h_agent_agent::recovery::recovery_preview`.
// Two permissions are easy to conflate, so each keeps its own name here:
//
//   * `canContinue` — the run may move forward from some recorded point.
//   * `canRedo` (per point) — repeating that point's side effect is safe. A
//     confirmed or outcome-unknown tool call is never redoable, even though the
//     run may still continue past it.
//
// Nothing here throws. A malformed body reads as `null` ("nothing to show"),
// never as a broken session; an unknown `stage`/`state` word from a newer
// server falls back to `unknown`, which is the honest "verify first" reading.

export type RecoveryStage =
  | 'planning'
  | 'tool_dispatched'
  | 'receipt'
  | 'acceptance'
  | 'turn'
  | 'unknown';

export type RecoveryState =
  | 'completed'
  | 'in_flight'
  | 'unknown'
  | 'allowed';

export interface RecoveryPoint {
  id: string;
  turn: number;
  seq: number;
  stage: RecoveryStage;
  state: RecoveryState;
  summary: string;
  canContinue: boolean;
  canRedo: boolean;
}

export interface RecoveryPreview {
  session: string;
  /** Absent when every turn is closed; see the Rust `Reply` comment. */
  openTurn?: number;
  turnEnded: boolean;
  canContinue: boolean;
  points: RecoveryPoint[];
}

const STAGES = [
  'planning',
  'tool_dispatched',
  'receipt',
  'acceptance',
  'turn',
] as const satisfies readonly RecoveryStage[];

const STATES = [
  'completed',
  'in_flight',
  'unknown',
  'allowed',
] as const satisfies readonly RecoveryState[];

function stageOf(value: unknown): RecoveryStage {
  return STAGES.find((known) => known === value) ?? 'unknown';
}

function stateOf(value: unknown): RecoveryState {
  return STATES.find((known) => known === value) ?? 'unknown';
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function count(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : 0;
}

function parsePoint(value: unknown): RecoveryPoint | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  const row = value as Record<string, unknown>;
  const id = text(row.id);
  if (id === '') return null;
  return {
    id,
    turn: count(row.turn),
    seq: count(row.seq),
    stage: stageOf(row.stage),
    state: stateOf(row.state),
    summary: text(row.summary),
    canContinue: row.canContinue === true,
    canRedo: row.canRedo === true,
  };
}

/** Decode one reply body without trusting its shape. */
export function parseRecovery(value: unknown): RecoveryPreview | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  const body = value as Record<string, unknown>;
  const session = text(body.session);
  if (session === '') return null;
  const points: RecoveryPoint[] = [];
  if (Array.isArray(body.points)) {
    for (const raw of body.points) {
      const point = parsePoint(raw);
      if (point !== null) points.push(point);
    }
  }
  const preview: RecoveryPreview = {
    session,
    turnEnded: body.turnEnded === true,
    canContinue: body.canContinue === true,
    points,
  };
  if (typeof body.openTurn === 'number' && Number.isFinite(body.openTurn) && body.openTurn >= 1) {
    preview.openTurn = body.openTurn;
  }
  return preview;
}

/**
 * Points the last turn left unfinished: something other than `completed`.
 * These are what the user still has to decide about before continuing or
 * retrying; a completed point is history, not a stopping place.
 */
export function pendingRecoveryPoints(preview: RecoveryPreview): RecoveryPoint[] {
  return preview.points.filter((point) => point.state !== 'completed');
}

/**
 * Pending points whose side effect must not be repeated blindly: dispatched
 * tool calls with no confirmed result, or a result that was not a clean stop
 * before dispatch.
 */
export function guardedRecoveryPoints(preview: RecoveryPreview): RecoveryPoint[] {
  return pendingRecoveryPoints(preview).filter((point) => !point.canRedo);
}