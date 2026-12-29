// The store's turn-control verbs, the ones SessionView hands to the Composer:
// steerTurn (§4.10) and cancelTurn (§4.9). The Composer owns *when* to call
// them; the store owns *what* reaches the wire and how a failure is reported.
//
// No start() here on purpose: these are mutation paths, and the stream machine
// is covered by api/stream.test.ts. Frame batching is neutralised with a
// synchronous scheduleFrame so a failure is observable without timers.
//
// The compressed-block describe at the end is the exception: it drives start()
// once, because building the block list is a flush-time job and the wiring from
// log to marked row is exactly what it has to prove.
import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../api/core/client';
import type { AgentApi } from '../../api/core/client';
import type { TeamEnqueueRequest } from '../../api/control/control';
import type { EventsPage, SessionDetail } from '../../api/core/types';
import type { EventEnvelope } from '../../api/core/events';
import { SessionStore } from './sessionStore';

const sessionDetail: SessionDetail = {
  id: 'sess-1',
  createdAt: 1_700_000_000_000,
  updatedAt: 1_700_000_001_000,
  status: 'idle',
  lastSeq: 1,
  turns: 0,
  workspace: 'C:\\work\\repo',
  model: 'deepseek-v4',
};

const emptyPage: EventsPage = {
  sessionId: 'sess-1',
  from: 0,
  to: 0,
  lastSeq: 0,
  events: [],
  nextAfter: 0,
};

