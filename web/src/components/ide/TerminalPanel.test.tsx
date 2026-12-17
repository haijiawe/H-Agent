// The terminal drawer driven by a fake link: no server, no socket, no clock.
//
// Every test here is about what the panel does with frames the server really
// sends (crates/protocol/src/protocol/mod.rs Terminal*Frame), so the fake link only
// records what was sent and replays what arrives.
import { describe, expect, it, vi } from 'vitest';
import type { TerminalClientFrame, TerminalServerFrame } from '../../api/core/types';
import { interact, mount, typeInto } from '../../test/render';
import { TerminalPanel, TerminalDock } from './TerminalPanel';
import type { TerminalLink } from './TerminalPanel';
import { TerminalStore } from '../../state/workspace/terminal';

interface FakeLink {
  link: TerminalLink;
  sent: TerminalClientFrame[];
  emit: (frame: TerminalServerFrame) => void;
  emitAll: (frames: TerminalServerFrame[]) => void;
  open: () => void;
  closeWith: (reason: string) => void;
}

function fakeLink(): FakeLink {
  const sent: TerminalClientFrame[] = [];
  let frames: ((frame: TerminalServerFrame) => void) | null = null;
  let closed: ((reason: string) => void) | null = null;
  let opened: (() => void) | null = null;
  const link: TerminalLink = {
    send: (frame) => {
      sent.push(frame);
    },
    close: () => {
      // The panel closes on unmount; a fake link has nothing to release.
    },
    onFrame: (listener) => {
      frames = listener;
    },
    onClose: (listener) => {
      closed = listener;
    },
    onOpen: (listener) => {
      opened = listener;
    },
  };
  return {
    link,
    sent,
    emit: (frame) => {
      interact(() => frames?.(frame));
    },
    emitAll: (batch) => {
      // One act for the whole batch: 2000 frames must not mean 2000 renders.
      interact(() => {
        for (const frame of batch) frames?.(frame);
      });
    },
    open: () => {
      interact(() => opened?.());
    },
    closeWith: (reason) => {
      interact(() => closed?.(reason));
    },
  };
}

function rows(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>('.wb-term-line'));
}

function rowTexts(container: HTMLElement): string[] {
  return rows(container).map((row) => row.textContent ?? '');
}

function input(container: HTMLElement): HTMLInputElement {
  const field = container.querySelector<HTMLInputElement>('.wb-term-input');
  if (field === null) throw new Error('the panel has no command input');
  return field;
}

/** Type a command and press Enter, the way the operator does it. */
function run(container: HTMLElement, command: string): void {
  const field = input(container);
  typeInto(field, command);
  interact(() => {
    field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  });
}

function startFrame(command: string): TerminalServerFrame {
  return { kind: 'start', protocol: 1, command, cwd: '' };
}

function outputFrame(stream: 'stdout' | 'stderr', text: string): TerminalServerFrame {
  return { kind: 'output', protocol: 1, stream, text };
}

function exitFrame(exitCode: number, cancelled = false): TerminalServerFrame {
  return {
    kind: 'exit',
    protocol: 1,
    exitCode,
    durationMs: 42,
    cancelled,
    stdoutTail: '',
    stderrTail: '',
  };
}

