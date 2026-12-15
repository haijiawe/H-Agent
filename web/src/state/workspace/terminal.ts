// The terminal's socket and log, independent of the view that draws them.
//
// Two places now show the same session terminal: the full tab in the dock, and
// the compact one under the diff. They must share one socket and one log; two
// panels with two sockets would disagree and the server only permits one run at
// a time anyway. The store lives in App (one per session), and both views read
// the same snapshot.
//
// GET /api/sessions/{id}/terminal speaks an older, smaller protocol than the
// event stream: a run frame starts one process, output frames arrive in order,
// and one exit frame ends it. There is no reconnect and no replay — a command is
// not a log entry you can catch up on, so a dropped socket is reported, not
// healed. That is why this store keeps no cursor and never retries.
import { WS_SUBPROTOCOL, terminalUrl } from '../../api/core/client';
import { decodeTerminalFrame } from '../../api/core/protocol';
import type { TerminalClientFrame, TerminalServerFrame } from '../../api/core/types';
import { t as tx } from '../../i18n';


/**
 * The socket, as the terminal needs it: send a frame, be told about frames, be
 * told when it ends. Deliberately smaller than WebSocket — a fake link in a test
 * is nine lines.
 */
export interface TerminalLink {
  send(frame: TerminalClientFrame): void;
  close(): void;
  onFrame(listener: (frame: TerminalServerFrame) => void): void;
  onClose(listener: (reason: string) => void): void;
  /** Optional so a fake link can omit it; the real socket calls it on open. */
  onOpen?(listener: () => void): void;
}

export type TerminalConnect = (sessionId: string) => TerminalLink;

/**
 * The production link: a WebSocket on the terminal route with the `haijiawe.v1`
 * subprotocol. The token is not sent here — the server set the HttpOnly cookie
 * when it served the shell, exactly as for the event stream.
 */
export function defaultConnect(sessionId: string): TerminalLink {
  const frameListeners: ((frame: TerminalServerFrame) => void)[] = [];
  const closeListeners: ((reason: string) => void)[] = [];
  const openListeners: (() => void)[] = [];
  /** Frames typed before the handshake finished. Bounded: a dead socket drops. */
  let queue: string[] = [];
  let socket: WebSocket | null = null;
  let failure: string | null = null;
  let settled = false;

  const announceOpen = (): void => {
    for (const listener of openListeners) listener();
  };

  const settle = (reason: string): void => {
    if (settled) return;
    settled = true;
    queue = [];
    for (const listener of closeListeners) listener(reason);
  };

  try {
    if (typeof WebSocket === 'undefined') {
      throw new Error(tx("dyn.eb697523a0"));
    }
    socket = new WebSocket(terminalUrl('', sessionId), [WS_SUBPROTOCOL]);
    socket.onopen = (): void => {
      const pending = queue;
      queue = [];
      for (const raw of pending) socket?.send(raw);
      announceOpen();
    };
    socket.onmessage = (event: MessageEvent): void => {
      if (typeof event.data !== 'string') return;
      let frame: TerminalServerFrame;
      try {
        frame = decodeTerminalFrame(event.data);
      } catch {
        // A frame this client does not know is a newer server, not a dead one:
        // dropping the frame keeps the socket usable for the kinds it does know.
        return;
      }
      for (const listener of frameListeners) listener(frame);
    };
    // A read-only session fails here: the server answers 403 before the upgrade,
    // so the browser can report only that the handshake did not complete.
    socket.onerror = (): void => {
      settle('');
    };
    socket.onclose = (event: CloseEvent): void => {
      settle(typeof event.reason === 'string' ? event.reason : '');
    };
  } catch (error) {
    failure = error instanceof Error ? error.message : String(error);
  }

  return {
    send: (frame) => {
      const raw = JSON.stringify(frame);
      if (socket !== null && socket.readyState === 1) {
        socket.send(raw);
        return;
      }
      if (queue.length < 16) queue.push(raw);
    },
    close: () => {
      // A close we asked for is not a failure: mark it settled so no listener
      // hears about it during unmount.
      settled = true;
      queue = [];
      socket?.close();
      socket = null;
    },
    onFrame: (listener) => {
      frameListeners.push(listener);
    },
    onClose: (listener) => {
      closeListeners.push(listener);
      if (failure !== null) listener(failure);
    },
    onOpen: (listener) => {
      openListeners.push(listener);
      if (socket !== null && socket.readyState === 1) listener();
    },
  };
}