function fakeApi(overrides: Partial<AgentApi> = {}): AgentApi {
  const base: AgentApi = {
    listSessions: vi.fn(async () => ({ sessions: [] })),
    getSession: vi.fn(async () => sessionDetail),
    events: vi.fn(async () => emptyPage),
    postMessage: vi.fn(async () => ({ seq: 2, accepted: true, deduplicated: false })),
    cancel: vi.fn(async () => ({ cancelled: true, seq: 2 })),
    steer: vi.fn(async () => ({ seq: 3, accepted: true, deduplicated: false })),
    decide: vi.fn(async () => ({ approvalId: 'apr-1', decision: 'allow' as const, seq: 4 })),
    workbenches: vi.fn(async () => ({ workbenches: [], approvals: [], defaultApprove: '' })),
    createSession: vi.fn(async () => ({ session: sessionDetail, lastSeq: 1 })),
    switchWorkbench: vi.fn(async () => ({ sessionId: 'sess-1', workbench: 'general', seq: 2 })),
    setApprove: vi.fn(async () => ({ sessionId: 'sess-1', approve: 'web', seq: 2 })),
    runCommand: vi.fn(async () => ({ sessionId: 'sess-1', command: '/plan', name: 'plan', seq: 3 })),
    recordFeedback: vi.fn(async () => ({ sessionId: 'sess-1', targetSeq: 2, rating: 'like' as const, seq: 3 })),
    downloadLog: vi.fn(async () => new Blob()),
    compactSession: vi.fn(async () => ({ sessionId: 'sess-1', compacted: false })),
    capabilities: vi.fn(async () => ({
      mode: 'workspace-write',
      workspace: 'C:/work',
      model: 'm1',
      plugins: [],
      experts: [],
      teams: [],
      bundles: [],
      skills: [],
      mcp: [],
    })),
    providers: vi.fn(async () => ({
      available: false,
      provider: '',
      account: '',
      accountSeparated: true,
      label: '',
      model: '',
      api: '',
      endpoint: '',
      auth: '',
      credential: '',
      contextWindowTokens: 0,
      maxOutputTokens: 0,
      defaults: { temperature: null, topP: null, maxOutputTokens: 0, reasoningEffort: '' },
      fallback: [],
      lines: [],
      note: '',
    })),
    doctor: vi.fn(async () => ({
      version: '0.4.0',
      os: 'windows',
      arch: 'x86_64',
      rustVersion: '',
      configPath: '',
      workspace: '',
      durationMs: 0,
      checks: [],
    })),
    indexStats: vi.fn(async () => ({
      available: false,
      db: '',
      mode: '',
      stats: null,
      message: '',
    })),
    rebuildIndex: vi.fn(async () => ({
      available: true,
      db: 'index.db',
      mode: 'rebuilt',
      stats: { sessions: 0, events: 0, bytes: 0 },
      message: '',
    })),
    selectProvider: vi.fn(async () => ({
      provider: '',
      account: '',
      label: '',
      model: '',
      restartRequired: true,
      message: '',
    })),
    setProviderKey: vi.fn(async () => ({
      provider: '',
      account: '',
      label: '',
      model: '',
      restartRequired: true,
      message: '',
    })),
    startProviderOAuth: vi.fn(async () => ({
      id: 'login',
      provider: '',
      account: '',
      state: 'starting',
    })),
    providerOAuthStatus: vi.fn(async () => ({
      id: 'login',
      provider: '',
      account: '',
      state: 'done',
      url: '',
      code: '',
      message: '',
    })),
    probeProvider: vi.fn(async (provider: string, model: string, account: string) => ({
      ok: true,
      provider,
      account,
      model,
      status: 200,
      latencyMs: 1,
      message: '',
    })),
    teams: vi.fn(async () => ({ boards: [] })),
    getGoal: vi.fn(async () => null),
    startGoal: vi.fn(async () => null),
    endGoal: vi.fn(async () => null),
    inbox: vi.fn(async () => ({ nextTurn: [], nextStep: [], lastSeq: 0, paused: false })),
    editInbox: vi.fn(async (id: string) => ({ id, seq: 1 })),
    steerInbox: vi.fn(async (id: string) => ({ id, seq: 1 })),
    cancelInbox: vi.fn(async (_id: string, messageId: string) => ({
      id: messageId,
      cancelled: true,
      seq: 1,
    })),
    moveInbox: vi.fn(async (_id: string, messageId: string, toIndex: number) => ({
      id: messageId,
      toIndex,
      seq: 1,
    })),
    pauseInbox: vi.fn(async (_id: string, paused: boolean) => ({ paused, seq: 1 })),
    presents: vi.fn(async () => ({ presents: [], skipped: 0, truncated: false, note: null })),
    schedules: vi.fn(async () => ({ tasks: [], path: '', diagnostics: [] })),
    addSchedule: vi.fn(async () => ({ tasks: [], path: '', diagnostics: [] })),
    removeSchedule: vi.fn(async () => ({ tasks: [], path: '', diagnostics: [] })),
    updateSchedule: vi.fn(async () => ({ tasks: [], path: '', diagnostics: [] })),
    runSchedule: vi.fn(async () => ({ tasks: [], path: '', diagnostics: [] })),
    searchWorkspace: vi.fn(async () => ({ query: '', files: 0, truncated: false, hits: [] })),
    searchAll: vi.fn(async () => ({ query: '', sessions: 0, truncated: false, hits: [], diagnostics: [] })),
    // 计划面板不住在这里，但 AgentApi 是同一张接口：少一个方法 tsc 会红。
    // updatedAtSeq 为 0 是「从没写过计划」，在测试里也是事实而不是失败。
    todos: vi.fn(async () => ({ todos: [], updatedAtSeq: 0 })),
    activity: vi.fn(async () => ({ calls: [] })),
    renameSession: vi.fn(async (id: string, title: string) => ({ sessionId: id, title, seq: 1 })),
    regenerateTitle: vi.fn(async (id: string) => ({ sessionId: id, title: 'New title', seq: 2 })),
    archiveSession: vi.fn(async (id: string) => ({ sessionId: id, archived: true, seq: 1 })),
    deleteSession: vi.fn(async (id: string) => ({ sessionId: id, deleted: true })),
    subagents: vi.fn(async () => ({ session: '', count: 0, subagents: [] })),
    delivery: vi.fn(async () => ({ session: '' })),
    promptSubagent: vi.fn(async (_id: string, child: string) => ({ child, accepted: true })),
    interruptSubagent: vi.fn(async (_id: string, child: string) => ({ child, accepted: true })),
    teamRoster: vi.fn(async () => ({ roots: [], teams: [] })),
    teamLog: vi.fn(async (board: string) => ({ board, log: '', truncated: false })),
    dispatchTeam: vi.fn(async (team: string) => ({
      team,
      board: `${team}-20261203-120000`,
      pid: 1,
      log: '',
    })),
    stopTeam: vi.fn(async (board: string) => ({ board, stopped: true, requested: true })),
    retryTeam: vi.fn(async (team: string) => ({ team, board: `${team}-b`, pid: 1, log: '' })),
    enqueueTask: vi.fn(async (board: string, request: TeamEnqueueRequest) => ({
      board,
      id: 't1',
      subject: request.subject,
      status: 'pending',
      owner: null,
      blockedBy: request.blockedBy ?? [],
      waitingOn: [],
      missing: [],
      attempts: 0,
      lastError: null,
      maxAttempts: request.maxAttempts ?? null,
      ready: true,
    })),
    retryTeamTask: vi.fn(async (board: string, id: string) => ({
      board,
      id,
      subject: '',
      status: 'pending',
      owner: null,
      blockedBy: [],
      waitingOn: [],
      missing: [],
      attempts: 1,
      lastError: null,
      maxAttempts: null,
      ready: true,
    })),
    reopenTeamTask: vi.fn(async (board: string, id: string) => ({
      board,
      id,
      subject: '',
      status: 'pending',
      owner: null,
      blockedBy: [],
      waitingOn: [],
      missing: [],
      attempts: 1,
      lastError: null,
      maxAttempts: null,
      ready: true,
    })),
    selectModel: vi.fn(async (model: string) => ({ model, runtime: true, message: 'switched' })),
    currentModel: vi.fn(async () => ({ model: 'deepseek-v4', runtime: true })),
    providerCatalog: vi.fn(async () => ({
      ok: true,
      provider: 'openai',
      account: '',
      status: 200,
      latencyMs: 0,
      models: [],
      truncated: false,
      message: '',
    })),
    providerCatalogDraft: vi.fn(async () => ({
      ok: true,
      provider: 'draft',
      account: '',
      status: 200,
      latencyMs: 0,
      models: [],
      truncated: false,
      message: '',
    })),
    saveProviderDefaults: vi.fn(async () => ({
      provider: 'openai',
      model: 'm1',
      defaults: { temperature: null, topP: null, maxOutputTokens: 0, reasoningEffort: '' },
      restartRequired: true,
      message: '',
    })),
    publishPr: vi.fn(async () => ({ session: 'sess-1', accepted: true, log: '' })),
    ciStatus: vi.fn(async () => ({
      repo: 'o/r',
      reference: '',
      sha: '',
      branch: '',
      state: 'none',
      legacyState: '',
      checks: [],
      checksTruncated: false,
      runs: [],
      fetchedAt: 0,
    })),
    rerunCi: vi.fn(async (_id: string, request: { repo: string; runId: number; failedOnly?: boolean; confirm: true }) => ({
      repo: request.repo,
      runId: request.runId,
      failedOnly: request.failedOnly === true,
      accepted: true,
    })),
    reviewCi: vi.fn(async () => ({
      action: 'review',
      repo: 'acme/demo',
      pr: 1,
      state: 'APPROVED',
      url: '',
      sha: '',
      message: '',
    })),
    commentCi: vi.fn(async () => ({
      action: 'comment',
      repo: 'acme/demo',
      pr: 1,
      state: 'created',
      url: '',
      sha: '',
      message: '',
    })),
    mergeCi: vi.fn(async () => ({
      action: 'merge',
      repo: 'acme/demo',
      pr: 1,
      state: 'merged',
      url: '',
      sha: '',
      message: '',
    })),
    githubCredential: vi.fn(async () => ({
      available: true,
      saved: false,
      backend: 'windows-credential-manager',
      note: 'no token',
    })),
    saveGithubCredential: vi.fn(async () => ({
      available: true,
      saved: true,
      backend: 'windows-credential-manager',
      note: 'saved',
    })),
    removeGithubCredential: vi.fn(async () => ({
      available: true,
      saved: false,
      backend: 'windows-credential-manager',
      note: 'removed',
    })),
    spawnSubagent: vi.fn(async () => ({
      session: 'sess-1',
      child: 'c',
      name: 'agent-1',
      accepted: true,
      log: '',
    })),
    retrySubagent: vi.fn(async () => ({
      session: 'sess-1',
      child: 'c',
      name: 'agent-1',
      accepted: true,
      log: '',
    })),
    usage: vi.fn(async () => ({
      session: 'sess-1',
      model: '',
      turns: 0,
      reportedMessages: 0,
      inputTokens: 0,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      contextTokens: 0,
      compactions: 0,
      pricedMessages: 0,
      unpricedMessages: 0,
      costUsd: null,
    })),
    skills: vi.fn(async () => ({ roots: [], skills: [], warnings: [], skipped: [] })),
    skill: vi.fn(async (name: string) => ({
      name,
      description: '',
      body: '',
      root: '',
      dir: '',
      path: '',
      enabled: true,
      advanced: {
        argumentHint: '',
        userInvocable: null,
        disableModelInvocation: null,
        context: '',
        paths: [],
        allowedTools: '',
        license: '',
        compatibility: '',
      },
    })),
    setSkillEnabled: vi.fn(async (name: string, enabled: boolean) => ({ name, enabled, message: '' })),
    updateSkill: vi.fn(async (name: string) => ({ name, enabled: true, message: '' })),
    updateSkillRoots: vi.fn(async (request: { roots: string[] }) => ({
      roots: request.roots,
      skills: [],
      warnings: [],
      skipped: [],
    })),
    installSkill: vi.fn(async () => ({ name: '', enabled: true, message: '' })),
    createSkill: vi.fn(async () => ({ name: '', enabled: true, message: '' })),
    deleteSkill: vi.fn(async (name: string) => ({ name, enabled: false, message: '' })),
    openSkill: vi.fn(async (name: string, request: { target: 'file' | 'folder' }) => ({
      name,
      target: request.target,
      path: '',
      opened: true,
      message: '',
    })),
    mcpServers: vi.fn(async () => ({ servers: [] })),
    setMcpEnabled: vi.fn(async (name: string, enabled: boolean) => ({ name, enabled, message: '' })),
    updateMcp: vi.fn(async (name: string) => ({ name, enabled: true, message: '' })),
    installMcp: vi.fn(async () => ({ name: '', enabled: true, message: '' })),
    scanMcpImports: vi.fn(async () => ({ sources: [] })),
    importMcp: vi.fn(async () => ({ imported: [], skipped: [], message: '' })),
    removeMcp: vi.fn(async (name: string) => ({ name, enabled: false, message: '' })),
    probeMcp: vi.fn(async (name: string) => ({
      name,
      ok: true,
      status: 'connected',
      serverName: name,
      serverVersion: '',
      error: '',
      tools: [],
      elapsedMs: 0,
    })),
    mcpLog: vi.fn(async () => ({ entries: [] })),
    mcpOAuthStatus: vi.fn(async (name: string) => ({
      name,
      configured: false,
      authorized: false,
      expiresAt: 0,
      tokenPath: '',
      error: '',
    })),
    startMcpOAuth: vi.fn(async (name: string) => ({ name, enabled: true, message: '' })),
    logoutMcpOAuth: vi.fn(async (name: string) => ({
      name,
      configured: false,
      authorized: false,
      expiresAt: 0,
      tokenPath: '',
      error: '',
    })),
    market: vi.fn(async () => ({ root: '', bundles: [] })),
    searchMarket: vi.fn(async () => ({ query: '', host: '', bundles: [] })),
    installMarket: vi.fn(async (request: { name: string }) => ({ name: request.name, version: '', message: '' })),
    removeMarket: vi.fn(async (name: string) => ({ name, version: '', message: '' })),
    rollbackMarket: vi.fn(async (name: string) => ({ name, version: '', message: '' })),
    worktrees: vi.fn(async () => ({ worktrees: [], root: '', diagnostics: [] })),
    worktreeAction: vi.fn(async () => ({ worktrees: [], root: '', diagnostics: [] })),
    checkpoints: vi.fn(async () => ({ checkpoints: [], path: '', diagnostics: [] })),
    restoreCheckpoint: vi.fn(async () => ({
      restored: [],
      removed: [],
      partial: false,
      failed: null,
      checkpoints: { checkpoints: [], path: '', diagnostics: [] },
    })),
    discardCheckpoint: vi.fn(async () => ({ checkpoints: [], path: '', diagnostics: [] })),
    // 改动面板不住在会话存储里，但 AgentApi 是同一个接口：少一个方法，这个假实现
    // 就通不过类型检查。空列表在这里是事实，不是失败。
    diff: vi.fn(async () => []),
    revertFile: vi.fn(async () => ({ path: 'src/main.rs', bytes: 0, sha256: '' })),
    // 记忆不属于会话日志，但 AgentApi 是同一个接口：少一个方法，这个假实现
    // 就通不过类型检查。空列表在这里是事实，不是失败。
    memory: vi.fn(async () => ({ entries: [], path: '' })),
    remember: vi.fn(async () => ({
      v: 1,
      seq: 1,
      id: 'mem-1',
      ts: 0,
      scope: 'global',
      workspace: '',
      text: '',
    })),
    forget: vi.fn(async () => ({
      v: 1,
      seq: 2,
      id: 'mem-2',
      ts: 0,
      scope: 'global',
      workspace: '',
      forget: 'mem-1',
    })),
    workbench: vi.fn(async () => {
      throw new Error('unused');
    }),
    createWorkbench: vi.fn(async () => {
      throw new Error('unused');
    }),
    updateWorkbench: vi.fn(async () => {
      throw new Error('unused');
    }),
    deleteWorkbench: vi.fn(async () => {
      throw new Error('unused');
    }),
  };
  return { ...base, ...overrides };
}

