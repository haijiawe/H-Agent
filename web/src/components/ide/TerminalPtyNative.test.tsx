// Native VT emulator path: when the browser can measure the panel, PtyScreen
// mounts xterm.js and forwards raw output/input. jsdom has no layout, so this
// test mocks xterm + ResizeObserver and asserts the wiring without a socket.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { PtyClientFrame, PtyServerFrame } from '../../api/core/types';
import { interact, mount, waitFor } from '../../test/render';
import type { PtyConnect, PtyLink } from '../../state/workspace/pty';
import type { TerminalLink } from '../../state/workspace/terminal';

const hoisted = vi.hoisted(() => {
  const terminals: FakeTerminal[] = [];
  class FakeTerminal {
    cols = 80;
    rows = 24;
    writes: string[] = [];
    resets = 0;
    cleared = 0;
    focused = 0;
    disposed = false;
    dataCb: ((data: string) => void) | null = null;
    options: Record<string, unknown>;
    constructor(options: Record<string, unknown>) {
      this.options = options;
      terminals.push(this);
    }
    loadAddon(): void {}
    open(host: HTMLElement): void {
      const el = document.createElement('div');
      el.className = 'xterm';
      host.appendChild(el);
    }
    write(data: string): void {
      this.writes.push(data);
    }
    reset(): void {
      this.resets += 1;
    }
    clear(): void {
      this.cleared += 1;
    }
    onData(cb: (data: string) => void): { dispose: () => void } {
      this.dataCb = cb;
      return {
        dispose: () => {
          this.dataCb = null;
        },
      };
    }
    focus(): void {
      this.focused += 1;
    }
    dispose(): void {
      this.disposed = true;
    }
    emitInput(data: string): void {
      this.dataCb?.(data);
    }
  }
  class FakeFitAddon {
    fit(): void {
      const term = terminals.at(-1);
      if (term === undefined) throw new Error('no terminal');
      term.cols = 142;
      term.rows = 36;
    }
  }
  return { terminals, FakeTerminal, FakeFitAddon };
});

vi.mock('@xterm/xterm', () => ({ Terminal: hoisted.FakeTerminal }));
vi.mock('@xterm/addon-fit', () => ({ FitAddon: hoisted.FakeFitAddon }));

import { TerminalPanel } from './TerminalPanel';

function b64(text: string): string {
  let binary = '';
  for (const byte of new TextEncoder().encode(text)) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function fakePty(): {
  connect: PtyConnect;
  sent: PtyClientFrame[];
  emit: (frame: PtyServerFrame) => void;
} {
  const sent: PtyClientFrame[] = [];
  let frameListener: ((frame: PtyServerFrame) => void) | null = null;
  const link: PtyLink = {
    send: (frame) => sent.push(frame),
    close: () => {},
    onFrame: (listener) => {
      frameListener = listener;
    },
    onClose: () => {},
  };
  return {
    connect: () => link,
    sent,
    emit: (frame) => {
      interact(() => frameListener?.(frame));
    },
  };
}

const lineLink: TerminalLink = {
  send: () => {},
  close: () => {},
  onFrame: () => {},
  onClose: () => {},
};

describe('TerminalPanel native xterm path', () => {
  const originalRO = globalThis.ResizeObserver;
  const originalRect = HTMLElement.prototype.getBoundingClientRect;

  afterEach(() => {
    hoisted.terminals.length = 0;
    globalThis.ResizeObserver = originalRO;
    HTMLElement.prototype.getBoundingClientRect = originalRect;
  });

  it('feeds raw ANSI output to xterm, forwards input and resizes through the fit addon', async () => {
    class FakeRO {
      constructor(private readonly cb: ResizeObserverCallback) {}
      observe(): void {
        this.cb([], this as unknown as ResizeObserver);
      }
      disconnect(): void {}
      unobserve(): void {}
    }
    globalThis.ResizeObserver = FakeRO as unknown as typeof ResizeObserver;
    HTMLElement.prototype.getBoundingClientRect = function rect(): DOMRect {
      return { width: 800, height: 400, top: 0, left: 0, right: 800, bottom: 400, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    };

    const pty = fakePty();
    const view = mount(
      <TerminalPanel sessionId="s-1" connect={() => lineLink} ptyConnect={pty.connect} />,
    );
    const button = view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-pty"]')!;
    interact(() => button.click());
    await waitFor(() => hoisted.terminals.length === 1);
    const term = hoisted.terminals[0]!;

    // FitAddon measured the visible host and pushed the real grid to the PTY.
    expect(pty.sent).toContainEqual({ kind: 'resize', cols: 142, rows: 36 });
    expect(view.container.querySelector('[data-testid="pty-xterm"] .xterm')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="pty-input"]')).toBeNull();

    pty.emit({ kind: 'ready', protocol: 1, pid: 7, cwd: '/', cols: 142, rows: 36 });
    expect(term.focused).toBeGreaterThan(0);

    // Colors and cursor controls reach the emulator untouched (the fallback
    // line buffer strips them, so this distinguishes a real VT path).
    const colored = '\x1b[31mred\x1b[0m\r\n\x1b[2J\x1b[H$ ';
    pty.emit({ kind: 'output', protocol: 1, data: b64(colored) });
    expect(term.writes).toContain(colored);

    interact(() => term.emitInput('\x1b[A'));
    expect(pty.sent.at(-1)).toEqual({ kind: 'input', text: '\x1b[A' });

    // Clearing resets the emulator, not just the fallback buffer.
    const clear = view.container.querySelector<HTMLButtonElement>('.wb-term-actions button');
    expect(clear).not.toBeNull();
    interact(() => clear!.click());
    expect(term.resets).toBeGreaterThan(0);

    view.unmount();
    expect(term.disposed).toBe(true);
  });

  it('replays the bounded transcript when the native view remounts after a tab switch', async () => {
    class FakeRO {
      constructor(private readonly cb: ResizeObserverCallback) {}
      observe(): void {
        this.cb([], this as unknown as ResizeObserver);
      }
      disconnect(): void {}
      unobserve(): void {}
    }
    globalThis.ResizeObserver = FakeRO as unknown as typeof ResizeObserver;
    HTMLElement.prototype.getBoundingClientRect = function rect(): DOMRect {
      return { width: 800, height: 400, top: 0, left: 0, right: 800, bottom: 400, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    };
    const pty = fakePty();
    const view = mount(
      <TerminalPanel sessionId="s-1" connect={() => lineLink} ptyConnect={pty.connect} />,
    );
    interact(() =>
      view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-pty"]')!.click(),
    );
    await waitFor(() => hoisted.terminals.length === 1);
    pty.emit({ kind: 'output', protocol: 1, data: b64('\x1b[32mkept\x1b[0m\r\n') });

    interact(() =>
      view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-command"]')!.click(),
    );
    interact(() =>
      view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-pty"]')!.click(),
    );
    await waitFor(() => hoisted.terminals.length === 2);
    expect(hoisted.terminals[1]!.writes).toContain('\x1b[32mkept\x1b[0m\r\n');
    view.unmount();
  });
});