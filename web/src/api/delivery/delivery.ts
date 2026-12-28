// The last `h-agent verify` and `h-agent pr` reports recorded for one session.
//
// The server reads two cache files written by the CLI and returns their report
// bodies with a `recordedAt` stamp. Nothing here is a live run: a missing field
// means "the command did not record that part", and a missing report means "it
// has not run". The parser is defensive because an older server answers 404 and
// a cache can be replaced between two reads; neither should break the session
// screen.

export interface PublishRequest {
  repo: string;
  base: string;
  /** Empty or absent: use the token saved in the system credential store. */
  token?: string;
  title?: string;
  draft?: boolean;
}

/** What the server may say about the saved GitHub token; never the token. */
export interface GithubCredentialStatus {
  available: boolean;
  saved: boolean;
  backend: string;
  note: string;
}

/** Decode `GET|POST|DELETE /api/github/credential`. */
export function parseGithubCredential(value: unknown): GithubCredentialStatus {
  const item =
    typeof value === 'object' && value !== null
      ? (value as Record<string, unknown>)
      : {};
  return {
    available: item['available'] === true,
    saved: item['saved'] === true,
    backend: typeof item['backend'] === 'string' ? item['backend'] : '',
    note: typeof item['note'] === 'string' ? item['note'] : '',
  };
}

export interface PublishAccepted {
  session: string;
  accepted: boolean;
  log: string;
}

/** The 202 body of `POST /api/sessions/{id}/pr/publish`. */
export function parsePublishAccepted(value: unknown): PublishAccepted | null {
  if (typeof value !== 'object' || value === null) return null;
  const row = value as Record<string, unknown>;
  const session = typeof row.session === 'string' ? row.session : '';
  if (session === '' || row.accepted !== true) return null;
  return {
    session,
    accepted: true,
    log: typeof row.log === 'string' ? row.log : '',
  };
}

export interface VerifyCommand {
  kind: string;
  command: string;
  status: string;
  exitCode?: number;
  code: string;
  durationMs: number;
  output: string;
  truncated: boolean;
}

export interface VerifyReport {
  recordedAt: number;
  workspace: string;
  manifest: string;
  sandbox: string;
  dryRun: boolean;
  passed: number;
  total: number;
  commands: VerifyCommand[];
  error?: string;
  remote?: { target: string; workspace: string; port?: number };
}

export interface PullRequestInfo {
  number: number;
  url: string;
  state: string;
  draft: boolean;
  title: string;
}

export interface PrReport {
  recordedAt: number;
  title: string;
  markdown: string;
  error?: string;
  git?: {
    repo: string;
    branch: string;
    head: string;
    base: string;
    clean: boolean;
    changedFiles: number;
  } | null;
  publish?: {
    requested: boolean;
    attempted: boolean;
    pushed: boolean;
    branch: string;
    repo: string;
    pullRequest?: PullRequestInfo;
    error?: string;
  } | null;
}

export interface DeliveryReport {
  session: string;
  verify?: VerifyReport;
  pullRequest?: PrReport;
}

/** One check-run or legacy commit status row from `GET /api/sessions/{id}/ci`. */
export interface CiCheck {
  source: string;
  name: string;
  status: string;
  conclusion?: string;
  url: string;
  startedAt: string;
  completedAt: string;
}

export interface CiRun {
  id: number;
  name: string;
  event: string;
  status: string;
  conclusion?: string;
  branch: string;
  headSha: string;
  url: string;
  createdAt: string;
  updatedAt: string;
}

export interface CiReview {
  author: string;
  state: string;
  submittedAt: string;
}

export interface CiPullRequest {
  number: number;
  title: string;
  state: string;
  draft: boolean;
  merged: boolean;
  url: string;
  branch: string;
  base: string;
  requested: string[];
  reviews: CiReview[];
}

export interface CiStatus {
  repo: string;
  reference: string;
  sha: string;
  branch: string;
  state: string;
  legacyState: string;
  checks: CiCheck[];
  checksTruncated: boolean;
  runs: CiRun[];
  pr?: CiPullRequest;
  fetchedAt: number;
}

export interface CiStatusQuery {
  repo?: string;
  ref?: string;
  pr?: number;
}

export interface CiRerunRequest {
  repo: string;
  runId: number;
  failedOnly?: boolean;
  /** The server refuses a rerun without this wire-level confirmation. */
  confirm: true;
}

export interface CiRerunAccepted {
  repo: string;
  runId: number;
  failedOnly: boolean;
  accepted: boolean;
}

export type CiReviewEvent = 'approve' | 'request-changes' | 'comment';

export type CiMergeMethod = 'merge' | 'squash' | 'rebase';