function storeFor(api: AgentApi): SessionStore {
  return new SessionStore({
    api,
    sessionId: 'sess-1',
    token: 'tok',
    // Publish inline instead of waiting for a frame: no fake timers needed.
    scheduleFrame: () => 0,
    // The retry schedule is a list of waits, so a test that walks it does not
    // spend the real four seconds the browser would.
    retry: { delaysMs: [1, 1, 1], wait: async () => undefined },
  });
}

/** A fetch that never reached the server, the way the browser reports it. */
function networkFailure(): Promise<never> {
  return Promise.reject(new TypeError('Failed to fetch'));
}

describe('SessionStore.steerTurn', () => {
  it('posts the trimmed text to /steer for this session and never to /messages', async () => {
    const api = fakeApi();
    const store = storeFor(api);

    await expect(store.steerTurn('  also check the retry path  ')).resolves.toBe(true);

    expect(api.steer).toHaveBeenCalledTimes(1);
    expect(api.steer).toHaveBeenCalledWith('sess-1', 'also check the retry path');
    expect(api.postMessage).not.toHaveBeenCalled();
    expect(store.getSnapshot().actionError).toBeNull();
  });

  it('does not call the API for empty or whitespace-only text', async () => {
    const api = fakeApi();
    const store = storeFor(api);

    await expect(store.steerTurn('')).resolves.toBe(false);
    await expect(store.steerTurn('  \n\t ')).resolves.toBe(false);

    expect(api.steer).not.toHaveBeenCalled();
    expect(store.getSnapshot().actionError).toBeNull();
  });

  it('reports a 409 conflict as actionError and resolves false', async () => {
    const api = fakeApi({
      steer: vi.fn(async () => {
        throw new ApiError('conflict', 'no turn is running', 409);
      }),
    });
    const store = storeFor(api);

    await expect(store.steerTurn('too late')).resolves.toBe(false);

    // `${code}: ${message}` is what SessionView renders in its role="alert".
    expect(store.getSnapshot().actionError).toBe('conflict: no turn is running');
    // A failed steer must not change the derived status by itself.
    expect(store.getSnapshot().status).toBe('idle');
  });

  it('surfaces a non-ApiError failure by its message', async () => {
    const api = fakeApi({
      steer: vi.fn(async () => {
        throw new Error('socket hang up');
      }),
    });
    const store = storeFor(api);

    await expect(store.steerTurn('still there?')).resolves.toBe(false);
    expect(store.getSnapshot().actionError).toBe('socket hang up');
  });
});

