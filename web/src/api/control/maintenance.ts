// `GET /api/sessions/{id}/worktrees` and `/checkpoints`.
//
// These routes are newer than the frozen protocol module, so this follows
// `schedules` and `teams`: nothing throws, missing members degrade, and the
// server's diagnostics are displayed rather than parsed.

export interface WorktreeRow {
  name: string;
  path: string;
  branch: string;
  /** True for a checkout the harness made for a subagent. */
  managed: boolean;
}

export interface WorktreeReport {
  worktrees: WorktreeRow[];
  /** `<workspace>/.haijiawe/worktrees`. */
  root: string;
  diagnostics: string[];
}

export type WorktreeAction = 'create' | 'remove' | 'merge' | 'reclaim';

export interface CheckpointRow {
  id: string;
  createdAt: number;
  reason: string;
  source: string;
  files: number;
  bytes: number;
}

export interface CheckpointReport {
  checkpoints: CheckpointRow[];
  /** `<workspace>/.haijiawe/checkpoints`. */
  path: string;
  diagnostics: string[];
}

export interface RestoreReply {
  restored: string[];
  removed: string[];
  partial: boolean;
  failed: string | null;
  checkpoints: CheckpointReport;
}

const EMPTY_WORKTREES: WorktreeReport = { worktrees: [], root: '', diagnostics: [] };
const EMPTY_CHECKPOINTS: CheckpointReport = { checkpoints: [], path: '', diagnostics: [] };

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function str(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function num(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function strList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const out: string[] = [];
  for (const item of value) {
    const line = str(item);
    if (line !== '') out.push(line);
  }
  return out;
}

function oneWorktree(value: unknown): WorktreeRow | null {
  const row = asRecord(value);
  if (row === null) return null;
  const name = str(row.name);
  if (name === '') return null;
  return {
    name,
    path: str(row.path),
    branch: str(row.branch),
    managed: row.managed === true,
  };
}

export function parseWorktrees(value: unknown): WorktreeReport {
  const body = asRecord(value);
  if (body === null) return EMPTY_WORKTREES;
  const worktrees: WorktreeRow[] = [];
  if (Array.isArray(body.worktrees)) {
    for (const raw of body.worktrees) {
      const row = oneWorktree(raw);
      if (row !== null) worktrees.push(row);
    }
  }
  return {
    worktrees,
    root: str(body.root),
    diagnostics: strList(body.diagnostics),
  };
}

function oneCheckpoint(value: unknown): CheckpointRow | null {
  const row = asRecord(value);
  if (row === null) return null;
  const id = str(row.id);
  if (id === '') return null;
  return {
    id,
    createdAt: num(row.createdAt) ?? 0,
    reason: str(row.reason),
    source: str(row.source),
    files: num(row.files) ?? 0,
    bytes: num(row.bytes) ?? 0,
  };
}

export function parseCheckpoints(value: unknown): CheckpointReport {
  const body = asRecord(value);
  if (body === null) return EMPTY_CHECKPOINTS;
  const checkpoints: CheckpointRow[] = [];
  if (Array.isArray(body.checkpoints)) {
    for (const raw of body.checkpoints) {
      const row = oneCheckpoint(raw);
      if (row !== null) checkpoints.push(row);
    }
  }
  return {
    checkpoints,
    path: str(body.path),
    diagnostics: strList(body.diagnostics),
  };
}

export function parseRestoreReply(value: unknown): RestoreReply {
  const body = asRecord(value);
  if (body === null) {
    return {
      restored: [],
      removed: [],
      partial: false,
      failed: null,
      checkpoints: EMPTY_CHECKPOINTS,
    };
  }
  const failed = str(body.failed);
  return {
    restored: strList(body.restored),
    removed: strList(body.removed),
    partial: body.partial === true,
    failed: failed === '' ? null : failed,
    checkpoints: parseCheckpoints(body.checkpoints),
  };
}