export interface CiReviewRequest {
  repo: string;
  pr: number;
  event: CiReviewEvent;
  body?: string;
  /** The server refuses a review without this wire-level confirmation. */
  confirm: true;
}

export interface CiCommentRequest {
  repo: string;
  pr: number;
  body: string;
  /** The server refuses a comment without this wire-level confirmation. */
  confirm: true;
}

export interface CiMergeRequest {
  repo: string;
  pr: number;
  method?: CiMergeMethod;
  /** The server refuses a merge without this wire-level confirmation. */
  confirm: true;
}

/** Receipt for a submitted review, comment or merge. */
export interface CiActionReceipt {
  action: string;
  repo: string;
  pr: number;
  state: string;
  url: string;
  sha: string;
  message: string;
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null
    ? (value as Record<string, unknown>)
    : null;
}

function text(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback;
}

function number(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

function verifyReport(value: unknown): VerifyReport | undefined {
  const item = record(value);
  if (item === null) return undefined;
  const recordedAt = number(item['recordedAt']);
  const passed = number(item['passed']);
  const total = number(item['total']);
  if (recordedAt === undefined || passed === undefined || total === undefined) {
    return undefined;
  }
  const commands: VerifyCommand[] = [];
  const raw = item['commands'];
  if (Array.isArray(raw)) {
    for (const entry of raw) {
      const command = record(entry);
      if (command === null) continue;
      const status = text(command['status']);
      if (status === '') continue;
      const row: VerifyCommand = {
        kind: text(command['kind'], 'verify'),
        command: text(command['command']),
        status,
        code: text(command['code']),
        durationMs: number(command['durationMs']) ?? 0,
        output: text(command['output']),
        truncated: command['truncated'] === true,
      };
      const exitCode = number(command['exitCode']);
      if (exitCode !== undefined) row.exitCode = exitCode;
      commands.push(row);
    }
  }
  const report: VerifyReport = {
    recordedAt,
    workspace: text(item['workspace']),
    manifest: text(item['manifest'], '.h-agent/environment.json'),
    sandbox: text(item['sandbox']),
    dryRun: item['dryRun'] === true,
    passed,
    total,
    commands,
  };
  const error = text(item['error']);
  if (error !== '') report.error = error;
  const remote = record(item['remote']);
  if (remote !== null) {
    const target = text(remote['target']);
    if (target !== '') {
      const port = number(remote['port']);
      report.remote =
        port === undefined
          ? { target, workspace: text(remote['workspace']) }
          : { target, workspace: text(remote['workspace']), port };
    }
  }
  return report;
}

function prReport(value: unknown): PrReport | undefined {
  const item = record(value);
  if (item === null) return undefined;
  const recordedAt = number(item['recordedAt']);
  if (recordedAt === undefined) return undefined;
  const report: PrReport = {
    recordedAt,
    title: text(item['title']),
    markdown: text(item['markdown']),
  };
  const error = text(item['error']);
  if (error !== '') report.error = error;
  const git = record(item['git']);
  if (git !== null) {
    report.git = {
      repo: text(git['repo']),
      branch: text(git['branch']),
      head: text(git['head']),
      base: text(git['base']),
      clean: git['clean'] === true,
      changedFiles: number(git['changedFiles']) ?? 0,
    };
  }
  const publish = record(item['publish']);
  if (publish !== null) {
    const row: NonNullable<PrReport['publish']> = {
      requested: publish['requested'] === true,
      attempted: publish['attempted'] === true,
      pushed: publish['pushed'] === true,
      branch: text(publish['branch']),
      repo: text(publish['repo']),
    };
    const pull = record(publish['pullRequest']);
    if (pull !== null) {
      const pullNumber = number(pull['number']);
      if (pullNumber !== undefined) {
        row.pullRequest = {
          number: pullNumber,
          url: text(pull['url']),
          state: text(pull['state']),
          draft: pull['draft'] === true,
          title: text(pull['title']),
        };
      }
    }
    const publishError = text(publish['error']);
    if (publishError !== '') row.error = publishError;
    report.publish = row;
  }
  return report;
}

/** Decode the answer. Anything unrecognisable becomes an empty report. */
export function parseDelivery(value: unknown): DeliveryReport {
  const item = record(value);
  if (item === null) return { session: '' };
  const report: DeliveryReport = { session: text(item['session']) };
  const verify = verifyReport(item['verify']);
  if (verify !== undefined) report.verify = verify;
  const pullRequest = prReport(item['pullRequest']);
  if (pullRequest !== undefined) report.pullRequest = pullRequest;
  return report;
}

/** `2/3 passed` — counts only, never a percentage from a missing denominator. */
export function verifySummary(report: VerifyReport): string {
  return `${String(report.passed)}/${String(report.total)} passed`;
}

function stringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const out: string[] = [];
  for (const entry of value) {
    if (typeof entry === 'string' && entry !== '') out.push(entry);
  }
  return out;
}