export type RowKind = 'command' | 'stdout' | 'stderr' | 'info' | 'error';

export interface TerminalRow {
  /** Monotonic within one log; exists only to key the React list. */
  id: number;
  kind: RowKind;
  text: string;
}

interface TerminalLog {
  rows: TerminalRow[];
  nextId: number;
  /**
   * The tail of each stream that has no newline yet. Output chunks split on pipe
   * buffer boundaries, not line boundaries, so a line can arrive in pieces.
   */
  partial: { stdout: string; stderr: string };
}

/**
 * How many output lines are kept. A build can print hundreds of thousands of
 * lines; the operator reads the tail, and an unbounded log is a way to run the
 * tab out of memory while nobody is watching.
 */
const MAX_ROWS = 2000;

const EMPTY_LOG: TerminalLog = { rows: [], nextId: 1, partial: { stdout: '', stderr: '' } };

function pushRows(log: TerminalLog, kind: RowKind, texts: string[]): TerminalLog {
  if (texts.length === 0) return log;
  const added: TerminalRow[] = texts.map((text, index) => ({ id: log.nextId + index, kind, text }));
  const rows = log.rows.concat(added);
  // Drop from the front, never from the back: the newest lines are the ones the
  // operator is looking at.
  return {
    rows: rows.length > MAX_ROWS ? rows.slice(rows.length - MAX_ROWS) : rows,
    nextId: log.nextId + added.length,
    partial: log.partial,
  };
}

function appendOutput(log: TerminalLog, stream: 'stdout' | 'stderr', text: string): TerminalLog {
  const pieces = (log.partial[stream] + text).split('\n');
  const rest = pieces.pop() ?? '';
  const partial: TerminalLog['partial'] =
    stream === 'stdout' ? { ...log.partial, stdout: rest } : { ...log.partial, stderr: rest };
  return pushRows({ ...log, partial }, stream, pieces);
}

/** Print whatever the last chunk left without a newline, e.g. a prompt. */
function flushPartials(log: TerminalLog): TerminalLog {
  let next = log;
  if (next.partial.stdout !== '') next = pushRows(next, 'stdout', [next.partial.stdout]);
  if (next.partial.stderr !== '') next = pushRows(next, 'stderr', [next.partial.stderr]);
  if (next === log) return log;
  return { ...next, partial: { stdout: '', stderr: '' } };
}

function applyFrame(log: TerminalLog, frame: TerminalServerFrame): TerminalLog {
  switch (frame.kind) {
    case 'start':
      // The `$ command` row is printed when the frame is sent, so start adds
      // nothing to the log; it only tells the panel the command is really live.
      return log;
    case 'output':
      return appendOutput(log, frame.stream, frame.text);
    case 'exit': {
      const after = flushPartials(log);
      // stdoutTail/stderrTail are for a client that missed frames; this panel
      // rendered them as they arrived, so echoing the tails would duplicate.
      const text = frame.cancelled
        ? tx("dyn.e699eb9b50", { v1: String(frame.durationMs) })
        : frame.exitCode === -1
          ? tx("dyn.d3336c8ae7", { v1: String(frame.durationMs) })
          : tx("dyn.9531d889ed", { v1: String(frame.exitCode), v2: String(frame.durationMs) });
      return pushRows(after, 'info', [text]);
    }
    case 'denied':
      // The socket is still usable: this frame refused one run, not the socket.
      return pushRows(flushPartials(log), 'error', [tx("dyn.bcacaae961", { v1: frame.reason })]);
  }
}

export interface TerminalState {
  rows: readonly TerminalRow[];
  running: boolean;
  notice: string | null;
  dead: boolean;
  /** A dropped live socket is being re-opened; input waits for the handshake. */
  reconnecting: boolean;
}

export const IDLE_TERMINAL: TerminalState = Object.freeze({
  rows: [],
  running: false,
  notice: null,
  dead: false,
  reconnecting: false,
});

export interface TerminalStoreOptions {
  sessionId: string;
  /** Injected in tests; production uses `defaultConnect`. */
  connect?: TerminalConnect;
}

/**
 * One session terminal. `start()` is idempotent so both views can ask for it;
 * only App calls `stop()` when the session view goes away.
 */
export class TerminalStore {
  private readonly sessionId: string;
  private readonly connect: TerminalConnect;
  private readonly listeners = new Set<() => void>();
  private state: TerminalState = IDLE_TERMINAL;
  private log: TerminalLog = EMPTY_LOG;
  private link: TerminalLink | null = null;
  private started = false;
  private sawFrame = false;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private retryAttempt = 0;

