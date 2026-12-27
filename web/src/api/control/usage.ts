// `GET /api/sessions/{id}/usage`: token totals the log can prove.
//
// No price table exists in this build, so this module has no money field and
// never derives one. A provider that reported no usage leaves `reportedMessages`
// at zero; the panel must say "not reported" rather than show a convincing 0.

export interface SessionUsage {
  session: string;
  model: string;
  turns: number;
  reportedMessages: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  contextTokens: number;
  compactions: number;
}

function num(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : 0;
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

export function parseUsage(value: unknown): SessionUsage | null {
  if (typeof value !== 'object' || value === null) return null;
  const row = value as Record<string, unknown>;
  const session = text(row.session);
  if (session === '') return null;
  return {
    session,
    model: text(row.model),
    turns: num(row.turns),
    reportedMessages: num(row.reportedMessages),
    inputTokens: num(row.inputTokens),
    outputTokens: num(row.outputTokens),
    cacheReadTokens: num(row.cacheReadTokens),
    cacheWriteTokens: num(row.cacheWriteTokens),
    contextTokens: num(row.contextTokens),
    compactions: num(row.compactions),
  };
}

// `GET /api/usage`: the same totals folded across the newest session logs.
// `contextTokens` is per session and is not summed in `totals`; a log this
// build could not read is named in `unreadable` and left out of the totals
// instead of being counted as zero.

export interface UsageTotals {
  turns: number;
  reportedMessages: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  compactions: number;
}

export interface ModelUsage {
  model: string;
  sessions: number;
  turns: number;
  reportedMessages: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
}

export interface UsageOverview {
  sessions: number;
  unreadable: string[];
  truncated: boolean;
  omitted: number;
  limit: number;
  totals: UsageTotals;
  models: ModelUsage[];
  rows: SessionUsage[];
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function parseTotals(value: unknown): UsageTotals {
  const row = record(value);
  return {
    turns: num(row?.turns),
    reportedMessages: num(row?.reportedMessages),
    inputTokens: num(row?.inputTokens),
    outputTokens: num(row?.outputTokens),
    cacheReadTokens: num(row?.cacheReadTokens),
    cacheWriteTokens: num(row?.cacheWriteTokens),
    compactions: num(row?.compactions),
  };
}

function parseModelUsage(value: unknown): ModelUsage | null {
  const row = record(value);
  if (row === null) return null;
  return {
    model: text(row.model),
    sessions: num(row.sessions),
    turns: num(row.turns),
    reportedMessages: num(row.reportedMessages),
    inputTokens: num(row.inputTokens),
    outputTokens: num(row.outputTokens),
    cacheReadTokens: num(row.cacheReadTokens),
    cacheWriteTokens: num(row.cacheWriteTokens),
  };
}

export function parseUsageOverview(value: unknown): UsageOverview | null {
  const row = record(value);
  if (row === null || record(row.totals) === null) return null;
  const unreadable = Array.isArray(row.unreadable)
    ? row.unreadable.filter((item): item is string => typeof item === 'string')
    : [];
  const models = Array.isArray(row.models)
    ? row.models
        .map(parseModelUsage)
        .filter((item): item is ModelUsage => item !== null)
    : [];
  const rows = Array.isArray(row.rows)
    ? row.rows.map(parseUsage).filter((item): item is SessionUsage => item !== null)
    : [];
  return {
    sessions: num(row.sessions),
    unreadable,
    truncated: row.truncated === true,
    omitted: num(row.omitted),
    limit: num(row.limit),
    totals: parseTotals(row.totals),
    models,
    rows,
  };
}