function ciChecks(value: unknown): CiCheck[] {
  if (!Array.isArray(value)) return [];
  const out: CiCheck[] = [];
  for (const entry of value) {
    const row = record(entry);
    if (row === null) continue;
    const name = text(row['name']);
    if (name === '') continue;
    const check: CiCheck = {
      source: text(row['source'], 'check'),
      name,
      status: text(row['status']),
      url: text(row['url']),
      startedAt: text(row['startedAt']),
      completedAt: text(row['completedAt']),
    };
    const conclusion = text(row['conclusion']);
    if (conclusion !== '') check.conclusion = conclusion;
    out.push(check);
  }
  return out;
}

function ciRuns(value: unknown): CiRun[] {
  if (!Array.isArray(value)) return [];
  const out: CiRun[] = [];
  for (const entry of value) {
    const row = record(entry);
    if (row === null) continue;
    const id = number(row['id']);
    if (id === undefined || id <= 0) continue;
    const run: CiRun = {
      id,
      name: text(row['name']),
      event: text(row['event']),
      status: text(row['status']),
      branch: text(row['branch']),
      headSha: text(row['headSha']),
      url: text(row['url']),
      createdAt: text(row['createdAt']),
      updatedAt: text(row['updatedAt']),
    };
    const conclusion = text(row['conclusion']);
    if (conclusion !== '') run.conclusion = conclusion;
    out.push(run);
  }
  return out;
}

function ciPullRequest(value: unknown): CiPullRequest | undefined {
  const item = record(value);
  if (item === null) return undefined;
  const pullNumber = number(item['number']);
  if (pullNumber === undefined || pullNumber <= 0) return undefined;
  const reviews: CiReview[] = [];
  const rawReviews = item['reviews'];
  if (Array.isArray(rawReviews)) {
    for (const entry of rawReviews) {
      const row = record(entry);
      if (row === null) continue;
      reviews.push({
        author: text(row['author']),
        state: text(row['state']),
        submittedAt: text(row['submittedAt']),
      });
    }
  }
  return {
    number: pullNumber,
    title: text(item['title']),
    state: text(item['state']),
    draft: item['draft'] === true,
    merged: item['merged'] === true,
    url: text(item['url']),
    branch: text(item['branch']),
    base: text(item['base']),
    requested: stringList(item['requested']),
    reviews,
  };
}

/** Decode `GET /api/sessions/{id}/ci`. A missing repo makes the answer invalid. */
export function parseCiStatus(value: unknown): CiStatus | null {
  const item = record(value);
  if (item === null) return null;
  const repo = text(item['repo']);
  if (repo === '') return null;
  const status: CiStatus = {
    repo,
    reference: text(item['reference']),
    sha: text(item['sha']),
    branch: text(item['branch']),
    state: text(item['state'], 'none'),
    legacyState: text(item['legacyState']),
    checks: ciChecks(item['checks']),
    checksTruncated: item['checksTruncated'] === true,
    runs: ciRuns(item['runs']),
    fetchedAt: number(item['fetchedAt']) ?? 0,
  };
  const pr = ciPullRequest(item['pr']);
  if (pr !== undefined) status.pr = pr;
  return status;
}

/** Decode the 202 body of `POST /api/sessions/{id}/ci/rerun`. */
export function parseCiRerunAccepted(value: unknown): CiRerunAccepted | null {
  const item = record(value);
  if (item === null) return null;
  const runId = number(item['runId']);
  const repo = text(item['repo']);
  if (item['accepted'] !== true || runId === undefined || runId <= 0 || repo === '') {
    return null;
  }
  return {
    repo,
    runId,
    failedOnly: item['failedOnly'] === true,
    accepted: true,
  };
}

/** Decode the 200 body of `POST /api/sessions/{id}/ci/{review,comment,merge}`. */
export function parseCiActionReceipt(value: unknown): CiActionReceipt | null {
  const item = record(value);
  if (item === null) return null;
  const action = text(item['action']);
  const repo = text(item['repo']);
  const pr = number(item['pr']);
  const state = text(item['state']);
  if (action === '' || repo === '' || pr === undefined || pr <= 0 || state === '') {
    return null;
  }
  return {
    action,
    repo,
    pr,
    state,
    url: text(item['url']),
    sha: text(item['sha']),
    message: text(item['message']),
  };
}
