// State and socket for the browser-side persistent PTY.
//
// The line terminal (`terminal.ts`) runs one command per frame. This store owns
// the other surface: one long-lived shell, raw input bytes, resize frames, and
// a small terminal buffer. It is analogous to `TerminalStore`, but a dropped
// socket cannot resume a shell (the process died with it), so the only recovery
// is restarting a fresh shell.
import { ptyTerminalUrl, WS_SUBPROTOCOL } from '../../api/core/client';
import { decodePtyFrame } from '../../api/core/protocol';
import type { PtyClientFrame, PtyServerFrame } from '../../api/core/types';
import { t as tx } from '../../i18n';
import { PtyBuffer, type PtySnapshot } from './ptyBuffer';

export interface PtyLink {
  send(frame: PtyClientFrame): void;
  close(): void;
  onFrame(listener: (frame: PtyServerFrame) => void): void;
  onClose(listener: (reason: string) => void): void;
  onOpen?(listener: () => void): void;
}

export type PtyConnect = (sessionId: string, cols: number, rows: number) => PtyLink;

export function defaultPtyConnect(sessionId: string, cols: number, rows: number): PtyLink {
  const frameListeners: ((frame: PtyServerFrame) => void)[] = [];
  const closeListeners: ((reason: string) => void)[] = [];
  const openListeners: (() => void)[] = [];
  let queue: string[] = [];
  let socket: WebSocket | null = null;
  let failure: string | null = null;
  let settled = false;

  const settle = (reason: string): void => {
    if (settled) return;
    settled = true;
    queue = [];
    for (const listener of closeListeners) listener(reason);
  };

  try {
    if (typeof WebSocket === 'undefined') {
      throw new Error(tx('dyn.eb697523a0'));
    }
    socket = new WebSocket(ptyTerminalUrl('', sessionId, cols, rows), [WS_SUBPROTOCOL]);
    socket.onopen = (): void => {
      const pending = queue;
      queue = [];
      for (const raw of pending) socket?.send(raw);
      for (const listener of openListeners) listener();
    };
    socket.onmessage = (event: MessageEvent): void => {
      if (typeof event.data !== 'string') return;
      let frame: PtyServerFrame;
      try {
        frame = decodePtyFrame(event.data);
      } catch {
        return;
      }
      for (const listener of frameListeners) listener(frame);
    };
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
      if (queue.length < 64) queue.push(raw);
    },
    close: () => {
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

const BASE64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';

/** Decode standard base64 (with or without padding) without relying on atob. */
export function decodeBase64Bytes(data: string): Uint8Array {
  const clean = data.replace(/[^A-Za-z0-9+/]/g, '');
  const bytes: number[] = [];
  let buffer = 0;
  let bits = 0;
  for (let index = 0; index < clean.length; index += 1) {
    const value = BASE64.indexOf(clean[index] ?? '');
    if (value < 0) continue;
    buffer = (buffer << 6) | value;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      bytes.push((buffer >> bits) & 0xff);
    }
  }
  return Uint8Array.from(bytes);
}

export type PtyStatus = 'idle' | 'connecting' | 'ready' | 'exited' | 'dead';

export interface PtyState extends PtySnapshot {
  status: PtyStatus;
  notice: string | null;
  pid: number | null;
  exitCode: number | null;
  cols: number;
  rows: number;
}

export interface PtyStoreOptions {
  sessionId: string;
  connect?: PtyConnect;
  cols?: number;
  rows?: number;
}

/** Raw replay buffer cap: enough for a working session without unbounded
 * memory growth in a long-lived shell. */
const MAX_TRANSCRIPT_CHARS = 256 * 1024;

const MIN_COLS = 20;
const MAX_COLS = 400;
const MIN_ROWS = 5;
const MAX_ROWS = 200;

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

export class PtyStore {
  private readonly sessionId: string;
  private readonly connect: PtyConnect;
  private readonly listeners = new Set<() => void>();
  /** Raw decoded output stream for the full terminal emulator. */
  private readonly outputListeners = new Set<(data: string) => void>();
  /** Fires when the screen is reset (new shell or explicit clear). */
  private readonly resetListeners = new Set<() => void>();
  private transcript = '';
  private readonly buffer: PtyBuffer;
  private decoder = new TextDecoder('utf-8');
  private state: PtyState;
  private link: PtyLink | null = null;
  private generation = 0;
  private started = false;
  private stopped = false;

  constructor(options: PtyStoreOptions) {
    this.sessionId = options.sessionId;
    this.connect = options.connect ?? defaultPtyConnect;
    const cols = clamp(options.cols ?? 100, MIN_COLS, MAX_COLS);
    const rows = clamp(options.rows ?? 28, MIN_ROWS, MAX_ROWS);
    this.buffer = new PtyBuffer();
    this.state = this.makeState('idle', null, null, null, cols, rows);
  }

  private makeState(
    status: PtyStatus,
    notice: string | null,
    pid: number | null,
    exitCode: number | null,
    cols = this.state?.cols ?? 100,
    rows = this.state?.rows ?? 28,
  ): PtyState {
    const snapshot = this.buffer?.snapshot() ?? {
      lines: [''],
      cursorRow: 0,
      cursorCol: 0,
      cursorVisible: true,
    };
    return { ...snapshot, status, notice, pid, exitCode, cols, rows };
  }

  private emit(patch: Partial<Pick<PtyState, 'status' | 'notice' | 'pid' | 'exitCode' | 'cols' | 'rows'>> = {}): void {
    const current = this.state;
    this.state = this.makeState(
      patch.status ?? current.status,
      patch.notice !== undefined ? patch.notice : current.notice,
      patch.pid !== undefined ? patch.pid : current.pid,
      patch.exitCode !== undefined ? patch.exitCode : current.exitCode,
      patch.cols ?? current.cols,
      patch.rows ?? current.rows,
    );
    for (const listener of this.listeners) listener();
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getSnapshot = (): PtyState => this.state;

  /** Subscribe to raw decoded output (including ANSI control sequences). */
  onOutput(listener: (data: string) => void): () => void {
    this.outputListeners.add(listener);
    return () => {
      this.outputListeners.delete(listener);
    };
  }

  /** Subscribe to screen resets: a fresh shell replaced the old one, or the
   * operator cleared the screen. */
  onReset(listener: () => void): () => void {
    this.resetListeners.add(listener);
    return () => {
      this.resetListeners.delete(listener);
    };
  }

  /** Bounded raw transcript since the last reset, for replaying into a newly
   * mounted terminal emulator. */
  snapshotOutput(): string {
    return this.transcript;
  }

  private emitOutput(data: string): void {
    if (data === '') return;
    this.transcript += data;
    if (this.transcript.length > MAX_TRANSCRIPT_CHARS) {
      const cut = this.transcript.length - MAX_TRANSCRIPT_CHARS;
      const nextLine = this.transcript.indexOf('\n', cut);
      this.transcript =
        nextLine >= 0 && nextLine < this.transcript.length - 1
          ? this.transcript.slice(nextLine + 1)
          : this.transcript.slice(cut);
    }
    for (const listener of this.outputListeners) listener(data);
  }

  private resetScreen(): void {
    this.transcript = '';
    for (const listener of this.resetListeners) listener();
  }

  /** Idempotent; the component calls this when switching to interactive mode. */
  start(): void {
    if (this.started) return;
    this.started = true;
    this.stopped = false;
    this.open();
  }

  private open(): void {
    const generation = ++this.generation;
    this.decoder = new TextDecoder('utf-8');
    this.buffer.reset();
    this.resetScreen();
    this.emit({ status: 'connecting', notice: null, pid: null, exitCode: null });
    let link: PtyLink;
    try {
      link = this.connect(this.sessionId, this.state.cols, this.state.rows);
    } catch (error) {
      this.emit({
        status: 'dead',
        notice: error instanceof Error ? error.message : String(error),
      });
      return;
    }
    this.link = link;
    link.onFrame((frame) => {
      if (generation !== this.generation || this.stopped) return;
      this.applyFrame(frame);
    });
    link.onClose((reason) => {
      if (generation !== this.generation || this.stopped) return;
      if (this.state.status === 'exited') return;
      this.emit({
        status: 'dead',
        notice:
          reason.trim() !== '' ? reason : tx('交互终端连接已断开；全权限本机会话才提供持久 PTY。'),
      });
    });
  }

  private applyFrame(frame: PtyServerFrame): void {
    switch (frame.kind) {
      case 'ready':
        this.emit({ status: 'ready', pid: frame.pid, notice: null });
        break;
      case 'output': {
        const bytes = decodeBase64Bytes(frame.data);
        const decoded = this.decoder.decode(bytes, { stream: true });
        if (decoded !== '') {
          this.buffer.write(decoded);
          this.emitOutput(decoded);
          this.emit();
        }
        break;
      }
      case 'exit': {
        const tail = this.decoder.decode();
        if (tail !== '') {
          this.buffer.write(tail);
          this.emitOutput(tail);
        }
        this.emit({ status: 'exited', exitCode: frame.exitCode });
        break;
      }
      case 'denied':
        this.emit({
          status: this.state.status === 'connecting' ? 'dead' : this.state.status,
          notice: frame.reason,
        });
        break;
    }
  }

  /** Start a fresh shell, replacing the dead or exited one. */
  restart(): void {
    this.generation += 1;
    const old = this.link;
    this.link = null;
    old?.close();
    this.stopped = false;
    this.started = true;
    this.open();
  }

  stop(): void {
    this.stopped = true;
    this.generation += 1;
    this.link?.close();
    this.link = null;
    this.started = false;
  }

  sendInput(text: string): void {
    if (text === '') return;
    if (this.state.status !== 'ready' && this.state.status !== 'connecting') return;
    this.link?.send({ kind: 'input', text });
  }

  resize(cols: number, rows: number): void {
    const nextCols = clamp(Math.round(cols), MIN_COLS, MAX_COLS);
    const nextRows = clamp(Math.round(rows), MIN_ROWS, MAX_ROWS);
    if (nextCols === this.state.cols && nextRows === this.state.rows) return;
    this.emit({ cols: nextCols, rows: nextRows });
    if (this.state.status === 'ready' || this.state.status === 'connecting') {
      this.link?.send({ kind: 'resize', cols: nextCols, rows: nextRows });
    }
  }

  kill(): void {
    if (this.state.status === 'ready' || this.state.status === 'connecting') {
      this.link?.send({ kind: 'kill' });
    }
  }

  clearScreen(): void {
    this.buffer.reset();
    this.resetScreen();
    this.emit();
  }
}