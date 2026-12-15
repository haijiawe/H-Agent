// The last `haijiawe verify` and `haijiawe pr` reports recorded for one session.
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
    manifest: text(item['manifest'], '.haijiawe/environment.json'),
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