describe('SessionStore.retryLastTurn', () => {
  it('calls the endpoint through the api object so a class method keeps its receiver', async () => {
    const api = fakeApi();
    let receiver: unknown = null;
    api.retryLastTurn = async function (this: AgentApi, id: string) {
      receiver = this;
      expect(id).toBe('sess-1');
      return { seq: 7, accepted: true, deduplicated: false };
    };
    const store = storeFor(api);

    await expect(store.retryLastTurn()).resolves.toBe(true);
    expect(receiver).toBe(api);
    expect(store.getSnapshot().actionError).toBeNull();
  });

  it('reports a conflict and keeps it visible as actionError', async () => {
    const api = fakeApi({
      retryLastTurn: vi.fn(async () => {
        throw new ApiError('conflict', 'the last turn did not fail', 409);
      }),
    });
    const store = storeFor(api);

    await expect(store.retryLastTurn()).resolves.toBe(false);
    expect(store.getSnapshot().actionError).toBe('conflict: the last turn did not fail');
  });
});

describe('SessionStore.cancelTurn', () => {
  it('posts to /cancel for this session and resolves true', async () => {
    const api = fakeApi();
    const store = storeFor(api);

    await expect(store.cancelTurn()).resolves.toBe(true);

    expect(api.cancel).toHaveBeenCalledTimes(1);
    expect(api.cancel).toHaveBeenCalledWith('sess-1');
    // Cancel is the server's verb: the store must not write or guess the ending.
    expect(api.postMessage).not.toHaveBeenCalled();
    expect(api.steer).not.toHaveBeenCalled();
    expect(store.getSnapshot().actionError).toBeNull();
  });

  it('reports a failed cancel instead of pretending the turn stopped', async () => {
    const api = fakeApi({
      cancel: vi.fn(async () => {
        throw new ApiError('not_found', 'session sess-1 does not exist', 404);
      }),
    });
    const store = storeFor(api);

    await expect(store.cancelTurn()).resolves.toBe(false);
    expect(store.getSnapshot().actionError).toBe('not_found: session sess-1 does not exist');
  });
});

