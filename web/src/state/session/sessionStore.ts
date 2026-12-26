// Per-session store: the stream machine, the row projection and the frame
// batching that keeps a token stream at one React render per animation frame.
//
// The machine is applied synchronously as frames arrive (ordering must not wait
// for a frame), but the render snapshot is only rebuilt and published from a
// requestAnimationFrame callback. A burst of 30 delta frames in one frame
// therefore produces one render, which is the requirement in
// docs/05-roadmap.md M3 ("no jank while streaming").

import { ApiError, isTransientFailure } from '../../api/core/client';
import type { AgentApi, OutgoingAttachment } from '../../api/core/client';
import type { Event } from '../../api/core/events';
import { latestToolNames } from './capabilities';
import { buildExecutionGraph, EMPTY_EXECUTION_GRAPH, type ExecutionGraph } from '../execution/graph';
import { latestWrite, turnChangesFrom, type TurnChangeTurn } from '../transcript/turnChanges';
import { StreamMachine, type StreamInput, type StreamState } from '../../api/core/stream';
import { SessionStream, type StreamEvent } from '../../api/core/transport';
import type { ApprovalDecision, EventFrame, PendingApproval, ServerFrame, SessionDetail } from '../../api/core/types';
import type { SlashCommand } from '../composer/slash';
import { t as ui } from '../../i18n';
import {
  RowAccumulator,
  blocksFromScan,
  collectBlocks,
  emptyBlockScan,
  type CompressedBlock,
  type Row,
} from '../transcript/rows';import { t as tx } from '../../i18n';


export interface SessionViewState {
  /** Monotonic; useSyncExternalStore subscribers diff on this. */
  version: number;
  session: SessionDetail | null;
  status: string;
  lastSeq: number;
  headSeq: number;
  /** Latest seq of an `agent/inbox` row; queue surfaces reload when it moves. */
  inboxSeq: number;
  rows: Row[];
  rowKeys: string[];
  /**
   * `context/compressed` blocks the log has written, sorted by `from`. The rows
   * inside a range are marked `foldedBy` in `rows`; this is the list to count
   * them by, for the header.
   */
  blocks: CompressedBlock[];
  /** Tool names from the newest `llm/call`; empty before the first request. */
  toolNames: string[];
  /**
   * The loaded events folded into turn → step → call lanes. It is a read of the
   * log, like `turnChanges`: live frames grow it and a reload rebuilds it from
   * the events that actually came back.
   */
  execution: ExecutionGraph;
  /**
   * What each turn wrote, folded from the log, oldest turn first.
   *
   * It is a read of the events rather than stored state: a turn that is still
   * running grows its rows as the writes land, and a snapshot taken at turn end
   * would be missing everything the operator watched happen.
   */
  turnChanges: TurnChangeTurn[];
  /**
   * The newest write in the log, as a pair of a sequence number and a path.
   *
   * The editor watches this to notice a file being rewritten while it is open.
   * It carries the seq so that two writes to the same file are two events: the
   * page must reload on the second one too, even though the path has not moved.
   */
  agentWrite: { seq: number; path: string } | null;
  pendingApproval: PendingApproval | null;
  streamError: string | null;
  connecting: boolean;
  needsResync: boolean;
  /** Older events exist on the server, before the first event in `rows`. */
  hasOlder: boolean;
  /** An older page is in flight. */
  loadingOlder: boolean;
  /** The last older-page read failed; the button stays as a retry. */
  historyError: string | null;
  /** User-facing error from a failed mutation (send/decide). */
  actionError: string | null;
  /**
   * The screen could not read the session at all — the first GET, the first
   * page of events, or a resync after the stream came back with a gap.
   *
   * Separate from `actionError` because it is a different sentence: nothing
   * arrived, so the transcript below is not the truth, and the reader needs a
   * way to ask again rather than a knob that only closes the notice.
   */
  loadError: string | null;
}

