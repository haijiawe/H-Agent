// Turn-control wiring, end to end: the real Composer + SessionStore + SessionView
// against a fake AgentApi and a fake WebSocket. What the Composer test cannot
// see live here: the session id on the wire, that a running turn's Enter goes to
// POST /steer instead of POST /messages, and that a failed steer becomes a
// visible role="alert" banner without losing the draft.
//
// No second harness: mount/flush/waitFor/interact/typeInto all come from
// test/render.tsx. The fake API is a local object literal because render.tsx has
// no API fixture (client.ts only says AgentApi exists so tests can fake it).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../api/core/client';
import type { AgentApi } from '../../api/core/client';
import type { TeamEnqueueRequest } from '../../api/control/control';
import type { CancelResponse, EventsPage, SessionDetail } from '../../api/core/types';
import type { EventEnvelope } from '../../api/core/events';
import { SessionView } from './SessionView';
import { WorkbenchesStore } from '../../state/workspace/workbenches';
import { openInWorkbench } from '../../state/workspace/openInWorkbench';
import { preferencesStore } from '../../state/preferences/preferences';
import { flush, interact, mount, typeInto, waitFor } from '../../test/render';

const sessionDetail: SessionDetail = {
  id: 'sess-1',
  createdAt: 1_700_000_000_000,
  updatedAt: 1_700_000_001_000,
  status: 'idle',
  lastSeq: 2,
  turns: 1,
  workspace: 'C:\\work\\repo',
  model: 'deepseek-v4',
};

function eventsPage(types: readonly string[]): EventsPage {
  const events = types.map((type, index) => ({
    v: 1,
    seq: index + 1,
    id: `e${String(index + 1)}`,
    ts: 1_700_000_000_000 + index,
    session: 'sess-1',
    type,
    ...(type === 'turn/start' ? { turn: 1, payload: { number: 1 } } : {}),
  }));
  return {
    sessionId: 'sess-1',
    from: 0,
    to: types.length,
    lastSeq: types.length,
    events,
    nextAfter: types.length,
  };
}

/** A socket that never opens: the stream is not under test, only the wiring. */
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
    // no client frames are needed by these tests
  }
  close(): void {
    this.readyState = 3;
  }
}