/** A socket that never opens: these tests are about the flush, not the wire. */
class FakeWebSocket {
  static instances: FakeWebSocket[] = [];
  readonly url: string;
  readyState = 0;
  onopen: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  constructor(url: string) {
    this.url = url;
    FakeWebSocket.instances.push(this);
  }
  send(): void {
    // the store sends a resume frame at most; not under test here
  }
  close(): void {
    this.readyState = 3;
  }
}

function envelope(seq: number, type: string, payload?: unknown): EventEnvelope {
  return {
    v: 1,
    seq,
    id: `e${String(seq)}`,
    ts: 1_700_000_000_000 + seq,
    session: 'sess-1',
    type,
    ...(payload === undefined ? {} : { payload }),
  };
}

async function until(predicate: () => boolean, timeoutMs = 2000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) throw new Error('until: the condition never held');
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

describe('SessionStore flush with compressed blocks', () => {
  const BLOCK = 'ffffffffffffffffffffffffffffffff';

  function pageOf(events: EventEnvelope[]): EventsPage {
    const lastSeq = events.length;
    return { sessionId: 'sess-1', from: 1, to: lastSeq, lastSeq, events, nextAfter: lastSeq };
  }

  function storeThatFlushes(api: AgentApi): SessionStore {
    return new SessionStore({
      api,
      sessionId: 'sess-1',
      token: 'tok',
      // A real macrotask: the flush happens off the loadInitial promise, so the
      // test observes the same ordering the browser gets.
      scheduleFrame: (callback) => setTimeout(callback, 0),
    });
  }

  it('publishes the blocks and marks the rows they hide', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi({
        events: vi.fn(async () =>
          pageOf([
            envelope(1, 'user/message', { text: 'one' }),
            envelope(2, 'user/message', { text: 'two' }),
            envelope(3, 'user/message', { text: 'three' }),
            envelope(4, 'context/compressed', { blockId: BLOCK, from: 2, to: 3, summary: 'a summary', messages: 2 }),
          ]),
        ),
      });
      const store = storeThatFlushes(api);
      store.start();
      await until(() => store.getSnapshot().rows.length >= 4);

      const snapshot = store.getSnapshot();
      expect(snapshot.blocks).toEqual([
        { blockId: BLOCK, from: 2, to: 3, seq: 4, toBeyondHead: false, messages: 2 },
      ]);
      expect(snapshot.rows.map((row) => row.kind)).toEqual(['user', 'user', 'user', 'compressed']);
      // The note itself is not a record the model was sent, so it is not marked.
      expect(snapshot.rows.filter((row) => row.foldedBy !== undefined).map((row) => row.seq)).toEqual([2, 3]);
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('keeps a range that runs past lastSeq open instead of clamping it', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi({
        events: vi.fn(async () =>
          pageOf([
            envelope(1, 'user/message', { text: 'one' }),
            envelope(2, 'user/message', { text: 'two' }),
            // `to` is past every seq this window has been sent: the writer
            // covered records that have not arrived here yet.
            envelope(3, 'context/compressed', { blockId: BLOCK, from: 1, to: 9, summary: 'a summary' }),
          ]),
        ),
      });
      const store = storeThatFlushes(api);
      store.start();
      await until(() => store.getSnapshot().rows.length >= 3);

      const snapshot = store.getSnapshot();
      expect(snapshot.blocks[0]).toMatchObject({ from: 1, to: 9, toBeyondHead: true });
      // Nothing is clamped: the seqs that do exist are marked, and the range stays
      // as written so seqs 4..9 are marked when they arrive.
      expect(snapshot.rows.filter((row) => row.foldedBy !== undefined).map((row) => row.seq)).toEqual([1, 2]);
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
describe('SessionStore — 首屏读取失败', () => {
  /** A store that publishes for real, with the retry schedule flattened. */
  function storing(api: AgentApi): SessionStore {
    return new SessionStore({
      api,
      sessionId: 'sess-1',
      token: 'tok',
      scheduleFrame: (callback) => {
        setTimeout(callback, 0);
        return 0;
      },
      retry: { delaysMs: [1, 1, 1], wait: async () => undefined },
    });
  }

  it('一次没到服务器的读取会自己再试，成功后不留下错误', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      let calls = 0;
      const api = fakeApi({
        getSession: vi.fn(async () => {
          calls += 1;
          if (calls === 1) return await networkFailure();
          return sessionDetail;
        }),
      });
      const store = storing(api);
      store.start();
      await until(() => store.getSnapshot().session !== null);

      expect(api.getSession).toHaveBeenCalledTimes(2);
      expect(store.getSnapshot().loadError).toBeNull();
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('重试用尽之后把错误交给页面，并且不是「上一次操作失败」', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi({ getSession: vi.fn(async () => await networkFailure()) });
      const store = storing(api);
      store.start();
      await until(() => store.getSnapshot().loadError !== null);

      // 初次 + 三次重试：delaysMs 有三个等待，所以一共四次尝试。
      expect(api.getSession).toHaveBeenCalledTimes(4);
      const snapshot = store.getSnapshot();
      expect(snapshot.loadError).toBe('Failed to fetch');
      expect(snapshot.actionError).toBeNull();
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('401 这种重试也不会有别的结果的失败只读一次', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi({
        getSession: vi.fn(async () => {
          throw new ApiError('unauthorized', 'bad token', 401);
        }),
      });
      const store = storing(api);
      store.start();
      await until(() => store.getSnapshot().loadError !== null);

      expect(api.getSession).toHaveBeenCalledTimes(1);
      expect(store.getSnapshot().loadError).toBe('unauthorized: bad token');
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('页面上的「重试」会再读一次，成功之后错误消失', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      let calls = 0;
      const api = fakeApi({
        getSession: vi.fn(async () => {
          calls += 1;
          if (calls <= 4) throw new ApiError('internal', 'database is locked', 503);
          return sessionDetail;
        }),
      });
      const store = storing(api);
      store.start();
      await until(() => store.getSnapshot().loadError !== null);
      expect(store.getSnapshot().loadError).toBe('internal: database is locked');

      store.reload();
      await until(() => store.getSnapshot().session !== null);
      expect(store.getSnapshot().loadError).toBeNull();
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SessionStore 长会话分页', () => {
  function pagingStore(api: AgentApi): SessionStore {
    return new SessionStore({
      api,
      sessionId: 'sess-1',
      token: 'tok',
      pageSize: 3,
      scheduleFrame: (callback) => setTimeout(callback, 0),
      retry: { delaysMs: [1, 1, 1], wait: async () => undefined },
    });
  }

  it('首屏只读最后一页，加载更早时向前 prepend', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const detail = { ...sessionDetail, lastSeq: 5 };
      const tail: EventsPage = {
        sessionId: 'sess-1', from: 3, to: 5, lastSeq: 5, nextAfter: 5,
        events: [
          envelope(3, 'user/message', { text: 'third' }),
          envelope(4, 'user/message', { text: 'fourth' }),
          envelope(5, 'user/message', { text: 'fifth' }),
        ],
      };
      const older: EventsPage = {
        sessionId: 'sess-1', from: 1, to: 2, lastSeq: 5, nextAfter: 2,
        events: [
          envelope(1, 'user/message', { text: 'first' }),
          envelope(2, 'user/message', { text: 'second' }),
        ],
      };
      const api = fakeApi({
        getSession: vi.fn(async () => detail),
        events: vi.fn(async (_id, _after, _limit, before) => before === 6 ? tail : older),
      });
      const store = pagingStore(api);
      store.start();
      await until(() => store.getSnapshot().rowKeys.length >= 3);

      expect(api.events).toHaveBeenCalledWith('sess-1', 0, 3, 6);
      expect(store.getSnapshot().hasOlder).toBe(true);
      expect(store.getSnapshot().rowKeys[0]).toContain(':3');

      await store.loadOlder();
      await until(() => store.getSnapshot().rowKeys.length >= 5);

      expect(api.events).toHaveBeenLastCalledWith('sess-1', 0, 3, 3);
      expect(store.getSnapshot().hasOlder).toBe(false);
      expect(store.getSnapshot().rowKeys[0]).toContain(':1');
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SessionStore 标题补读', () => {
  const TEXT = '把 README 的第一行改成 hello';

  // storeFor() injects scheduleFrame: () => 0, which swallows the callback:
  // nothing is ever published, so a test that waits on getSnapshot() would
  // hang. These two tests watch published state, so they need a real flush.
  function flushingStore(api: AgentApi): SessionStore {
    return new SessionStore({
      api,
      sessionId: 'sess-1',
      token: 'tok',
      scheduleFrame: (callback) => setTimeout(callback, 0),
    });
  }

  function pushUserMessage(sock: FakeWebSocket): void {
    sock.onmessage?.({
      data: JSON.stringify({ kind: 'event', protocol: 1, event: envelope(1, 'user/message', { text: TEXT }) }),
    } as MessageEvent);
  }

  it('首条用户消息到达后补读一次 HTTP detail，把标题带进头部', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      let calls = 0;
      const api = fakeApi({
        getSession: vi.fn(async () => {
          calls += 1;
          return calls === 1 ? sessionDetail : { ...sessionDetail, title: TEXT };
        }),
      });
      const store = flushingStore(api);
      const before = FakeWebSocket.instances.length;
      store.start();
      await until(() => FakeWebSocket.instances.length > before);
      await until(() => store.getSnapshot().session !== null);
      pushUserMessage(FakeWebSocket.instances[before]!);
      await until(() => store.getSnapshot().session?.title === TEXT);
      expect(api.getSession).toHaveBeenCalledTimes(2);
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('已经有标题的会话不再补读', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi({
        getSession: vi.fn(async () => ({ ...sessionDetail, title: '旧名字' })),
      });
      const store = flushingStore(api);
      const before = FakeWebSocket.instances.length;
      store.start();
      await until(() => FakeWebSocket.instances.length > before);
      await until(() => store.getSnapshot().session !== null);
      pushUserMessage(FakeWebSocket.instances[before]!);
      await until(() => store.getSnapshot().rows.length >= 1);
      expect(api.getSession).toHaveBeenCalledTimes(1);
      expect(store.getSnapshot().session?.title).toBe('旧名字');
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('SessionStore 审批模式切换', () => {
  function flushingStore(api: AgentApi): SessionStore {
    return new SessionStore({
      api,
      sessionId: 'sess-1',
      token: 'tok',
      scheduleFrame: (callback) => setTimeout(callback, 0),
    });
  }

  it('写一行 session/approve，再用服务端折出的值刷新 chip', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      let mode = 'web';
      const api = fakeApi({
        getSession: vi.fn(async () => ({ ...sessionDetail, approve: mode })),
        setApprove: vi.fn(async () => {
          mode = 'never';
          return { sessionId: 'sess-1', approve: 'never', from: 'web', seq: 5 };
        }),
      });
      const store = flushingStore(api);
      const before = FakeWebSocket.instances.length;
      store.start();
      await until(() => FakeWebSocket.instances.length > before);
      await until(() => store.getSnapshot().session?.approve === 'web');

      await expect(store.setApproval('never')).resolves.toBe(true);
      expect(api.setApprove).toHaveBeenCalledWith('sess-1', 'never');
      await until(() => store.getSnapshot().session?.approve === 'never');
      expect(store.getSnapshot().actionError).toBeNull();
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('路由失败时把服务端的话放进 actionError，不改本地值', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi({
        getSession: vi.fn(async () => ({ ...sessionDetail, approve: 'web' })),
        setApprove: vi.fn(async () => {
          throw new Error('会话已经结束');
        }),
      });
      const store = flushingStore(api);
      const before = FakeWebSocket.instances.length;
      store.start();
      await until(() => FakeWebSocket.instances.length > before);
      await until(() => store.getSnapshot().session?.approve === 'web');

      await expect(store.setApproval('never')).resolves.toBe(false);
      await until(() => store.getSnapshot().actionError === '会话已经结束');
      expect(store.getSnapshot().session?.approve).toBe('web');
      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
// ---------------------------------------------------------------------------
// 流式逐字增长：delta 与它对应的权威事件**分两批**到达时，界面是一段长出来的正文。
//
// 这一组测试把 flush 拿在手里（scheduleFrame 注入成队列，由测试调用），所以「两批」
// 是确定的，不靠计时器。浏览器里看到的 0 → 17 不是这条链路坏了：866ms 的 stub 答完
// 时六帧 delta 全落进同一个 16ms flush，中间值从来没有被画过。
// ---------------------------------------------------------------------------
describe('SessionStore 流式逐字增长', () => {
  /** 一个把 flush 交给测试的 store：每次 flush() 恰好发布一次快照。 */
  function steppedStore(api: AgentApi): {
    store: SessionStore;
    flush: () => void;
    deliver: (frame: unknown) => void;
    pending: () => number;
  } {
    const frames: Array<() => void> = [];
    const store = new SessionStore({
      api,
      sessionId: 'sess-1',
      token: 'tok',
      scheduleFrame: (callback) => {
        frames.push(callback);
        return frames.length;
      },
      cancelFrame: () => undefined,
      retry: { delaysMs: [1, 1, 1], wait: async () => undefined },
    });
    const flush = (): void => {
      for (const callback of frames.splice(0)) callback();
    };
    return {
      store,
      flush,
      deliver: (frame: unknown) => {
        const socket = FakeWebSocket.instances.at(-1);
        if (socket === undefined) throw new Error('no socket was opened');
        socket.onmessage?.({ data: JSON.stringify(frame) } as MessageEvent);
        flush();
      },
      pending: () => frames.length,
    };
  }

  function deltaFrame(turn: number, step: number, seq: number, text: string): unknown {
    return { kind: 'delta', protocol: 1, turn, step, seq, text };
  }

  function eventFrame(seq: number, type: string, payload?: unknown, extra: object = {}): unknown {
    return { kind: 'event', protocol: 1, event: { ...envelope(seq, type, payload), ...extra } };
  }

  function assistantRows(store: SessionStore) {
    return store.getSnapshot().rows.filter((row) => row.kind === 'assistant');
  }

  /** 只留下助手的正文，用来比较「长出来」的每一步。 */
  function assistantTexts(store: SessionStore): string[] {
    return assistantRows(store).map((row) => (row.kind === 'assistant' ? row.text : ''));
  }

  function streamingFlags(store: SessionStore): boolean[] {
    return assistantRows(store).map((row) => (row.kind === 'assistant' ? row.streaming : false));
  }

  async function started(api: AgentApi) {
    const stepped = steppedStore(api);
    const before = FakeWebSocket.instances.length;
    stepped.store.start();
    // 先等 socket：首屏两次 REST 读都在它前面，读完才会连。
    await until(() => FakeWebSocket.instances.length > before);
    // 快照只在 flush 里发布，所以这里先推一次，再看这一次发布的内容。
    stepped.flush();
    await until(() => stepped.store.getSnapshot().session !== null);
    return stepped;
  }

  it('delta 先到、事件后到：先是一行流式正文，事件落地后换成权威文本且不留第二行', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi();
      const { store, deliver } = await started(api);

      // 第一帧 delta：只是一段还没有事件背书的文本。
      deliver(deltaFrame(1, 1, 1, '逐字增长'));
      expect(assistantTexts(store)).toEqual(['逐字增长']);
      expect(streamingFlags(store)).toEqual([true]);
      // 行 key 是流式行自己的名字：它还不是日志里的一条记录。
      expect(store.getSnapshot().rowKeys.at(-1)).toBe('delta:1:1');

      // 权威事件落地：同一段文本，换成了有记录的那一行。
      deliver(eventFrame(1, 'assistant/message', { text: '逐字增长，而且它是有据可查的' }, { turn: 1, step: 1 }));
      expect(assistantTexts(store)).toEqual(['逐字增长，而且它是有据可查的']);
      expect(streamingFlags(store)).toEqual([false]);
      // 关键：delta 不再单独占一行（否则同一段话会出现两次）。
      expect(store.getSnapshot().rows.filter((row) => row.kind === 'assistant')).toHaveLength(1);
      expect(store.getSnapshot().rowKeys).not.toContain('delta:1:1');

      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('三个 delta 落在三个 flush 里：每次 flush 之后行文本都更长', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi();
      const { store, deliver } = await started(api);

      // 服务端 flush 那一刻的 lastSeq 还没被事件占据：三帧的 seq 都是 1。
      deliver(deltaFrame(1, 1, 1, '逐'));
      const first = assistantTexts(store);
      deliver(deltaFrame(1, 1, 1, '字'));
      const second = assistantTexts(store);
      deliver(deltaFrame(1, 1, 1, '增长'));
      const third = assistantTexts(store);

      expect(first).toEqual(['逐']);
      expect(second).toEqual(['逐字']);
      expect(third).toEqual(['逐字增长']);
      // 每次都是一行更长，而不是多出一行。
      for (const texts of [first, second, third]) expect(texts).toHaveLength(1);
      expect([first, second, third].map((texts) => texts[0]?.length ?? 0)).toEqual([1, 2, 4]);

      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('事件已经落地，再来的 delta 被丢弃：屏幕上的正文一个字都不变', async () => {
    vi.stubGlobal('WebSocket', FakeWebSocket);
    try {
      const api = fakeApi();
      const { store, deliver } = await started(api);

      deliver(eventFrame(1, 'assistant/message', { text: '权威文本' }, { turn: 1, step: 1 }));
      const settled = store.getSnapshot();

      // 服务端 flush 那一刻的 seq 已经成了权威事件：迟到的 delta 没有位置可放。
      deliver(deltaFrame(1, 1, 1, '迟到的一截'));
      deliver(deltaFrame(1, 1, 0, '更迟的一截'));

      const after = store.getSnapshot();
      expect(after.rows.map((row) => row.kind)).toEqual(settled.rows.map((row) => row.kind));
      expect(after.rowKeys).toEqual(settled.rowKeys);
      expect(assistantTexts(store)).toEqual(['权威文本']);
      expect(streamingFlags(store)).toEqual([false]);

      store.stop();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