export interface SessionStoreOptions {
  api: AgentApi;
  sessionId: string;
  token: string;
  baseUrl?: string;
  webSocketImpl?: typeof WebSocket;
  /** Injected in tests so flushes are deterministic. */
  scheduleFrame?: (callback: () => void) => number;
  cancelFrame?: (handle: number) => void;
  /** Initial page size for the REST transcript load and resyncs. */
  pageSize?: number;
  /** `tail` (default) reads only the newest page; `all` restores the old full read. */
  initialHistory?: 'tail' | 'all';
  /** Called with the new id after a fork succeeds; the app navigates there. */
  onForked?: (sessionId: string) => void;
  /**
   * Retry schedule for the reads that build the screen. Transient failures
   * (nothing reached the server, 5xx, 429) are tried again this many times,
   * waiting the given milliseconds before each attempt; a terminal one (401,
   * 404) is shown at once, because it would fail the same way again. Injected
   * in tests so the schedule is a list of zero waits.
   */
  retry?: { delaysMs?: readonly number[]; wait?: (ms: number) => Promise<void> };
}

function defaultScheduleFrame(callback: () => void): number {
  // Publish on a timer, not on requestAnimationFrame. Embedded/occluded
  // webviews can leave rAF pending indefinitely while REST reads have already
  // finished, which strands a fully-read session on 「连接中」. A 16ms timer
  // keeps the same batching cadence and still works when the frame loop is
  // throttled; tests inject their own scheduler when they need determinism.
  return setTimeout(callback, 16) as unknown as number;
}

function defaultCancelFrame(handle: number): void {
  clearTimeout(handle);
}

function errorMessage(error: unknown): string {
  if (error instanceof ApiError) return `${error.code}: ${error.message}`;
  if (error instanceof Error) return error.message;
  return String(error);
}

export class SessionStore {
  private readonly options: SessionStoreOptions;
  private readonly machine: StreamMachine;
  private accumulator = new RowAccumulator();
  private readonly listeners = new Set<() => void>();
  private stream: SessionStream | null = null;
  private state: SessionViewState;
  private version = 0;
  /** 见 maybeRefreshTitle：一次补读在飞或已拿到标题时为 true。 */
  private titleRefreshed = false;
  private frame: number | null = null;
  private projectedSeq = 0;
  private lastInboxSeq = 0;
  /** How far the compressed-block walk has got; see `collectBlocks`. */
  private blockScan = emptyBlockScan();
  /**
   * The execution fold is a pure read of the same append-only events. Keying it
   * by the loaded window avoids walking a few thousand rows on every 16ms flush
   * while still rebuilding after a reload or fork (different first/last seq).
   */
  private executionCache: { key: string; graph: ExecutionGraph } = {
    key: '',
    graph: EMPTY_EXECUTION_GRAPH,
  };
  private started = false;
  private resyncing = false;
  private disposing = false;

