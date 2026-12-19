// Persistent PTY surface in the terminal dock: mode switch, raw keystrokes,
// base64 output rendering, exit/restart and cleanup. The fake PTY link plays
// the server's `/api/sessions/{id}/pty` frames without a socket.
import { describe, expect, it, vi } from 'vitest';
import type {
  PtyClientFrame,
  PtyServerFrame,
  TerminalClientFrame,
  TerminalServerFrame,
} from '../../api/core/types';
import { interact, mount, typeInto } from '../../test/render';
import { TerminalPanel } from './TerminalPanel';
import type { PtyLink, PtyConnect } from '../../state/workspace/pty';
import type { TerminalLink } from '../../state/workspace/terminal';

function b64(text: string): string {
  let binary = '';
  for (const byte of new TextEncoder().encode(text)) binary += String.fromCharCode(byte);
  return btoa(binary);
}

interface FakePty {
  link: PtyLink;
  sent: PtyClientFrame[];
  closed: () => boolean;
  emit: (frame: PtyServerFrame) => void;
  closeWith: (reason: string) => void;
  connect: PtyConnect;
  calls: () => Array<[string, number, number]>;
}

function fakePty(): FakePty {
  const sent: PtyClientFrame[] = [];
  const calls: Array<[string, number, number]> = [];
  let frameListener: ((frame: PtyServerFrame) => void) | null = null;
  let closeListener: ((reason: string) => void) | null = null;
  let isClosed = false;
  const link: PtyLink = {
    send: (frame) => sent.push(frame),
    close: () => {
      isClosed = true;
    },
    onFrame: (listener) => {
      frameListener = listener;
    },
    onClose: (listener) => {
      closeListener = listener;
    },
  };
  const connect: PtyConnect = (sessionId, cols, rows) => {
    calls.push([sessionId, cols, rows]);
    return link;
  };
  return {
    link,
    sent,
    closed: () => isClosed,
    emit: (frame) => {
      interact(() => frameListener?.(frame));
    },
    closeWith: (reason) => {
      interact(() => closeListener?.(reason));
    },
    connect,
    calls: () => calls,
  };
}

function fakeLine(): { link: TerminalLink; sent: TerminalClientFrame[] } {
  const sent: TerminalClientFrame[] = [];
  return {
    sent,
    link: {
      send: (frame) => sent.push(frame),
      close: () => {},
      onFrame: (_listener: (frame: TerminalServerFrame) => void) => {},
      onClose: (_listener: (reason: string) => void) => {},
    },
  };
}

function ptyText(container: HTMLElement): string[] {
  return Array.from(container.querySelectorAll<HTMLElement>('.wb-pty-line')).map(
    (row) => row.textContent ?? '',
  );
}

