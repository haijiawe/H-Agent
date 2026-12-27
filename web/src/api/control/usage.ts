// `GET /api/sessions/{id}/usage`: token totals the log can prove, plus an
// optional cost estimate when the server has a price table configured.
//
// `costUsd` stays `null` when no price was configured or the reply omits it;
// the UI must show "not priced" rather than a convincing $0.00. A provider that
// reported no usage leaves `reportedMessages` at zero; the panel must say "not
// reported" rather than show a convincing 0.

export interface CostFields {
  pricedMessages: number;
  unpricedMessages: number;
  costUsd: number | null;
}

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
  pricedMessages: number;
  unpricedMessages: number;
  costUsd: number | null;
}

function num(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : 0;
}

function cost(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null;
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function costFields(row: Record<string, unknown>): CostFields {
  return {
    pricedMessages: num(row.pricedMessages),
    unpricedMessages: num(row.unpricedMessages),
    costUsd: cost(row.costUsd),
  };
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
    ...costFields(row),
  };
}

// `GET /api/usage`: the same totals folded across the newest session logs.
// `contextTokens` is per session and is not summed in `totals`; a log this
// build could not read is named in `unreadable` and left out of the totals
// instead of being counted as zero.

export interface UsageTotals extends CostFields {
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

export interface ProviderUsage extends CostFields {
  provider: string;
  sessions: number;
  turns: number;
  reportedMessages: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
}

export interface ToolUsage {
  tool: string;
  sessions: number;
  calls: number;
  failed: number;
}

export interface UsageOverview {
  sessions: number;
  unreadable: string[];
  truncated: boolean;
  omitted: number;
  limit: number;
  priced: boolean;
  totals: UsageTotals;
  models: ModelUsage[];
  providers: ProviderUsage[];
  tools: ToolUsage[];
  rows: SessionUsage[];
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function parseTotals(value: unknown): UsageTotals {
  const row = record(value) ?? {};
  return {
    turns: num(row.turns),
    reportedMessages: num(row.reportedMessages),
    inputTokens: num(row.inputTokens),
    outputTokens: num(row.outputTokens),
    cacheReadTokens: num(row.cacheReadTokens),
    cacheWriteTokens: num(row.cacheWriteTokens),
    compactions: num(row.compactions),
    ...costFields(row),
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

function parseProviderUsage(value: unknown): ProviderUsage | null {
  const row = record(value);
  if (row === null) return null;
  return {
    provider: text(row.provider),
    sessions: num(row.sessions),
    turns: num(row.turns),
    reportedMessages: num(row.reportedMessages),
    inputTokens: num(row.inputTokens),
    outputTokens: num(row.outputTokens),
    cacheReadTokens: num(row.cacheReadTokens),
    cacheWriteTokens: num(row.cacheWriteTokens),
    ...costFields(row),
  };
}

function parseToolUsage(value: unknown): ToolUsage | null {
  const row = record(value);
  if (row === null) return null;
  return {
    tool: text(row.tool),
    sessions: num(row.sessions),
    calls: num(row.calls),
    failed: num(row.failed),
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
  const providers = Array.isArray(row.providers)
    ? row.providers
        .map(parseProviderUsage)
        .filter((item): item is ProviderUsage => item !== null)
    : [];
  const tools = Array.isArray(row.tools)
    ? row.tools.map(parseToolUsage).filter((item): item is ToolUsage => item !== null)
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
    priced: row.priced === true,
    totals: parseTotals(row.totals),
    models,
    providers,
    tools,
    rows,
  };
}