describe('TerminalPanel', () => {
  it('sends a run frame carrying the command and the root cwd', () => {
    const fake = fakeLink();
    const view = mount(<TerminalPanel sessionId="s1" connect={() => fake.link} />);

    run(view.container, 'cargo test');

    expect(fake.sent).toEqual([{ kind: 'run', command: 'cargo test', cwd: '' }]);
    // The command line is echoed above its output, so the reader can tell which
    // run the following lines belong to.
    expect(rowTexts(view.container)).toEqual(['$ cargo test']);
    // One command at a time: the input closes until the exit frame arrives.
    expect(input(view.container).disabled).toBe(true);

    view.unmount();
  });

  it('appends output in arrival order and colours stdout and stderr apart', () => {
    const fake = fakeLink();
    const view = mount(<TerminalPanel sessionId="s1" connect={() => fake.link} />);

    fake.emit(startFrame('make'));
    fake.emit(outputFrame('stdout', 'building\n'));
    fake.emit(outputFrame('stderr', 'warning: unused\n'));
    fake.emit(outputFrame('stdout', 'done\n'));

    const lines = rows(view.container);
    expect(lines.map((row) => row.textContent)).toEqual(['building', 'warning: unused', 'done']);
    expect(lines[0]?.className).toContain('wb-term-stdout');
    expect(lines[1]?.className).toContain('wb-term-stderr');
    expect(lines[2]?.className).toContain('wb-term-stdout');

    view.unmount();
  });

  it('prints the exit code and duration, and re-opens the input', () => {
    const fake = fakeLink();
    const view = mount(<TerminalPanel sessionId="s1" connect={() => fake.link} />);

    run(view.container, 'false');
    fake.emit(startFrame('false'));
    fake.emit(exitFrame(1));

    expect(rowTexts(view.container)).toEqual(['$ false', '退出码 1（耗时 42ms）']);
    expect(input(view.container).disabled).toBe(false);

    // A cancelled command says so instead of pretending it failed on its own.
    run(view.container, 'sleep 900');
    fake.emit(startFrame('sleep 900'));
    fake.emit(exitFrame(-1, true));
    expect(rowTexts(view.container).at(-1)).toContain('已取消');

    view.unmount();
  });

  it('prints a denial and leaves the socket usable for the next command', () => {
    const fake = fakeLink();
    const view = mount(<TerminalPanel sessionId="s1" connect={() => fake.link} />);

    run(view.container, 'cargo build');
    fake.emit(startFrame('cargo build'));
    fake.emit({ kind: 'denied', protocol: 1, reason: 'a command is already running' });

    expect(rowTexts(view.container).at(-1)).toContain('a command is already running');
    const denial = rows(view.container).at(-1);
    expect(denial?.className).toContain('wb-term-error');
    // A denial refuses one run, not the socket: the input must come back.
    expect(input(view.container).disabled).toBe(false);

    run(view.container, 'cargo build --release');
    expect(fake.sent).toEqual([
      { kind: 'run', command: 'cargo build', cwd: '' },
      { kind: 'run', command: 'cargo build --release', cwd: '' },
    ]);

    view.unmount();
  });

  it('re-opens a dropped live socket without throwing away the log', () => {
    vi.useFakeTimers();
    try {
      const first = fakeLink();
      const second = fakeLink();
      const connect = vi.fn()
        .mockReturnValueOnce(first.link)
        .mockReturnValueOnce(second.link);
      const view = mount(<TerminalPanel sessionId="s1" connect={connect} />);

      first.open();
      first.emit(startFrame('cargo build'));
      first.emit(outputFrame('stdout', 'compiling\n'));
      first.closeWith('the server went away');

      // The protocol has no replay. Keep the rows, close the input while the
      // transport is being replaced, and say what is happening.
      expect(input(view.container).disabled).toBe(true);
      expect(view.container.querySelector('.wb-term-state')?.textContent).toContain('正在重连');
      expect(view.container.textContent).toContain('compiling');
      expect(view.container.querySelector('.wb-term-notice')?.textContent).toContain('正在重连');

      interact(() => {
        vi.advanceTimersByTime(1_000);
      });
      expect(connect).toHaveBeenCalledTimes(2);
      second.open();
      expect(input(view.container).disabled).toBe(false);
      expect(view.container.querySelector('.wb-term-state')?.textContent).toBe('空闲');
      expect(view.container.textContent).toContain('compiling');
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it('keeps the newest 2000 lines and drops the oldest', () => {
    const fake = fakeLink();
    const view = mount(<TerminalPanel sessionId="s1" connect={() => fake.link} />);

    const batch: TerminalServerFrame[] = [];
    for (let index = 0; index < 2005; index += 1) {
      batch.push(outputFrame('stdout', `old-${String(index).padStart(4, '0')}\n`));
    }
    fake.emitAll(batch);

    const texts = rowTexts(view.container);
    expect(texts).toHaveLength(2000);
    expect(texts[0]).toBe('old-0005');
    expect(texts.at(-1)).toBe('old-2004');
    expect(texts).not.toContain('old-0000');

    view.unmount();
  });

  it('reports a failed handshake as a read-only session and offers a manual retry', () => {
    const first = fakeLink();
    const second = fakeLink();
    const connect = vi.fn()
      .mockReturnValueOnce(first.link)
      .mockReturnValueOnce(second.link);
    const view = mount(<TerminalPanel sessionId="s1" connect={connect} />);

    // A read-only session is a 403 before the upgrade, which the browser can
    // only report as a connection that never opened.
    first.closeWith('');

    const hint = view.container.querySelector('.wb-term-hint.is-dead');
    expect(hint?.textContent).toContain('这个会话是只读模式启动的，没有终端');
    expect(view.container.querySelector('.wb-term')?.classList.contains('is-dead')).toBe(true);
    expect(view.container.querySelector('.wb-term')?.classList.contains('is-empty')).toBe(true);
    // A failed handshake is not retried in a loop, but the operator gets one
    // explicit retry control instead of being told to refresh the whole page.
    const retry = view.container.querySelector<HTMLButtonElement>('.wb-term-reconnect');
    expect(retry).not.toBeNull();
    expect(retry?.textContent).toBe('重连');
    expect(view.container.querySelector('.wb-term-state')?.textContent).toBe('已断开');
    // The reason moves into the empty log, not a banner below a blank pane.
    expect(view.container.querySelector('.wb-term-notice')).toBeNull();
    expect(connect).toHaveBeenCalledTimes(1);
    // Typing into a socket that is gone would queue a command nobody sends.
    expect(input(view.container).disabled).toBe(true);

    interact(() => retry?.click());
    expect(connect).toHaveBeenCalledTimes(2);
    second.open();
    expect(input(view.container).disabled).toBe(false);
    view.unmount();
  });

  it('draws the full tab and the compact dock from one socket and one log', () => {
    const fake = fakeLink();
    const connect = vi.fn(() => fake.link);
    const store = new TerminalStore({ sessionId: 's1', connect });
    const view = mount(
      <div>
        <TerminalPanel sessionId="s1" store={store} />
        <TerminalDock store={store} />
      </div>,
    );

    // Both effects ask to start; the store is idempotent.
    expect(connect).toHaveBeenCalledTimes(1);

    fake.emit(startFrame('cargo test'));
    fake.emit(outputFrame('stdout', 'shared output\n'));

    const full = view.container.querySelector('.wb-term:not(.wb-term-dock)') as HTMLElement;
    const compact = view.container.querySelector('.wb-term-dock') as HTMLElement;
    expect(full.textContent).toContain('shared output');
    expect(compact.textContent).toContain('shared output');

    view.unmount();
    store.stop();
  });
});
