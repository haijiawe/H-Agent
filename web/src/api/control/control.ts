// The two write routes that start a process: one more turn for a continuable
// child, and a team dispatch. Both answer 202 before the model does, so these
// decoders only promise that the request was *accepted* — never that it
// succeeded. The panel reads the log or the board for that.
//
// Everything is defensive for the same reason as `subagents.ts`: these routes
// are newer than the frozen protocol module, and an older server answers 404.

export interface PromptReply {
  child: string;
  accepted: boolean;
}

export interface TeamDispatchReply {
  team: string;
  board: string;
  pid: number;
  log: string;
}

export interface TeamStopReply {
  board: string;
  stopped: boolean;
  /** A cancellation file was written even when this process cannot observe the exit. */
  requested: boolean;
}

export interface TeamRosterEntry {
  slug: string;
  name: string;
  description: string;
  members: string[];
}

export interface TeamRoster {
  roots: string[];
  teams: TeamRosterEntry[];
}

export interface TeamLog {
  board: string;
  log: string;
  truncated: boolean;
}

/** Body for `POST /api/teams/{board}/tasks`. Blockers are optional. */
export interface TeamEnqueueRequest {
  subject: string;
  description?: string;
  blockedBy?: string[];
  maxAttempts?: number;
}

/** One board task, as the enqueue and per-task retry replies return it. */
export interface TeamTaskReply {
  board: string;
  id: string;
  subject: string;
  status: string;
  owner: string | null;
  blockedBy: string[];
  waitingOn: string[];
  missing: string[];
  attempts: number;
  lastError: string | null;
  maxAttempts: number | null;
  ready: boolean;
}

function text(value: unknown): string | undefined {
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function number(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

export function parsePromptReply(child: string, value: unknown): PromptReply {
  if (typeof value !== 'object' || value === null) return { child, accepted: false };
  const record = value as Record<string, unknown>;
  return {
    child: text(record['child']) ?? child,
    accepted: record['accepted'] === true,
  };
}

/** Interrupt answers `{child, requested:true}`, not `{accepted}`. */
export function parseInterruptReply(child: string, value: unknown): PromptReply {
  if (typeof value !== 'object' || value === null) return { child, accepted: false };
  const record = value as Record<string, unknown>;
  return {
    child: text(record['child']) ?? child,
    accepted: record['requested'] === true,
  };
}

/** A dispatch reply with no board name is not an acceptance: the caller cannot
 * poll what it cannot name. */
export function parseTeamDispatch(value: unknown): TeamDispatchReply | null {
  if (typeof value !== 'object' || value === null) return null;
  const record = value as Record<string, unknown>;
  const team = text(record['team']);
  const board = text(record['board']);
  const pid = number(record['pid']);
  if (team === undefined || board === undefined || pid === undefined) return null;
  return { team, board, pid, log: text(record['log']) ?? '' };
}

export function parseTeamStop(board: string, value: unknown): TeamStopReply {
  if (typeof value !== 'object' || value === null) {
    return { board, stopped: false, requested: false };
  }
  const record = value as Record<string, unknown>;
  return {
    board: text(record['board']) ?? board,
    stopped: record['stopped'] === true,
    requested: record['requested'] === true || record['stopped'] === true,
  };
}

function strings(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((entry): entry is string => typeof entry === 'string' && entry.length > 0)
    : [];
}

export function parseTeamRoster(value: unknown): TeamRoster {
  if (typeof value !== 'object' || value === null) return { roots: [], teams: [] };
  const record = value as Record<string, unknown>;
  const rows = Array.isArray(record['teams']) ? record['teams'] : [];
  const teams: TeamRosterEntry[] = [];
  for (const row of rows) {
    if (typeof row !== 'object' || row === null) continue;
    const entry = row as Record<string, unknown>;
    const slug = text(entry['slug']);
    if (slug === undefined) continue;
    teams.push({
      slug,
      name: text(entry['name']) ?? slug,
      description: text(entry['description']) ?? '',
      members: strings(entry['members']),
    });
  }
  return { roots: strings(record['roots']), teams };
}

export function parseTeamLog(board: string, value: unknown): TeamLog {
  if (typeof value !== 'object' || value === null) {
    return { board, log: '', truncated: false };
  }
  const record = value as Record<string, unknown>;
  return {
    board: text(record['board']) ?? board,
    log: typeof record['log'] === 'string' ? record['log'] : '',
    truncated: record['truncated'] === true,
  };
}

/** Decode one task from the enqueue / per-task retry reply. */
export function parseTeamTaskReply(board: string, value: unknown): TeamTaskReply {
  const empty: TeamTaskReply = {
    board,
    id: '',
    subject: '',
    status: '',
    owner: null,
    blockedBy: [],
    waitingOn: [],
    missing: [],
    attempts: 0,
    lastError: null,
    maxAttempts: null,
    ready: false,
  };
  if (typeof value !== 'object' || value === null) return empty;
  const record = value as Record<string, unknown>;
  const attempts =
    typeof record['attempts'] === 'number' && Number.isFinite(record['attempts']) && record['attempts'] >= 0
      ? record['attempts']
      : 0;
  const maxAttempts =
    typeof record['maxAttempts'] === 'number' && Number.isFinite(record['maxAttempts'])
      ? record['maxAttempts']
      : null;
  const owner = text(record['owner']);
  return {
    board: text(record['board']) ?? board,
    id: text(record['id']) ?? '',
    subject: text(record['subject']) ?? '',
    status: text(record['status']) ?? '',
    owner: owner === undefined ? null : owner,
    blockedBy: strings(record['blockedBy']),
    waitingOn: strings(record['waitingOn']),
    missing: strings(record['missing']),
    attempts,
    lastError: text(record['lastError']) ?? null,
    maxAttempts,
    ready: record['ready'] === true,
  };
}