function fakeApi(overrides: Partial<AgentApi> = {}): AgentApi {
  const base: AgentApi = {
    listSessions: vi.fn(async () => ({ sessions: [] })),
    getSession: vi.fn(async () => sessionDetail),
    events: vi.fn(async () => eventsPage(['session/start'])),
    usage: vi.fn(async () => ({
      session: 'sess-1',
      model: 'm1',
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
    postMessage: vi.fn(async () => ({ seq: 3, accepted: true, deduplicated: false })),
    cancel: vi.fn(async () => ({ cancelled: true, seq: 3 })),
    steer: vi.fn(async () => ({ seq: 4, accepted: true, deduplicated: false })),
    decide: vi.fn(async () => ({ approvalId: 'apr-1', decision: 'allow' as const, seq: 5 })),
    workbenches: vi.fn(async () => ({ workbenches: [], approvals: [], defaultApprove: '' })),
    createSession: vi.fn(async () => ({ session: sessionDetail, lastSeq: 1 })),
    switchWorkbench: vi.fn(async () => ({ sessionId: 'sess-1', workbench: 'general', seq: 2 })),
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
    // No goal by default: the pill renders nothing unless a test asks for one,
    // which keeps the transcript assertions in this file independent of it.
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
    // 改动面板不在会话视图里，但 AgentApi 是同一个接口：少一个方法，这个假实现
    // 就通不过类型检查。空列表在这里是事实，不是失败。
    diff: vi.fn(async () => []),
    revertFile: vi.fn(async () => ({ path: 'src/main.rs', bytes: 0, sha256: '' })),
    // 记忆面板不住在会话视图里，但 AgentApi 是同一个接口：少一个方法，
    // 这个假实现就通不过类型检查。空列表在这里是事实，不是失败。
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
    // Agent definitions: absent from this view, present on the interface.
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

function mountView(api: AgentApi, options: { detailsSlot?: HTMLElement | null } = {}) {
  // A fresh catalog store that is never started: these tests are about turn
  // controls, so the picker stays on 未记录 and no catalog request is made.
  // filesSlot null is the narrow-window case — no dock, no portal.
  return mount(
    <SessionView
      api={api}
      sessionId="sess-1"
      token="tok"
      onBack={() => undefined}
      workbenches={new WorkbenchesStore()}
      rightOpen={false}
      onToggleRight={() => undefined}
      filesSlot={null}
      planSlot={null}
      planSummarySlot={null}
      detailsSlot={options.detailsSlot ?? null}
      onOpenPlan={() => undefined}
    />,
  );
}

function textareaOf(container: HTMLElement): HTMLTextAreaElement {
  const element = container.querySelector('textarea');
  if (element === null) throw new Error('no textarea');
  return element;
}

function keydown(input: HTMLTextAreaElement): void {
  interact(() => {
    input.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }),
    );
  });
}

function stopButton(container: HTMLElement): HTMLButtonElement {
  // DSH-style composer：空草稿时主按钮就是 Stop，不再有独立的 .composer-stop。
  const button = container.querySelector('[data-testid="composer-primary"]');
  if (button === null) throw new Error('no Stop button in the composer');
  return button as HTMLButtonElement;
}

beforeEach(() => {
  FakeWebSocket.instances = [];
  window.localStorage.clear();
  preferencesStore().reset();
  vi.stubGlobal('WebSocket', FakeWebSocket);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('SessionView turn controls', () => {
  it('idle: Enter posts the message exactly once and never steers or cancels', async () => {
    const api = fakeApi();
    const view = mountView(api);
    const textarea = () => textareaOf(view.container);

    await waitFor(() => textarea().placeholder.includes('给代理发消息'));
    typeInto(textarea(), 'hello agent');
    keydown(textarea());
    await waitFor(() => textarea().value === '');

    expect(api.postMessage).toHaveBeenCalledTimes(1);
    // The list is always passed, empty or not: the client is what decides to
    // omit the key, so a message with no files still sends byte-identical JSON
    // (see client.test.ts). Asserting the empty array here is asserting that
    // the store did not drop its argument on the way.
    expect(api.postMessage).toHaveBeenCalledWith('sess-1', 'hello agent', []);
    expect(api.steer).not.toHaveBeenCalled();
    expect(api.cancel).not.toHaveBeenCalled();
    view.unmount();
  });

  it('failed turn: offers one retry action and calls the retry endpoint once', async () => {
    const events = [
      {
        v: 1,
        seq: 1,
        id: 'e1',
        ts: 1_700_000_000_000,
        session: 'sess-1',
        type: 'session/start',
      },
      {
        v: 1,
        seq: 2,
        id: 'e2',
        ts: 1_700_000_000_001,
        session: 'sess-1',
        type: 'turn/start',
        turn: 1,
        payload: { number: 1 },
      },
      {
        v: 1,
        seq: 3,
        id: 'e3',
        ts: 1_700_000_000_002,
        session: 'sess-1',
        type: 'turn/end',
        turn: 1,
        payload: { reason: 'error', steps: 1 },
      },
    ] as EventsPage['events'];
    const api = fakeApi({
      events: vi.fn(async () => ({
        sessionId: 'sess-1',
        from: 0,
        to: events.length,
        lastSeq: events.length,
        events,
        nextAfter: events.length,
      })),
      retryLastTurn: vi.fn(async () => ({ seq: 4, accepted: true, deduplicated: false })),
    });
    const view = mountView(api);

    const retry = () =>
      Array.from(view.container.querySelectorAll('button')).find(
        (button) => button.textContent === '重试上一轮',
      );
    await waitFor(() => retry() !== undefined);
    const button = retry();
    interact(() => {
      // Two clicks in one tick: React has not committed `disabled` yet, so the
      // ref guard is what keeps this to one request with one idempotency key.
      button?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      button?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    await waitFor(() => {
      expect(api.retryLastTurn).toHaveBeenCalledTimes(1);
      return true;
    });

    expect(api.retryLastTurn).toHaveBeenCalledWith('sess-1');
    expect(api.postMessage).not.toHaveBeenCalled();
    view.unmount();
  });

  it('failed turn: continue posts one new instruction instead of retrying', async () => {
    const events = [
      {
        v: 1,
        seq: 1,
        id: 'e1',
        ts: 1_700_000_000_000,
        session: 'sess-1',
        type: 'turn/start',
        turn: 1,
        payload: { number: 1 },
      },
      {
        v: 1,
        seq: 2,
        id: 'e2',
        ts: 1_700_000_000_001,
        session: 'sess-1',
        type: 'turn/end',
        turn: 1,
        payload: { reason: 'interrupted', steps: 1 },
      },
    ] as EventsPage['events'];
    const api = fakeApi({
      events: vi.fn(async () => ({
        sessionId: 'sess-1',
        from: 0,
        to: events.length,
        lastSeq: events.length,
        events,
        nextAfter: events.length,
      })),
      retryLastTurn: vi.fn(async () => ({ seq: 3, accepted: true, deduplicated: false })),
      postMessage: vi.fn(async () => ({ seq: 3, accepted: true, deduplicated: false })),
    });
    const view = mountView(api);
    const continueButton = () =>
      Array.from(view.container.querySelectorAll('button')).find(
        (button) => button.textContent === '继续这一轮',
      );
    await waitFor(() => continueButton() !== undefined);
    const button = continueButton();
    interact(() => {
      button?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      button?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    await waitFor(() => {
      expect(api.postMessage).toHaveBeenCalledTimes(1);
      return true;
    });
    expect(api.postMessage).toHaveBeenCalledWith(
      'sess-1',
      '继续上一轮：从上次停止的地方接着做。先检查当前状态，不要重复已经成功的工作。',
      [],
    );
    expect(api.retryLastTurn).not.toHaveBeenCalled();
    view.unmount();
  });

  it('failed turn: abandon hides the banner and survives a remount', async () => {
    const events = [
      {
        v: 1,
        seq: 1,
        id: 'e1',
        ts: 1_700_000_000_000,
        session: 'sess-1',
        type: 'turn/start',
        turn: 1,
        payload: { number: 1 },
      },
      {
        v: 1,
        seq: 2,
        id: 'e2',
        ts: 1_700_000_000_001,
        session: 'sess-1',
        type: 'turn/end',
        turn: 1,
        payload: { reason: 'error', steps: 1 },
      },
    ] as EventsPage['events'];
    const api = fakeApi({
      events: vi.fn(async () => ({
        sessionId: 'sess-1',
        from: 0,
        to: events.length,
        lastSeq: events.length,
        events,
        nextAfter: events.length,
      })),
      retryLastTurn: vi.fn(async () => ({ seq: 3, accepted: true, deduplicated: false })),
    });
    const view = mountView(api);
    const abandonButton = () =>
      Array.from(view.container.querySelectorAll('button')).find(
        (button) => button.textContent === '放弃这一轮',
      );
    await waitFor(() => abandonButton() !== undefined);
    interact(() => {
      abandonButton()?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    await waitFor(() => abandonButton() === undefined);
    expect(window.localStorage.getItem('h-agent.dismissed-turn.sess-1')).toBe('1');
    expect(api.retryLastTurn).not.toHaveBeenCalled();
    view.unmount();

    const again = mountView(api);
    await waitFor(() => textareaOf(again.container).placeholder.includes('给代理发消息'));
    await flush();
    expect(
      Array.from(again.container.querySelectorAll('button')).some(
        (button) => button.textContent === '重试上一轮',
      ),
    ).toBe(false);
    expect(
      Array.from(again.container.querySelectorAll('button')).some(
        (button) => button.textContent === '继续这一轮',
      ),
    ).toBe(false);
    again.unmount();
  });

  it('failed turn: shows what the recovery preview says was left unfinished', async () => {
    const events = [
      {
        v: 1,
        seq: 1,
        id: 'e1',
        ts: 1_700_000_000_000,
        session: 'sess-1',
        type: 'turn/start',
        turn: 1,
        payload: { number: 1 },
      },
      {
        v: 1,
        seq: 2,
        id: 'e2',
        ts: 1_700_000_000_001,
        session: 'sess-1',
        type: 'turn/end',
        turn: 1,
        payload: { reason: 'interrupted', steps: 1 },
      },
    ] as EventsPage['events'];
    const recovery = vi.fn(async () => ({
      session: 'sess-1',
      turnEnded: true,
      canContinue: true,
      points: [
        {
          id: 'tool:call_1',
          turn: 1,
          seq: 3,
          stage: 'tool_dispatched' as const,
          state: 'unknown' as const,
          summary: 'tool write_file (call_1) was emitted with no recorded result; verify before re-running',
          canContinue: true,
          canRedo: false,
        },
        {
          id: 'tool:call_0',
          turn: 1,
          seq: 2,
          stage: 'tool_dispatched' as const,
          state: 'completed' as const,
          summary: 'tool read_file (call_0): result confirmed; do not repeat this write',
          canContinue: true,
          canRedo: false,
        },
      ],
    }));
    const api = fakeApi({
      events: vi.fn(async () => ({
        sessionId: 'sess-1',
        from: 0,
        to: events.length,
        lastSeq: events.length,
        events,
        nextAfter: events.length,
      })),
      retryLastTurn: vi.fn(async () => ({ seq: 4, accepted: true, deduplicated: false })),
      recovery,
    });
    const view = mountView(api);
    await waitFor(() => view.container.querySelector('.retry-turn-recovery') !== null);
    const box = view.container.querySelector('.retry-turn-recovery');
    expect(recovery).toHaveBeenCalledWith('sess-1');
    expect(box?.textContent).toContain('上次停在这里，重做前先核对：');
    expect(box?.textContent).toContain('结果未知');
    expect(box?.textContent).toContain('tool write_file (call_1)');
    expect(box?.textContent).toContain('不能安全重做');
    // A completed point is history, not a stopping place: it stays out of the list.
    expect(box?.textContent).not.toContain('tool read_file (call_0)');
    expect(box?.querySelectorAll('.retry-turn-point-risk').length).toBe(1);
    view.unmount();
  });

  it('completed turn: does not offer a retry action', async () => {
    const events = [
      {
        v: 1,
        seq: 1,
        id: 'e1',
        ts: 1_700_000_000_000,
        session: 'sess-1',
        type: 'session/start',
      },
      {
        v: 1,
        seq: 2,
        id: 'e2',
        ts: 1_700_000_000_001,
        session: 'sess-1',
        type: 'turn/start',
        turn: 1,
        payload: { number: 1 },
      },
      {
        v: 1,
        seq: 3,
        id: 'e3',
        ts: 1_700_000_000_002,
        session: 'sess-1',
        type: 'turn/end',
        turn: 1,
        payload: { reason: 'completed', steps: 1 },
      },
    ] as EventsPage['events'];
    const api = fakeApi({
      events: vi.fn(async () => ({
        sessionId: 'sess-1',
        from: 0,
        to: events.length,
        lastSeq: events.length,
        events,
        nextAfter: events.length,
      })),
      retryLastTurn: vi.fn(async () => ({ seq: 4, accepted: true, deduplicated: false })),
    });
    const view = mountView(api);

    await waitFor(() => textareaOf(view.container).placeholder.includes('给代理发消息'));
    expect(
      Array.from(view.container.querySelectorAll('button')).some(
        (button) => button.textContent === '重试上一轮',
      ),
    ).toBe(false);
    view.unmount();
  });

  it('running: Enter steers the running turn with this session id and clears the draft', async () => {
    const api = fakeApi({
      events: vi.fn(async () => eventsPage(['session/start', 'turn/start'])),
    });
    const view = mountView(api);
    const textarea = () => textareaOf(view.container);

    // turn/start flips the store to running, which turns Enter into steer.
    await waitFor(() => textarea().placeholder.includes('引导正在运行的回合'));
    typeInto(textarea(), 'also check the retry path');
    keydown(textarea());
    await waitFor(() => textarea().value === '');

    expect(api.steer).toHaveBeenCalledTimes(1);
    expect(api.steer).toHaveBeenCalledWith('sess-1', 'also check the retry path');
    expect(api.postMessage).not.toHaveBeenCalled();
    expect(api.cancel).not.toHaveBeenCalled();
    view.unmount();
  });

  it('queue mode sends Enter to the durable next-turn queue while running', async () => {
    preferencesStore().setBusyEnter('queue');
    const api = fakeApi({
      events: vi.fn(async () => eventsPage(['session/start', 'turn/start'])),
    });
    const view = mountView(api);
    const textarea = () => textareaOf(view.container);

    await waitFor(() => textarea().placeholder.includes('排队消息'));
    typeInto(textarea(), 'after this turn');
    keydown(textarea());
    await waitFor(() => vi.mocked(api.postMessage).mock.calls.length === 1);

    expect(api.postMessage).toHaveBeenCalledWith('sess-1', 'after this turn', [], false, 'queue');
    expect(api.steer).not.toHaveBeenCalled();
    expect(view.container.querySelector('[data-testid="composer-queue"]')).toBeNull();
    view.unmount();
  });

  it('shows a durable queued message after remounting without resending it', async () => {
    preferencesStore().setBusyEnter('queue');
    const running = fakeApi({
      events: vi.fn(async () => eventsPage(['session/start', 'turn/start'])),
    });
    const first = mountView(running);
    await waitFor(() => textareaOf(first.container).placeholder.includes('排队消息'));
    typeInto(textareaOf(first.container), 'survive the switch');
    keydown(textareaOf(first.container));
    await waitFor(() => vi.mocked(running.postMessage).mock.calls.length === 1);
    first.unmount();

    const idle = fakeApi({
      events: vi.fn(async () => eventsPage(['session/start'])),
      inbox: vi.fn(async () => ({
        nextTurn: [{ id: 'm1', text: 'survive the switch', source: 'web', at: 1 }],
        nextStep: [],
        lastSeq: 1,
        paused: false,
      })),
    });
    const second = mountView(idle);
    await waitFor(() =>
      (second.container.querySelector('.composer-queue-dock')?.textContent ?? '').includes(
        'survive the switch',
      ),
    );
    expect(idle.postMessage).not.toHaveBeenCalled();
    second.unmount();
  });

  it('running: Stop cancels once, and a second click in the same tick does not double-cancel', async () => {
    let release!: () => void;
    const gate = new Promise<CancelResponse>((resolve) => {
      release = () => resolve({ cancelled: true, seq: 3 });
    });
    const api = fakeApi({
      events: vi.fn(async () => eventsPage(['session/start', 'turn/start'])),
      cancel: vi.fn(() => gate),
    });
    const view = mountView(api);
    const textarea = () => textareaOf(view.container);
    const stop = () => stopButton(view.container);

    await waitFor(() => textarea().placeholder.includes('引导正在运行的回合'));
    expect(stop().getAttribute('aria-label')).toBe('停止生成');

    // Two clicks, one tick (no await between the dispatches). The first sets
    // `stopping` before awaiting, so React commits the disabled button and the
    // second click never reaches the handler. Note the guard is state, not a
    // ref (contrast ApprovalDialog): two clicks *batched into one act()* would
    // both run, because no commit happens between them. A browser never
    // batches two discrete click events into one task, so this is the
    // real-input guarantee.
    interact(() => {
      stop().dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    interact(() => {
      stop().dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    expect(api.cancel).toHaveBeenCalledTimes(1);
    expect(api.cancel).toHaveBeenCalledWith('sess-1');
    expect(stop().getAttribute('aria-label')).toBe('正在停止…');
    expect(stop().disabled).toBe(true);

    release();
    await waitFor(() => stop().getAttribute('aria-label') === '停止生成');
    expect(api.cancel).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('running: a steer API error is visible as an alert banner and keeps the draft', async () => {
    const api = fakeApi({
      events: vi.fn(async () => eventsPage(['session/start', 'turn/start'])),
      steer: vi.fn(async () => {
        throw new ApiError('conflict', 'no turn is running', 409);
      }),
    });
    const view = mountView(api);
    const textarea = () => textareaOf(view.container);

    await waitFor(() => textarea().placeholder.includes('引导正在运行的回合'));
    typeInto(textarea(), 'retry with backoff');
    keydown(textarea());

    await waitFor(() =>
      (view.container.textContent ?? '').includes('conflict: no turn is running'),
    );
    const banner = view.container.querySelector('.banner-error');
    expect(banner).not.toBeNull();
    expect(banner?.getAttribute('role')).toBe('alert');
    expect(banner?.textContent).toContain('no turn is running');
    // The draft survives the failure, so the text is not lost with the error.
    expect(textarea().value).toBe('retry with backoff');
    expect(api.postMessage).not.toHaveBeenCalled();
    view.unmount();
    await flush();
  });
});

describe('SessionView details', () => {
  it('portals tools, subagents, delivery, usage and teams into the right dock, not the chat footer', async () => {
    const slot = document.createElement('div');
    document.body.append(slot);
    const view = mountView(fakeApi(), { detailsSlot: slot });

    await waitFor(() => slot.querySelector('.session-details-page') !== null);
    // The centre column no longer carries the five-row card.
    expect(view.container.querySelector('.session-details')).toBeNull();

    const page = slot.querySelector('.session-details-page');
    expect(page).not.toBeNull();
    const tabs = [...(page?.querySelectorAll('[role="tab"]') ?? [])];
    expect(tabs.map((tab) => tab.textContent)).toEqual(['工具', '子代理', '交付', '成本', '团队']);
    // Only the active face is mounted; switching is the reader's request, not
    // five background reads when the page opens.
    expect(page?.querySelector('[data-testid="session-details-panel-tools"] .capabilities')).not.toBeNull();
    expect(page?.querySelector('[data-testid="session-details-panel-delivery"]')).toBeNull();

    slot.remove();
    view.unmount();
  });
});

describe('SessionView promoted panels', () => {
  it('opens the search drawer from the header and closes it on the scrim', async () => {
    const api = fakeApi();
    const view = mountView(api);

    await waitFor(
      () => view.container.querySelector('[data-testid="session-open-search"]') !== null,
    );
    interact(() => {
      const button = view.container.querySelector<HTMLButtonElement>(
        '[data-testid="session-open-search"]',
      );
      if (button === null) throw new Error('missing search entry');
      button.click();
    });

    await waitFor(() => view.container.querySelector('[role="dialog"]') !== null);
    const dialog = view.container.querySelector<HTMLElement>('[role="dialog"]');
    expect(dialog?.getAttribute('aria-label')).toBe('搜索工作区');
    expect(dialog?.textContent ?? '').toContain('搜索这个工作区');

    interact(() => {
      const scrim = view.container.querySelector<HTMLButtonElement>('.hs-utility-scrim');
      if (scrim === null) throw new Error('missing utility scrim');
      scrim.click();
    });
    await waitFor(() => view.container.querySelector('[role="dialog"]') === null);
    expect(api.searchWorkspace).not.toHaveBeenCalled();
    view.unmount();
    await flush();
  });
});

describe('SessionView compressed blocks', () => {
  const BLOCK = 'a'.repeat(32);

  /** Two records and the block that replaced them. */
  function compressedPage(): EventsPage {
    const events: EventEnvelope[] = [
      {
        v: 1,
        seq: 1,
        id: 'e1',
        ts: 1_700_000_000_000,
        session: 'sess-1',
        type: 'user/message',
        payload: { text: 'one' },
      },
      {
        v: 1,
        seq: 2,
        id: 'e2',
        ts: 1_700_000_001_000,
        session: 'sess-1',
        type: 'user/message',
        payload: { text: 'two' },
      },
      {
        v: 1,
        seq: 3,
        id: 'e3',
        ts: 1_700_000_002_000,
        session: 'sess-1',
        type: 'context/compressed',
        payload: { blockId: BLOCK, from: 1, to: 2, summary: 'a summary', messages: 2 },
      },
    ];
    return { sessionId: 'sess-1', from: 0, to: 3, lastSeq: 3, events, nextAfter: 3 };
  }

  it('says how many blocks are hidden from the model, next to the session title', async () => {
    const api = fakeApi({ events: vi.fn(async () => compressedPage()) });
    const view = mountView(api);

    await waitFor(() => (view.container.textContent ?? '').includes('个块已从模型中隐藏'));
    const badge = view.container.querySelector('.session-compressed');
    expect(badge).not.toBeNull();
    expect(badge?.textContent).toBe('1 个块已从模型中隐藏');
    // The ids are on the title, so the operator can correlate with the note rows.
    expect(badge?.getAttribute('title')).toContain(BLOCK);
    view.unmount();
    await flush();
  });

  it('says nothing when no block was written', async () => {
    const api = fakeApi();
    const view = mountView(api);

    await waitFor(() => textareaOf(view.container).placeholder.includes('给代理发消息'));
    expect(view.container.querySelector('.session-compressed')).toBeNull();
    view.unmount();
    await flush();
  });
});
describe('正文里的文件链接要落在看得见的地方', () => {
  // 右栏是一条 0px 宽的轨道，文件面板一直挂在里面。所以「打开文件」在收起状态
  // 下也会成功，只是打开在一个看不见的列里——点击等于没反应。这里钉住另一半：
  // 有请求进来时把右栏展开；已经展开时不要重复触发。
  // jsdom 没有 matchMedia，而窄窗口下这段订阅本来就该缺席（没有右栏可展）。
  // 要看「展开」这条路径，就得先把环境装成宽窗口。
  function stubWide(matches: boolean): void {
    vi.stubGlobal('matchMedia', (query: string) => ({
      matches,
      media: query,
      onchange: null,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      addListener: () => undefined,
      removeListener: () => undefined,
      dispatchEvent: () => false,
    }));
  }

  function mountWithDock(api: AgentApi, rightOpen: boolean, onToggleRight: () => void) {
    const slot = document.createElement('div');
    document.body.append(slot);
    const view = mount(
      <SessionView
        api={api}
        sessionId="sess-1"
        token="tok"
        onBack={() => undefined}
        workbenches={new WorkbenchesStore()}
        rightOpen={rightOpen}
        onToggleRight={onToggleRight}
        filesSlot={slot}
        planSlot={null}
        planSummarySlot={null}
        onOpenPlan={() => undefined}
      />,
    );
    return { view, slot };
  }

  it('收起状态下收到打开文件的请求，就把右栏展开', async () => {
    stubWide(true);
    const toggled: number[] = [];
    const { view, slot } = mountWithDock(fakeApi(), false, () => toggled.push(1));
    await flush();

    // 这次调用会触发 App 级的停靠状态更新，所以包一层 act。
    interact(() => {
      expect(openInWorkbench({ sessionId: 'sess-1', path: 'src/main.rs' })).toBe(true);
    });
    await flush();
    expect(toggled).toEqual([1]);

    view.unmount();
    slot.remove();
    await flush();
  });

  it('已经展开时不再触发第二次展开', async () => {
    stubWide(true);
    const toggled: number[] = [];
    const { view, slot } = mountWithDock(fakeApi(), true, () => toggled.push(1));
    await flush();

    interact(() => {
      expect(openInWorkbench({ sessionId: 'sess-1', path: 'src/main.rs' })).toBe(true);
    });
    await flush();
    expect(toggled).toEqual([]);

    view.unmount();
    slot.remove();
    await flush();
  });
});
describe('SessionView 子代理窗口', () => {
  it('打开子代理对话时，父会话的正文仍然挂在原地', async () => {
    const childPage = {
      ...eventsPage(['session/start']),
      sessionId: 'child-a',
      events: [
        {
          v: 1,
          seq: 1,
          id: 'child-e1',
          ts: 1_700_000_000_000,
          session: 'child-a',
          type: 'user/message',
          payload: { text: 'child-only question' },
        },
      ],
    };
    const api = fakeApi({
      subagents: vi.fn(async () => ({
        session: 'sess-1',
        count: 1,
        subagents: [
          {
            sessionId: 'child-a',
            name: 'agent-1',
            mode: 'one-shot',
            path: 'lead/agent-1',
            depth: 1,
            timing: { settledMs: 1200, active: false, turns: 1 },
            children: [],
          },
        ],
      })),
      events: vi.fn(async (id: string) =>
        id === 'child-a' ? childPage : eventsPage(['session/start']),
      ),
    });
    const slot = document.createElement('div');
    document.body.append(slot);
    const view = mountView(api, { detailsSlot: slot });

    await waitFor(() => slot.querySelector('[data-testid="session-details-tab-subagents"]') !== null);
    interact(() => {
      (slot.querySelector('[data-testid="session-details-tab-subagents"]') as HTMLElement).click();
    });
    await waitFor(() => (slot.textContent ?? '').includes('agent-1'));
    const open = [...slot.querySelectorAll<HTMLButtonElement>('button')].find(
      (button) => button.textContent === '对话',
    );
    if (open === undefined) throw new Error('no 对话 button');
    interact(() => open.click());

    await waitFor(() => document.querySelector('[data-testid="subagent-window"]') !== null);
    await waitFor(() =>
      (document.querySelector('[data-testid="subagent-window"]')?.textContent ?? '').includes(
        'child-only question',
      ),
    );
    expect(api.events).toHaveBeenCalledWith('child-a', 0, 1000);
    // The parent transcript is still in the document: the window is an extra
    // surface, not a route change that replaced the centre column.
    expect(
      view.container.querySelector('.screen-session .transcript, .screen-session .chatview-host'),
    ).not.toBeNull();

    const close = document.querySelector<HTMLButtonElement>('[data-testid="subagent-window-close"]');
    if (close === null) throw new Error('no close button');
    interact(() => close.click());
    await waitFor(() => document.querySelector('[data-testid="subagent-window"]') === null);
    expect(
      view.container.querySelector('.screen-session .transcript, .screen-session .chatview-host'),
    ).not.toBeNull();

    view.unmount();
    slot.remove();
  });
});

describe('SessionView 首屏读取失败', () => {
  it('读不到会话时是「读取失败 + 重试」，点一下真的重读', async () => {
    let calls = 0;
    const api = fakeApi({
      getSession: vi.fn(async () => {
        calls += 1;
        if (calls === 1) throw new ApiError('unauthorized', 'bad token', 401);
        return sessionDetail;
      }),
    });
    const view = mountView(api);

    await waitFor(() => view.container.querySelector('.banner-error') !== null);
    // 401 不值得重试，所以它是一次就交出去的；文案说清楚这不是「上一次操作失败」。
    expect(view.container.textContent).toContain('读取这个会话失败：unauthorized: bad token');
    expect(api.getSession).toHaveBeenCalledTimes(1);

    const retry = Array.from(view.container.querySelectorAll('button')).find(
      (button) => button.textContent === '重试',
    );
    if (retry === undefined) throw new Error('no retry button');
    interact(() => {
      retry.click();
    });

    await waitFor(() => view.container.querySelector('.banner-error') === null);
    await waitFor(() => textareaOf(view.container).placeholder.includes('给代理发消息'));
    expect(api.getSession).toHaveBeenCalledTimes(2);
    view.unmount();
  });
});