describe('TerminalPanel interactive PTY', () => {
  it('switches to the persistent shell, renders UTF-8 output and sends raw keys', () => {
    const pty = fakePty();
    const line = fakeLine();
    const view = mount(
      <TerminalPanel sessionId="s-1" connect={() => line.link} ptyConnect={pty.connect} />,
    );

    // The line terminal stays the default: sandboxed and remote sessions only
    // have that surface.
    expect(view.container.querySelector('.wb-term-input')).not.toBeNull();
    expect(pty.calls()).toHaveLength(0);

    const ptyButton = view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-pty"]');
    if (ptyButton === null) throw new Error('missing interactive mode button');
    interact(() => ptyButton.click());
    expect(pty.calls()).toEqual([['s-1', 100, 28]]);

    const state = view.container.querySelector<HTMLElement>('[data-testid="terminal-state"]');
    expect(state?.textContent).toBe('启动中…');
    const input = view.container.querySelector<HTMLTextAreaElement>('[data-testid="pty-input"]');
    if (input === null) throw new Error('missing pty input');
    expect(input.disabled).toBe(true);

    pty.emit({ kind: 'ready', protocol: 1, pid: 4242, cwd: '/', cols: 100, rows: 28 });
    expect(state?.textContent).toBe('运行中');
    expect(input.disabled).toBe(false);

    pty.emit({ kind: 'output', protocol: 1, data: b64('hello\r\n世界\r\n$ ') });
    expect(ptyText(view.container)).toEqual(['hello', '世界', '$  ']);
    const cursor = view.container.querySelector('[data-testid="pty-cursor"]');
    expect(cursor?.textContent).toBe(' ');

    typeInto(input, 'ls -la');
    expect(pty.sent.at(-1)).toEqual({ kind: 'input', text: 'ls -la' });
    expect(input.value).toBe('');

    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    expect(pty.sent.at(-1)).toEqual({ kind: 'input', text: '\r' });

    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true }));
    });
    expect(pty.sent.at(-1)).toEqual({ kind: 'input', text: '\x1b[A' });

    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'c', ctrlKey: true, bubbles: true }));
    });
    expect(pty.sent.at(-1)).toEqual({ kind: 'input', text: '\x03' });

    view.unmount();
    expect(pty.closed()).toBe(true);
  });

  it('shows the exit code and restarts a fresh shell on demand', () => {
    const pty = fakePty();
    const line = fakeLine();
    const view = mount(
      <TerminalPanel sessionId="s-1" connect={() => line.link} ptyConnect={pty.connect} />,
    );
    const ptyButton = view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-pty"]')!;
    interact(() => ptyButton.click());
    pty.emit({ kind: 'ready', protocol: 1, pid: 9, cwd: '/', cols: 100, rows: 28 });
    pty.emit({ kind: 'output', protocol: 1, data: b64('bye\r\n') });
    pty.emit({ kind: 'exit', protocol: 1, exitCode: 7 });

    expect(view.container.querySelector('[data-testid="terminal-state"]')?.textContent).toBe(
      '已退出（退出码 7）',
    );
    const input = view.container.querySelector<HTMLTextAreaElement>('[data-testid="pty-input"]')!;
    expect(input.disabled).toBe(true);
    expect(view.container.textContent).toContain('bye');

    const restart = view.container.querySelector<HTMLButtonElement>('.wb-term-reconnect');
    expect(restart).not.toBeNull();
    interact(() => restart!.click());
    expect(pty.calls()).toHaveLength(2);
    expect(pty.calls()[1]?.[0]).toBe('s-1');
    const inputAfter = view.container.querySelector<HTMLTextAreaElement>('[data-testid="pty-input"]')!;
    expect(inputAfter.disabled).toBe(true);
    pty.emit({ kind: 'ready', protocol: 1, pid: 10, cwd: '/', cols: 100, rows: 28 });
    expect(inputAfter.disabled).toBe(false);
    expect(ptyText(view.container)).toEqual([' ']);
    view.unmount();
  });

  it('surfaces a dropped socket and lets the operator restart', () => {
    const pty = fakePty();
    const line = fakeLine();
    const view = mount(
      <TerminalPanel sessionId="s-1" connect={() => line.link} ptyConnect={pty.connect} />,
    );
    const ptyButton = view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-pty"]')!;
    interact(() => ptyButton.click());
    pty.closeWith('full-access required');

    expect(view.container.querySelector('[data-testid="terminal-state"]')?.textContent).toBe('不可用');
    expect(view.container.textContent).toContain('full-access required');
    expect(view.container.querySelector<HTMLTextAreaElement>('[data-testid="pty-input"]')?.disabled).toBe(true);

    // An explicit error from the server is shown on the notice line, too.
    const pty2 = fakePty();
    const view2 = mount(
      <TerminalPanel sessionId="s-2" connect={() => fakeLine().link} ptyConnect={pty2.connect} />,
    );
    const button2 = view2.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-pty"]')!;
    interact(() => button2.click());
    pty2.emit({ kind: 'denied', protocol: 1, reason: 'this host offers no interactive terminal' });
    expect(view2.container.textContent).toContain('this host offers no interactive terminal');
    view.unmount();
    view2.unmount();
  });

  it('keeps the shell alive when toggling back to command line and forward again', () => {
    const pty = fakePty();
    const line = fakeLine();
    const view = mount(
      <TerminalPanel sessionId="s-1" connect={() => line.link} ptyConnect={vi.fn(pty.connect)} />,
    );
    const toPty = view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-pty"]')!;
    const toCommand = view.container.querySelector<HTMLButtonElement>('[data-testid="terminal-mode-command"]')!;
    interact(() => toPty.click());
    pty.emit({ kind: 'ready', protocol: 1, pid: 1, cwd: '/', cols: 100, rows: 28 });
    pty.emit({ kind: 'output', protocol: 1, data: b64('kept\r\n') });

    interact(() => toCommand.click());
    expect(view.container.querySelector('.wb-term-input')).not.toBeNull();
    expect(pty.closed()).toBe(false);

    interact(() => toPty.click());
    expect(pty.calls()).toHaveLength(1);
    expect(ptyText(view.container)).toEqual(['kept', ' ']);
    view.unmount();
    expect(pty.closed()).toBe(true);
  });
});