  constructor(options: TerminalStoreOptions) {
    this.sessionId = options.sessionId;
    this.connect = options.connect ?? defaultConnect;
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getSnapshot = (): TerminalState => this.state;

  start(): void {
    if (this.started) return;
    this.started = true;
    this.sawFrame = false;
    this.retryAttempt = 0;
    this.log = EMPTY_LOG;
    this.state = { ...IDLE_TERMINAL };
    this.notify();
    this.openLink();
  }

  /**
   * Re-open a socket after a drop. The protocol has no replay cursor, so the
   * log stays exactly as it was; only the transport is replaced. A manual
   * reconnect resets the backoff counter, while an automatic retry keeps it.
   */
  reconnect(): void {
    if (!this.started) {
      this.start();
      return;
    }
    this.clearRetry();
    this.link?.close();
    this.link = null;
    this.sawFrame = false;
    this.retryAttempt = 0;
    this.state = {
      ...this.state,
      dead: true,
      reconnecting: true,
      running: false,
      notice: null,
    };
    this.notify();
    this.openLink();
  }

  private openLink(): void {
    const link = this.connect(this.sessionId);
    this.link = link;

    link.onOpen?.(() => {
      if (!this.started || this.link !== link) return;
      this.sawFrame = true;
      this.retryAttempt = 0;
      this.state = {
        ...this.state,
        dead: false,
        reconnecting: false,
        notice: null,
      };
      this.notify();
    });

    link.onFrame((frame) => {
      if (!this.started || this.link !== link) return;
      this.sawFrame = true;
      this.log = applyFrame(this.log, frame);
      this.state = {
        ...this.state,
        rows: this.log.rows,
        running:
          frame.kind === 'start'
            ? true
            : frame.kind === 'exit' || frame.kind === 'denied'
              ? false
              : this.state.running,
      };
      this.notify();
    });

    link.onClose((reason) => {
      if (!this.started || this.link !== link) return;
      this.link = null;
      const because = reason === '' ? '' : `（${reason}）`;
      // The socket cannot say *why* it did not open. A read-only session is a 403
      // before the upgrade, which the browser reports only as a failed
      // connection, so a close before one frame is that case by default — and
      // saying so is the honest reading rather than an empty pane.
      const shouldRetry = this.sawFrame || this.retryAttempt > 0;
      this.state = {
        ...this.state,
        rows: this.log.rows,
        running: false,
        dead: true,
        reconnecting: shouldRetry && this.retryAttempt < 5,
        notice: shouldRetry
          ? tx('terminal.reconnecting')
          : tx('dyn.6035ed6ddf', { v1: because }),
      };
      this.notify();
      if (shouldRetry) this.scheduleRetry();
    });
  }

  private scheduleRetry(): void {
    if (this.retryAttempt >= 5) {
      this.state = {
        ...this.state,
        dead: true,
        reconnecting: false,
        notice: tx('terminal.reconnectFailed'),
      };
      this.notify();
      return;
    }
    const delay = Math.min(30_000, 1_000 * 2 ** this.retryAttempt);
    this.retryAttempt += 1;
    this.clearRetry();
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      if (!this.started) return;
      this.openLink();
    }, delay);
  }

  private clearRetry(): void {
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
  }

  /** Runs have already been trimmed by the view; return false when refused. */
  run(command: string): boolean {
    const trimmed = command.trim();
    if (trimmed === '' || this.state.running || this.state.dead) return false;
    if (!this.started) this.start();
    if (this.state.dead) return false;
    this.link?.send({ kind: 'run', command: trimmed, cwd: '' });
    this.log = pushRows(this.log, 'command', [`$ ${trimmed}`]);
    this.state = { ...this.state, rows: this.log.rows, running: true };
    this.notify();
    return true;
  }

  cancel(): void {
    if (this.state.running) this.link?.send({ kind: 'cancel' });
  }

  clear(): void {
    this.log = EMPTY_LOG;
    this.state = { ...this.state, rows: [] };
    this.notify();
  }

  stop(): void {
    this.started = false;
    this.clearRetry();
    this.retryAttempt = 0;
    this.link?.close();
    this.link = null;
    this.log = EMPTY_LOG;
    this.state = IDLE_TERMINAL;
    this.notify();
  }

  private notify(): void {
    for (const listener of [...this.listeners]) listener();
  }
}
