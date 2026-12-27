import { describe, expect, it } from 'vitest';
import {
  guardedRecoveryPoints,
  parseRecovery,
  pendingRecoveryPoints,
  type RecoveryPreview,
} from './recovery';

function decoded(value: unknown): RecoveryPreview {
  const preview = parseRecovery(value);
  expect(preview).not.toBeNull();
  return preview as RecoveryPreview;
}

/** The shape `GET /api/sessions/{id}/recovery` sends for a crashed turn. */
function crashed() {
  return {
    session: 'sess-1',
    turnEnded: true,
    canContinue: true,
    points: [
      {
        id: 'tool:call_1',
        turn: 2,
        seq: 12,
        stage: 'tool_dispatched',
        state: 'unknown',
        summary: 'tool write_file (call_1) was emitted with no recorded result; verify before re-running',
        canContinue: true,
        canRedo: false,
      },
      {
        id: 'tool:call_0',
        turn: 2,
        seq: 8,
        stage: 'tool_dispatched',
        state: 'completed',
        summary: 'tool read_file (call_0): result confirmed; do not repeat this write',
        canContinue: true,
        canRedo: false,
      },
    ],
  };
}

describe('parseRecovery', () => {
  it('decodes the wire body and keeps camelCase booleans', () => {
    const preview = parseRecovery(crashed());
    expect(preview).not.toBeNull();
    expect(preview?.session).toBe('sess-1');
    expect(preview?.openTurn).toBeUndefined();
    expect('openTurn' in (preview ?? {})).toBe(false);
    expect(preview?.points).toHaveLength(2);
    expect(preview?.points[0]?.state).toBe('unknown');
    expect(preview?.points[0]?.canRedo).toBe(false);
  });

  it('keeps openTurn when the server sends one', () => {
    const preview = parseRecovery({
      session: 'sess-1',
      openTurn: 3,
      turnEnded: false,
      canContinue: true,
      points: [],
    });
    expect(preview?.openTurn).toBe(3);
  });

  it('falls back to unknown for stage and state words this build does not know', () => {
    const preview = parseRecovery({
      session: 'sess-1',
      turnEnded: false,
      canContinue: false,
      points: [
        {
          id: 'future:1',
          turn: 1,
          seq: 1,
          stage: 'checkpoint',
          state: 'paused',
          summary: 'newer server',
          canContinue: false,
          canRedo: true,
        },
      ],
    });
    expect(preview?.points[0]?.stage).toBe('unknown');
    expect(preview?.points[0]?.state).toBe('unknown');
  });

  it('returns null for a body without a session and drops malformed points', () => {
    expect(parseRecovery(null)).toBeNull();
    expect(parseRecovery({ points: [] })).toBeNull();
    const preview = parseRecovery({
      session: 'sess-1',
      turnEnded: false,
      canContinue: false,
      points: [{ nope: true }, crashed().points[0]],
    });
    expect(preview?.points.map((point) => point.id)).toEqual(['tool:call_1']);
  });
});

describe('recovery helpers', () => {
  it('separates pending points from completed history', () => {
    const preview = decoded(crashed());
    expect(pendingRecoveryPoints(preview).map((point) => point.id)).toEqual(['tool:call_1']);
    expect(guardedRecoveryPoints(preview).map((point) => point.id)).toEqual(['tool:call_1']);
  });

  it('does not guard a point that is safe to redo', () => {
    const preview = decoded({
      session: 'sess-1',
      turnEnded: true,
      canContinue: true,
      points: [
        {
          id: 'step:2:1',
          turn: 2,
          seq: 5,
          stage: 'planning',
          state: 'in_flight',
          summary: 'step was opened without a recorded end; safe to resume from planning',
          canContinue: true,
          canRedo: true,
        },
      ],
    });
    expect(pendingRecoveryPoints(preview)).toHaveLength(1);
    expect(guardedRecoveryPoints(preview)).toEqual([]);
  });
});