  constructor(options: SessionStoreOptions) {
    this.options = options;
    this.machine = new StreamMachine(options.sessionId, 1);
    this.state = {
      version: 0,
      session: null,
      status: 'idle',
      lastSeq: 0,
      headSeq: 0,
      inboxSeq: 0,
      rows: [],
      rowKeys: [],
      blocks: [],
      toolNames: [],
      execution: EMPTY_EXECUTION_GRAPH,
      turnChanges: [],
      agentWrite: null,
      pendingApproval: null,
      streamError: null,
      connecting: false,
      needsResync: false,
      hasOlder: false,
      loadingOlder: false,
      historyError: null,
      actionError: null,
      loadError: null,
    };
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getSnapshot = (): SessionViewState => this.state;

  /** Load the transcript over REST, then follow the stream from lastSeq. */
  start(): void {
    if (this.started) return;
    this.started = true;
    this.state = { ...this.state, connecting: true };
    void this.loadInitial();
  }

  stop(): void {
    this.disposing = true;
    this.stream?.close();
    this.stream = null;
    if (this.frame !== null) {
      (this.options.cancelFrame ?? defaultCancelFrame)(this.frame);
      this.frame = null;
    }
  }

  /**
   * Run one read, and try it again while it fails in a way that can heal.
   *
   * The retry lives here rather than in each caller because every read the
   * screen needs on the way up (the session, a page of events) is safe to
   * repeat: they are GETs of an immutable prefix. The cursor moves with the
   * caller's state, so a retried page is the page the caller still needs.
   */
  private async attempt<T>(read: () => Promise<T>): Promise<T> {
    const delays = this.options.retry?.delaysMs ?? [400, 1200, 3000];
    const wait =
      this.options.retry?.wait ??
      ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
    for (let i = 0; ; i += 1) {
      try {
        return await read();
      } catch (error) {
        if (this.disposing || i >= delays.length || !isTransientFailure(error)) throw error;
        await wait(delays[i] ?? 0);
        if (this.disposing) throw error;
      }
    }
  }

  private async loadInitial(): Promise<void> {
    const { api, sessionId } = this.options;
    try {
      const session = await this.attempt(() => api.getSession(sessionId));
      if (this.disposing) return;
      this.machine.state.session = session;
      if (this.options.initialHistory === 'all') {
        // The old Transcript has no older-page affordance; keep its full read.
        await this.pullPages();
      } else {
        // First screen reads the tail, not seq 1..head: a 10k-event log should
        // show its newest page at once and fetch older pages only when asked.
        // `before = lastSeq + 1` is exclusive, so this includes the last event.
        const first = await this.attempt(() =>
          api.events(sessionId, 0, this.options.pageSize ?? 500, session.lastSeq + 1),
        );
        if (this.disposing) return;
        this.enqueue({ kind: 'initial-page', page: first });
        this.state = {
          ...this.state,
          hasOlder: first.from > 1,
          loadingOlder: false,
          historyError: null,
        };
      }
      if (this.state.loadError !== null) {
        this.state = { ...this.state, loadError: null };
        this.schedule();
      }
    } catch (error) {
      if (this.disposing) return;
      this.setLoadError(errorMessage(error));
    }
    if (this.disposing) return;
    // A reload after a failure must not leave a second socket behind: the one
    // opened by the first attempt is still live and still carrying the cursor.
    if (this.stream === null) this.openStream();
    this.schedule();
  }

  /** Fetch the page just before the first event currently in memory. */
  async loadOlder(): Promise<void> {
    if (this.disposing || this.resyncing || this.state.loadingOlder || !this.state.hasOlder) return;
    const first = this.machine.state.events[0]?.seq;
    if (first === undefined) return;
    this.state = { ...this.state, loadingOlder: true, historyError: null };
    this.schedule();
    try {
      const page = await this.attempt(() =>
        this.options.api.events(this.options.sessionId, 0, this.options.pageSize ?? 500, first),
      );
      if (this.disposing) return;
      this.enqueue({ kind: 'older-page', page });
      // The row accumulator is append-only by design; an older page changes the
      // head, so replay the now-larger event list once instead of teaching every
      // row walker how to prepend.
      this.accumulator = new RowAccumulator();
      this.projectedSeq = 0;
      this.lastInboxSeq = 0;
      this.blockScan = emptyBlockScan();
      this.state = {
        ...this.state,
        hasOlder: page.from > 1,
        loadingOlder: false,
        historyError: null,
      };
      this.schedule();
    } catch (error) {
      if (this.disposing) return;
      this.state = {
        ...this.state,
        loadingOlder: false,
        historyError: errorMessage(error),
      };
      this.schedule();
    }
  }

  /** Copy this session through `seq` into a new one, then let the app navigate. */
  async forkAt(seq: number): Promise<void> {
    const fork = this.options.api.forkSession;
    if (typeof fork !== 'function') {
      this.setActionError(tx("dyn.31d5b842dd"));
      return;
    }
    try {
      const created = await fork.call(this.options.api, this.options.sessionId, seq);
      if (this.disposing) return;
      this.options.onForked?.(created.session.id);
    } catch (error) {
      if (!this.disposing) this.setActionError(errorMessage(error));
    }
  }

  /**
   * Ask again after the screen failed to read the session.
   *
   * The retry schedule already tried the transient cases on its own; this is
   * the path for the reader who watched a terminal one (or an exhausted
   * schedule) and wants one more attempt before giving up on the page.
   */
  reload(): void {
    if (this.disposing || this.resyncing) return;
    // `connecting` only when there is no socket yet: with a live one the page is
    // not connecting, it is re-reading over REST, and a stuck 「连接中」 would be
    // a lie the status bar keeps telling.
    this.state = { ...this.state, loadError: null, connecting: this.stream === null };
    void this.loadInitial();
  }

  private openStream(): void {
    this.stream = new SessionStream({
      sessionId: this.options.sessionId,
      token: this.options.token,
      after: () => this.machine.state.lastSeq,
      ...(this.options.baseUrl === undefined ? {} : { baseUrl: this.options.baseUrl }),
      ...(this.options.webSocketImpl === undefined
        ? {}
        : { webSocketImpl: this.options.webSocketImpl }),
      onEvent: (event) => this.onStreamEvent(event),
    });
    this.stream.start();
  }

  private onStreamEvent(event: StreamEvent): void {
    if (this.disposing) return;
    switch (event.type) {
      case 'open':
        this.state = { ...this.state, connecting: false, streamError: null };
        this.schedule();
        return;
      case 'close':
        this.state = { ...this.state, connecting: true };
        this.schedule();
        return;
      case 'parse-error':
        this.state = { ...this.state, streamError: event.message };
        this.schedule();
        return;
      case 'frame':
        this.applyFrame(event.frame);
        return;
    }
  }

  private applyFrame(frame: ServerFrame): void {
    switch (frame.kind) {
      case 'snapshot':
        this.enqueue({ kind: 'snapshot', frame });
        return;
      case 'event':
        this.maybeRefreshTitle(frame);
        this.enqueue({ kind: 'event', frame });
        return;
      case 'delta':
        this.enqueue({ kind: 'delta', frame });
        return;
      case 'error':
        this.enqueue({ kind: 'stream-error', frame });
        return;
      case 'pong':
        return;
    }
  }

  /**
   * 快照的会话对象是冻结形状，不带 title（见 protocol.ts StreamSession），
   * 而标题要等首条用户消息落日志后服务端才折得出来。所以见到第一条
   * `user/message` 且当前还没有标题时补读一次 HTTP detail——否则头部会一直
   * 顶着 id，直到用户离开再回来。读失败或读回来仍为空都不报错：标题是展示
   * 元数据，下一条用户消息还会再试。
   */
  private maybeRefreshTitle(frame: EventFrame): void {
    // EventFrame.event 在线上是 unknown：先窄成对象再读 type，不猜 payload。
    const event = frame.event;
    if (this.titleRefreshed || typeof event !== 'object' || event === null) return;
    if ((event as { type?: unknown }).type !== 'user/message') return;
    const current = this.machine.state.session;
    if (current === null || (current.title ?? '') !== '') return;
    this.titleRefreshed = true;
    void this.options.api
      .getSession(this.options.sessionId)
      .then((detail) => {
        if (this.disposing) return;
        if ((detail.title ?? '') === '') {
          this.titleRefreshed = false;
          return;
        }
        this.machine.state.session = { ...this.machine.state.session, ...detail };
        this.schedule();
      })
      .catch(() => {
        this.titleRefreshed = false;
      });
  }

  /**
   * 重读一次会话详情，把服务端折出来的事实（标题、审批模式、工作台……）合并
   * 回快照。写路由只回 seq，不在事件流里带折叠值，所以改档之后必须再读一次，
   * 否则 chip 还挂着旧模式。失败不报错：调用方已经拿到了它要的 201/200，这里
   * 只是刷新展示；下一次进入会话还会读。
   */
  async refreshSession(): Promise<void> {
    if (this.disposing) return;
    try {
      const detail = await this.options.api.getSession(this.options.sessionId);
      if (this.disposing) return;
      if (this.machine.state.session === null) return;
      this.machine.state.session = { ...this.machine.state.session, ...detail };
      this.schedule();
    } catch {
      // 故意吞掉：见上。
    }
  }

  private enqueue(input: StreamInput): void {
    const effects = this.machine.apply(input);
    this.handleEffects(effects);
    this.schedule();
  }

  private handleEffects(effects: ReturnType<StreamMachine['apply']>): void {
    for (const effect of effects) {
      if (effect.kind === 'resync') {
        // A resync that cannot read is the same situation as a first read that
        // cannot read: the transcript on screen is not the log, so it is said
        // as a load failure with a way to ask again -- not as a mutation error
        // that the reader would read as "my last action failed".
        void this.pullPages().catch((error: unknown) => {
          if (!this.disposing) this.setLoadError(errorMessage(error));
        });
      } else {
        this.state = { ...this.state, streamError: effect.message, connecting: false };
      }
    }
  }

  /**
   * Fetch GET /events from the machine's cursor until it is caught up. Runs one
   * page at a time: each page is applied synchronously, so a slow server can
   * never interleave pages out of order.
   */
  private async pullPages(): Promise<void> {
    if (this.resyncing || this.disposing) return;
    this.resyncing = true;
    try {
      const { api, sessionId, pageSize = 500 } = this.options;
      for (;;) {
        const state: StreamState = this.machine.state;
        if (!state.needsResync && state.lastSeq >= state.headSeq && state.lastSeq > 0) break;
        const page = await this.attempt(() => api.events(sessionId, state.lastSeq, pageSize));
        if (this.disposing) return;
        const before = this.machine.state.lastSeq;
        this.enqueue({ kind: 'page', page });
        if (this.machine.state.lastSeq <= before) break; // no progress: stop
      }
    } finally {
      this.resyncing = false;
      this.schedule();
    }
  }

  private schedule(): void {
    if (this.disposing || this.frame !== null) return;
    const scheduleFrame = this.options.scheduleFrame ?? defaultScheduleFrame;
    this.frame = scheduleFrame(() => {
      this.frame = null;
      this.flush();
    });
  }

  /** Publish one new snapshot: per-frame, so N frames cost one render. */
  private flush(): void {
    if (this.disposing) return;
    const machineState = this.machine.state;
    const events = machineState.events;
    // Only walk the events the accumulator has not seen yet.
    for (let i = this.projectedSeq; i < events.length; i += 1) {
      const event = events[i];
      if (event !== undefined) {
        this.accumulator.push(event);
        if (event.type === 'agent/inbox') this.lastInboxSeq = event.seq;
      }
    }
    this.projectedSeq = events.length;
    // Blocks are collected incrementally: the walk remembers how far it got, so
    // a flush costs the events that arrived since the last one, not the whole
    // log. `blocksFromScan` re-judges `toBeyondHead` against the scan's own head,
    // because a range that ran past the reader stops doing so as events arrive.
    this.blockScan = collectBlocks(this.blockScan, events, machineState.lastSeq);
    const blocks = blocksFromScan(this.blockScan);
    this.accumulator.setBlocks(blocks);
    this.accumulator.setDeltas(machineState.deltas);

    this.version += 1;
    this.state = {
      version: this.version,
      session: machineState.session,
      status: machineState.status,
      lastSeq: machineState.lastSeq,
      headSeq: machineState.headSeq,
      inboxSeq: this.lastInboxSeq,
      rows: this.accumulator.rows,
      rowKeys: this.accumulator.rowKeys(),
      blocks,
      // Computed per publish rather than stored: it is a read of the last event,
      // and a stale copy of a list that can change between turns is worse than
      // walking a few thousand events once per animation frame.
      toolNames: latestToolNames(events),
      execution: this.executionFor(events),
      turnChanges: turnChangesFrom(events),
      agentWrite: latestWrite(events),
      pendingApproval: machineState.session?.pendingApproval ?? null,
      streamError: machineState.streamError,
      connecting: this.state.connecting,
      needsResync: machineState.needsResync,
      hasOlder: this.state.hasOlder,
      loadingOlder: this.state.loadingOlder,
      historyError: this.state.historyError,
      actionError: this.state.actionError,
      loadError: this.state.loadError,
    };
    for (const listener of this.listeners) listener();
  }

  /** Fold the loaded window once per append; a re-render must not re-walk it. */
  private executionFor(events: readonly Event[]): ExecutionGraph {
    const first = events[0]?.seq ?? 0;
    const last = events[events.length - 1]?.seq ?? 0;
    const key = `${String(events.length)}:${String(first)}:${String(last)}`;
    if (this.executionCache.key === key) return this.executionCache.graph;
    const graph = buildExecutionGraph(events);
    this.executionCache = { key, graph };
    return graph;
  }

  private setActionError(message: string): void {
    this.state = { ...this.state, actionError: message };
    this.schedule();
  }

  private setLoadError(message: string): void {
    this.state = { ...this.state, loadError: message, connecting: false };
    this.schedule();
  }

  clearActionError(): void {
    if (this.state.actionError === null) return;
    this.state = { ...this.state, actionError: null };
    this.schedule();
  }

  /**
   * Record a new approval mode for this session.
   *
   * The route appends one `session/approve` row and only answers with its seq,
   * so the chip is repainted from a fresh detail read: the value in force is a
   * fact the server folds, not something this store may guess from the click.
   */
  async setApproval(mode: string): Promise<boolean> {
    if (mode === '') return false;
    const setApprove = this.options.api.setApprove;
    if (typeof setApprove !== 'function') {
      this.setActionError(ui('当前客户端没有切换审批方式的入口'));
      return false;
    }
    try {
      // `call` keeps `this` on the client: a detached method reaches
      // `this.request` as undefined and the request never leaves the page.
      await setApprove.call(this.options.api, this.options.sessionId, mode);
      await this.refreshSession();
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /**
   * Switch this session to a permission preset (sandbox + approval together).
   *
   * Widening the sandbox needs `confirm`; the route refuses otherwise. As with
   * `setApproval`, the chip is repainted from a fresh detail read: the value in
   * force is a fact the server folds, not something this store may guess.
   */
  async setPermission(preset: string, confirm = false): Promise<boolean> {
    if (preset === '') return false;
    const setPermission = this.options.api.setPermission;
    if (typeof setPermission !== 'function') {
      this.setActionError(ui('当前客户端没有切换权限的入口'));
      return false;
    }
    try {
      await setPermission.call(this.options.api, this.options.sessionId, preset, confirm);
      await this.refreshSession();
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /** POST a session rename; the log event is the source of the next title. */
  async rename(title: string): Promise<boolean> {
    const trimmed = title.trim();
    if (trimmed === '') return false;
    const renameSession = this.options.api.renameSession;
    if (typeof renameSession !== 'function') {
      this.setActionError(ui('当前客户端没有重命名入口'));
      return false;
    }
    try {
      await renameSession(this.options.sessionId, trimmed);
      this.reload();
      return true;
    } catch (error) {
      this.setActionError(error instanceof Error ? error.message : String(error));
      return false;
    }
  }

  /** Ask the model for a fresh title from all human prompts so far. */
  async regenerateTitle(): Promise<boolean> {
    const regenerate = this.options.api.regenerateTitle;
    if (typeof regenerate !== 'function') {
      this.setActionError(ui('当前客户端没有标题生成入口'));
      return false;
    }
    try {
      await regenerate.call(this.options.api, this.options.sessionId);
      this.reload();
      return true;
    } catch (error) {
      this.setActionError(error instanceof Error ? error.message : String(error));
      return false;
    }
  }

  /** POST a user message. The transcript updates when the event arrives. */
  async sendMessage(
    text: string,
    attachments: readonly OutgoingAttachment[] = [],
    plan = false,
  ): Promise<boolean> {
    const trimmed = text.trim();
    if (trimmed === '') return false;
    try {
      // Plan mode rides on this one message (see PostMessageRequest.plan): it is
      // not remembered anywhere, so the next message says what it wants. The
      // four-argument call happens only when it is on, which keeps every other
      // request identical to what older servers and tests already see.
      if (plan) {
        await this.options.api.postMessage(this.options.sessionId, trimmed, attachments, true);
      } else {
        await this.options.api.postMessage(this.options.sessionId, trimmed, attachments);
      }
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /** Record a slash command. The row arrives on the stream; nothing is applied here. */
  async runCommand(command: SlashCommand): Promise<boolean> {
    try {
      await this.options.api.runCommand(this.options.sessionId, `/${command}`);
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /**
   * POST a message into the durable next-turn queue behind the running turn.
   * The row is the source of truth; the queue dock observes it on the stream.
   */
  async queueMessage(
    text: string,
    attachments: readonly OutgoingAttachment[] = [],
    plan = false,
  ): Promise<boolean> {
    const trimmed = text.trim();
    if (trimmed === '') return false;
    try {
      await this.options.api.postMessage(
        this.options.sessionId,
        trimmed,
        attachments,
        plan,
        'queue',
      );
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /** POST a message into the running turn (§4.10). The event arrives on the stream. */
  async steerTurn(text: string): Promise<boolean> {
    const trimmed = text.trim();
    if (trimmed === '') return false;
    try {
      await this.options.api.steer(this.options.sessionId, trimmed);
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /**
   * Retry the last failed turn (§4.6.1). The prompt and attachments are read
   * from the log by the server; this method sends only the idempotency key.
   * The new turn arrives on the stream like any other turn.
   */
  async retryLastTurn(): Promise<boolean> {
    const api = this.options.api;
    if (typeof api.retryLastTurn !== 'function') {
      this.setActionError(ui('当前客户端没有重试入口'));
      return false;
    }
    try {
      // Call through the object: AgentClient's method needs its `this` to
      // reach `request`. Extracting it into a local would lose the receiver.
      await api.retryLastTurn(this.options.sessionId);
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /**
   * Ask the running turn to stop (§4.9). Nothing is written here: the loop
   * appends `turn/end`, and the stream turns the status back to idle.
   */
  async cancelTurn(): Promise<boolean> {
    try {
      await this.options.api.cancel(this.options.sessionId);
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /** POST an approval decision. The event clears the pending approval. */
  async decide(decision: ApprovalDecision, note?: string, approvalId?: string): Promise<boolean> {
    const id = approvalId ?? this.state.pendingApproval?.approvalId;
    if (id === undefined || id === '') return false;
    try {
      await this.options.api.decide(
        this.options.sessionId,
        id,
        decision,
        note,
      );
      return true;
    } catch (error) {
      this.setActionError(errorMessage(error));
      return false;
    }
  }

  /**
   * Cancel the host deadline for the pending card once the person starts
   * interacting with it. Not an answer: the request stays pending, so there is
   * no local state transition and a failure is swallowed rather than shown.
   */
  async holdApproval(approvalId: string): Promise<boolean> {
    const hold = this.options.api.holdApproval;
    if (hold === undefined) return false;
    try {
      const held = await hold.call(this.options.api, this.options.sessionId, approvalId);
      return held !== false;
    } catch {
      return false;
    }
  }

  /** Events seen so far, for tests and diagnostics. */
  eventList(): readonly Event[] {
    return this.machine.state.events;
  }
}