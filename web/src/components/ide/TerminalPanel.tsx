// Two views of one session terminal: the full tab in the dock, and the compact
// one under the diff. The socket and log live in `state/workspace/terminal.ts`;
// this file owns only the drawing and the input draft. Two components with two
// sockets would disagree and the server permits one run at a time anyway.
//
// The full dock tab also offers the persistent PTY surface: one long-lived
// shell with raw keystrokes and resize frames. It sits beside the line terminal
// instead of replacing it, because sandboxed sessions and remote hosts only have
// the line runner (a PTY bypasses the workspace enforcer).
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type {
  FormEvent,
  KeyboardEvent as ReactKeyboardEvent,
  MutableRefObject,
} from 'react';
import { TerminalStore } from '../../state/workspace/terminal';
import type { TerminalConnect, TerminalState } from '../../state/workspace/terminal';
import { PtyStore } from '../../state/workspace/pty';
import type { PtyConnect, PtyState } from '../../state/workspace/pty';
import { t as ui } from '../../i18n';
import './terminal-pty.css';


function stateText(state: TerminalState): string {
  if (state.reconnecting) return ui('terminal.reconnecting');
  if (state.dead) return ui('status.disconnected');
  return state.running ? ui('status.running') : ui('status.idle');
}

function ptyStateText(state: PtyState): string {
  switch (state.status) {
    case 'connecting':
      return ui('terminal.pty.connecting');
    case 'ready':
      return ui('status.running');
    case 'exited':
      return ui('terminal.pty.exited', { v1: String(state.exitCode ?? -1) });
    case 'dead':
      return ui('terminal.pty.unavailable');
    default:
      return ui('status.idle');
  }
}


export type {
  TerminalLink,
  TerminalConnect,
  TerminalState,
  TerminalRow,
} from '../../state/workspace/terminal';

export interface TerminalPanelProps {
  sessionId: string;
  /** Injected in tests; production uses `defaultConnect`. */
  connect?: TerminalConnect;
  /** Injected in tests; production uses the `/pty` socket. */
  ptyConnect?: PtyConnect;
  /**
   * The shared per-session terminal. When App passes it, the full tab and the
   * compact dock read one socket. When absent (a test or an embedded host), this
   * panel creates and owns one itself.
   */
  store?: TerminalStore;
}

/**
 * A panel without a shared store still works: it starts its own terminal and
 * stops it on unmount, exactly the old self-contained drawer. A panel with a
 * shared store only asks it to start; App owns `stop()`.
 */
function useStore(
  shared: TerminalStore | undefined,
  sessionId: string,
  connect: TerminalConnect | undefined,
): TerminalStore {
  const own = useMemo(
    () => (shared === undefined ? new TerminalStore({ sessionId, ...(connect === undefined ? {} : { connect }) }) : null),
    [shared, sessionId, connect],
  );
  const store = shared ?? own;
  if (store === null) throw new Error('terminal store missing');

  useEffect(() => {
    store.start();
    return () => {
      if (shared === undefined) store.stop();
    };
  }, [store, shared]);

  return store;
}

function scrollToTail(node: HTMLDivElement | null, stick: MutableRefObject<boolean>): void {
  if (node === null || !stick.current) return;
  node.scrollTop = node.scrollHeight;
}

/** Map one keyboard event to bytes a shell expects, or null to let the textarea handle it. */
function ptyKeyBytes(event: ReactKeyboardEvent<HTMLTextAreaElement>): string | null {
  if (event.nativeEvent.isComposing || event.keyCode === 229) return null;
  if (!event.altKey && (event.ctrlKey || event.metaKey)) {
    const key = event.key.toLowerCase();
    if (key === 'v') return null;
    if (key === 'c') {
      if (event.shiftKey) return null;
      if (typeof window !== 'undefined' && (window.getSelection()?.toString() ?? '') !== '') return null;
      return '\x03';
    }
    switch (key) {
      case 'd':
        return '\x04';
      case 'l':
        return '\x0c';
      case 'z':
        return '\x1a';
      case 'a':
        return '\x01';
      case 'e':
        return '\x05';
      case 'u':
        return '\x15';
      case 'k':
        return '\x0b';
      case 'w':
        return '\x17';
      default:
        return null;
    }
  }
  switch (event.key) {
    case 'Enter':
      return '\r';
    case 'Backspace':
      return '\x7f';
    case 'Tab':
      return '\t';
    case 'Escape':
      return '\x1b';
    case 'ArrowUp':
      return '\x1b[A';
    case 'ArrowDown':
      return '\x1b[B';
    case 'ArrowRight':
      return '\x1b[C';
    case 'ArrowLeft':
      return '\x1b[D';
    case 'Home':
      return '\x1b[H';
    case 'End':
      return '\x1b[F';
    case 'Delete':
      return '\x1b[3~';
    case 'PageUp':
      return '\x1b[5~';
    case 'PageDown':
      return '\x1b[6~';
    default:
      return null;
  }
}

function PtyScreen({ store }: { store: PtyStore }) {
  const state = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  const screenRef = useRef<HTMLDivElement | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const stickRef = useRef(true);
  const composingRef = useRef(false);

  useEffect(() => {
    store.start();
  }, [store]);

  useEffect(() => {
    scrollToTail(screenRef.current, stickRef);
  }, [state.lines, state.cursorRow, state.cursorCol]);

  useEffect(() => {
    if (state.status === 'ready') inputRef.current?.focus();
  }, [state.status]);

  // The pseudoconsole gets the panel's real character grid when the browser
  // can measure it; jsdom returns a zero rect and skips this path.
  useEffect(() => {
    const node = bodyRef.current;
    if (node === null || typeof ResizeObserver === 'undefined') return;
    const update = (): void => {
      const rect = node.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      const cols = Math.floor((rect.width - 20) / 7.8);
      const rows = Math.floor((rect.height - 16) / 18);
      store.resize(cols, rows);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(node);
    return () => {
      observer.disconnect();
    };
  }, [store]);

  // The parent owns the store's lifetime: leaving the interactive tab keeps the
  // shell alive so switching back resumes the same transcript.

  function focusInput(): void {
    inputRef.current?.focus();
  }

  function onScreenScroll(): void {
    const node = screenRef.current;
    if (node === null) return;
    stickRef.current = node.scrollHeight - node.scrollTop - node.clientHeight < 24;
  }

  function sendAndClear(field: HTMLTextAreaElement): void {
    const text = field.value;
    if (text !== '') {
      store.sendInput(text);
      field.value = '';
    }
  }

  function onKeyDown(event: ReactKeyboardEvent<HTMLTextAreaElement>): void {
    const bytes = ptyKeyBytes(event);
    if (bytes === null) return;
    event.preventDefault();
    store.sendInput(bytes);
    stickRef.current = true;
  }

  const hasOutput = state.lines.length > 1 || (state.lines[0] ?? '') !== '';

  return (
    <div className="wb-pty" ref={bodyRef}>
      <div
        className="wb-pty-screen"
        ref={screenRef}
        onScroll={onScreenScroll}
        onMouseDown={focusInput}
        role="log"
        aria-label={ui('terminal.pty.screen')}
        data-testid="pty-screen"
      >
        {state.lines.map((line, index) => {
          const cursorHere =
            state.status === 'ready' &&
            state.cursorVisible &&
            index === state.cursorRow;
          if (!cursorHere) {
            return (
              <div key={index} className="wb-pty-line">
                {line === '' ? '\u00a0' : line}
              </div>
            );
          }
          const col = Math.min(state.cursorCol, line.length);
          const before = line.slice(0, col);
          const after = line.slice(col);
          return (
            <div key={index} className="wb-pty-line">
              {before}
              <span className="wb-pty-cursor" data-testid="pty-cursor">
                {after[0] ?? ' '}
              </span>
              {after.slice(1)}
            </div>
          );
        })}
        {!hasOutput && state.status !== 'exited' ? (
          <p className={state.status === 'dead' ? 'wb-term-hint is-dead' : 'wb-term-hint'}>
            {state.status === 'dead'
              ? state.notice ?? ui('terminal.pty.unavailableHint')
              : state.status === 'ready'
                ? ui('terminal.pty.readyHint')
                : ui('terminal.pty.connectingHint')}
          </p>
        ) : null}
      </div>
      {state.notice !== null && !(state.status === 'dead' && !hasOutput) ? (
        <p className="wb-term-notice" role="alert">
          {state.notice}
        </p>
      ) : null}
      <div className="wb-pty-inputrow">
        <span className="wb-term-prompt" aria-hidden="true">
          ›
        </span>
        <textarea
          ref={inputRef}
          className="wb-pty-input"
          rows={1}
          wrap="off"
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          autoCorrect="off"
          aria-label={ui('terminal.pty.input')}
          data-testid="pty-input"
          disabled={state.status !== 'ready'}
          placeholder={
            state.status === 'ready'
              ? ui('terminal.pty.placeholder')
              : ptyStateText(state)
          }
          onKeyDown={onKeyDown}
          onCompositionStart={() => {
            composingRef.current = true;
          }}
          onCompositionEnd={(event) => {
            composingRef.current = false;
            sendAndClear(event.currentTarget);
          }}
          onInput={(event) => {
            if (composingRef.current) return;
            sendAndClear(event.currentTarget);
          }}
        />
      </div>
    </div>
  );
}

export function TerminalPanel({ sessionId, connect, ptyConnect, store: shared }: TerminalPanelProps) {
  const store = useStore(shared, sessionId, connect);
  const state = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  const [draft, setDraft] = useState('');
  const [mode, setMode] = useState<'command' | 'pty'>('command');
  const ptyStore = useMemo(
    () => new PtyStore({ sessionId, ...(ptyConnect === undefined ? {} : { connect: ptyConnect }) }),
    [sessionId, ptyConnect],
  );
  const pty = useSyncExternalStore(ptyStore.subscribe, ptyStore.getSnapshot, ptyStore.getSnapshot);
  const logRef = useRef<HTMLDivElement | null>(null);
  /** True while the output is scrolled to the bottom; false once the reader leaves. */
  const stickRef = useRef(true);

  useEffect(
    () => () => {
      ptyStore.stop();
    },
    [ptyStore],
  );

  useEffect(() => {
    if (mode === 'pty') ptyStore.start();
  }, [mode, ptyStore]);

  // Follow the tail, but never fight the reader: once they scroll up, new output
  // stops pulling them back down until they return to the bottom.
  useEffect(() => {
    scrollToTail(logRef.current, stickRef);
  }, [state.rows, mode]);

  const sendRun = useCallback(
    (command: string): boolean => {
      const accepted = store.run(command);
      if (accepted) {
        stickRef.current = true;
        setDraft('');
      }
      return accepted;
    },
    [store],
  );

  function onLogScroll(): void {
    const node = logRef.current;
    if (node === null) return;
    // A few pixels of slack: a fractional layout leaves scrollTop just short of
    // the mathematical bottom.
    stickRef.current = node.scrollHeight - node.scrollTop - node.clientHeight < 24;
  }

  function submit(event?: FormEvent<HTMLFormElement>): void {
    if (event !== undefined) event.preventDefault();
    if (state.running || state.dead) return;
    sendRun(draft);
  }

  function onInputKeyDown(event: ReactKeyboardEvent<HTMLInputElement>): void {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    submit();
  }

  function clearLog(): void {
    store.clear();
    stickRef.current = true;
  }

  function switchMode(next: 'command' | 'pty'): void {
    setMode(next);
    if (next === 'pty') {
      ptyStore.start();
    }
  }

  const interactive = mode === 'pty';
  const displayState = interactive
    ? { dead: pty.status === 'dead', label: ptyStateText(pty) }
    : { dead: state.dead, label: stateText(state) };

  return (
    <div
      className={
        'wb-term' +
        (displayState.dead ? ' is-dead' : '') +
        (interactive
          ? pty.lines.length === 0 || (pty.lines.length === 1 && pty.lines[0] === '')
            ? ' is-empty'
            : ''
          : state.rows.length === 0
            ? ' is-empty'
            : '') +
        (interactive ? ' is-pty' : '')
      }
      data-testid="terminal-panel"
    >
      <div className="wb-term-head">
        <span className="wb-term-title">{ui('ui.7f55a26d7d')}</span>
        <div className="wb-term-modes" role="group" aria-label={ui('terminal.pty.mode')}>
          <button
            type="button"
            className={'wb-term-mode' + (interactive ? '' : ' is-on')}
            aria-pressed={!interactive}
            data-testid="terminal-mode-command"
            onClick={() => switchMode('command')}
          >
            {ui('terminal.pty.commandMode')}
          </button>
          <button
            type="button"
            className={'wb-term-mode' + (interactive ? ' is-on' : '')}
            aria-pressed={interactive}
            data-testid="terminal-mode-pty"
            onClick={() => switchMode('pty')}
          >
            {ui('terminal.pty.interactiveMode')}
          </button>
        </div>
        <span className={displayState.dead ? 'wb-term-state is-dead' : 'wb-term-state'} data-testid="terminal-state">
          {displayState.label}
        </span>
        {interactive ? (
          <div className="wb-term-actions">
            <button type="button" className="button button-ghost" onClick={() => ptyStore.clearScreen()}>
              {ui('ui.e8db7ce0cc')}
            </button>
            {pty.status === 'ready' || pty.status === 'connecting' ? (
              <button type="button" className="button button-ghost" onClick={() => ptyStore.kill()}>
                {ui('terminal.pty.stop')}
              </button>
            ) : (
              <button
                type="button"
                className="button button-ghost wb-term-reconnect"
                onClick={() => ptyStore.restart()}
              >
                {ui('terminal.pty.restart')}
              </button>
            )}
          </div>
        ) : state.dead || state.rows.length > 0 ? (
          <div className="wb-term-actions">
            {state.rows.length > 0 ? (
              <button type="button" className="button button-ghost" onClick={clearLog}>{ui('ui.e8db7ce0cc')}</button>
            ) : null}
            {state.dead ? (
              <button
                type="button"
                className="button button-ghost wb-term-reconnect"
                onClick={() => {
                  store.reconnect();
                }}
                disabled={state.reconnecting}
              >{state.reconnecting ? ui('terminal.reconnecting') : ui('terminal.reconnect')}</button>
            ) : (
              <button
                type="button"
                className="button button-ghost"
                onClick={() => {
                  store.cancel();
                }}
                disabled={!state.running}
              >{ui('ui.44e681a374')}</button>
            )}
          </div>
        ) : null}
      </div>
      {interactive ? (
        <PtyScreen store={ptyStore} />
      ) : (
        <>
          <div className="wb-term-log" ref={logRef} onScroll={onLogScroll} role="log" aria-label={ui('ui.2fb4bf22ac')}>
            {state.rows.map((row) => (
              <div key={row.id} className={`wb-term-line wb-term-${row.kind}`}>
                {row.text === '' ? '\u00a0' : row.text}
              </div>
            ))}
            {state.rows.length === 0 ? (
              <p className={state.dead ? 'wb-term-hint is-dead' : 'wb-term-hint'}>
                {state.dead ? state.notice ?? ui('dyn.3540daf5f3') : ui('ui.09e6c999d6')}
              </p>
            ) : null}
          </div>
          {state.notice !== null && !(state.dead && state.rows.length === 0) ? (
            <p className="wb-term-notice" role="alert">
              {state.notice}
            </p>
          ) : null}
          <form className="wb-term-form" onSubmit={submit}>
            <span className="wb-term-prompt" aria-hidden="true">
              $
            </span>
            <input
              className="wb-term-input"
              value={draft}
              disabled={state.running || state.dead}
              aria-label={ui('ui.cf0b5df0dd')}
              placeholder={
                state.reconnecting
                  ? ui('terminal.reconnecting')
                  : state.dead
                    ? ui("dyn.3540daf5f3")
                    : state.running
                      ? ui("dyn.6adb046768")
                      : ui("dyn.1fb8d3aa07")
              }
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => {
                setDraft(event.target.value);
              }}
              onKeyDown={onInputKeyDown}
            />
            <button type="submit" className="button button-ghost" disabled={state.running || state.dead}>{ui('ui.0c3acd446f')}</button>
          </form>
        </>
      )}
    </div>
  );
}

/**
 * The compact terminal under a diff. Same store, same command line; it drops the
 * full drawer's chrome and keeps only the tail so a 212px drawer still reads.
 * App owns the store, so switching between this and the terminal tab resumes the
 * same log instead of starting a second socket.
 */
export function TerminalDock({ store }: { store: TerminalStore }) {
  const state = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  const [draft, setDraft] = useState('');
  const logRef = useRef<HTMLDivElement | null>(null);
  const stickRef = useRef(true);

  useEffect(() => {
    store.start();
  }, [store]);

  useEffect(() => {
    scrollToTail(logRef.current, stickRef);
  }, [state.rows]);

  const rows = state.rows.length > 200 ? state.rows.slice(state.rows.length - 200) : state.rows;

  function onLogScroll(): void {
    const node = logRef.current;
    if (node === null) return;
    stickRef.current = node.scrollHeight - node.scrollTop - node.clientHeight < 24;
  }

  function submit(event?: FormEvent<HTMLFormElement>): void {
    if (event !== undefined) event.preventDefault();
    if (state.running || state.dead) return;
    if (store.run(draft)) {
      stickRef.current = true;
      setDraft('');
    }
  }

  function onInputKeyDown(event: ReactKeyboardEvent<HTMLInputElement>): void {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    submit();
  }

  return (
    <section className={'wb-term wb-term-dock' + (state.dead ? ' is-dead' : '') + (state.rows.length === 0 ? ' is-empty' : '')} aria-label={ui('ui.7f55a26d7d')}>
      <div className="wb-term-head">
        <span className="wb-term-title">{ui('ui.7f55a26d7d')}</span>
        <span className={state.dead ? 'wb-term-state is-dead' : 'wb-term-state'}>{stateText(state)}</span>
        {state.dead || state.rows.length > 0 ? (
          <div className="wb-term-actions">
            {state.rows.length > 0 ? (
              <button
                type="button"
                className="button button-ghost"
                onClick={() => {
                  store.clear();
                  stickRef.current = true;
                }}
              >{ui('ui.e8db7ce0cc')}</button>
            ) : null}
            {state.dead ? (
              <button
                type="button"
                className="button button-ghost wb-term-reconnect"
                onClick={() => {
                  store.reconnect();
                }}
                disabled={state.reconnecting}
              >{state.reconnecting ? ui('terminal.reconnecting') : ui('terminal.reconnect')}</button>
            ) : (
              <button
                type="button"
                className="button button-ghost"
                onClick={() => {
                  store.cancel();
                }}
                disabled={!state.running}
              >{ui('ui.44e681a374')}</button>
            )}
          </div>
        ) : null}
      </div>
      <div className="wb-term-log" ref={logRef} onScroll={onLogScroll} role="log" aria-label={ui('ui.2fb4bf22ac')}>
        {rows.map((row) => (
          <div key={row.id} className={`wb-term-line wb-term-${row.kind}`}>
            {row.text === '' ? '\u00a0' : row.text}
          </div>
        ))}
        {rows.length === 0 ? (
          <p className={state.dead ? 'wb-term-hint is-dead' : 'wb-term-hint'}>
            {state.dead ? state.notice ?? ui('dyn.3540daf5f3') : ui('ui.540bbaf832')}
          </p>
        ) : null}
      </div>
      {state.notice !== null && !(state.dead && rows.length === 0) ? (
        <p className="wb-term-notice" role="alert">
          {state.notice}
        </p>
      ) : null}
      <form className="wb-term-form" onSubmit={submit}>
        <span className="wb-term-prompt" aria-hidden="true">
          $
        </span>
        <input
          className="wb-term-input"
          value={draft}
          disabled={state.running || state.dead}
          aria-label={ui('ui.cf0b5df0dd')}
          placeholder={
            state.reconnecting
              ? ui('terminal.reconnecting')
              : state.dead
                ? ui("dyn.3540daf5f3")
                : state.running
                  ? ui("dyn.6adb046768")
                  : ui("dyn.1fb8d3aa07")
          }
          spellCheck={false}
          autoComplete="off"
          onChange={(event) => {
            setDraft(event.target.value);
          }}
          onKeyDown={onInputKeyDown}
        />
        <button type="submit" className="button button-ghost" disabled={state.running || state.dead}>{ui('ui.0c3acd446f')}</button>
      </form>
    </section>
  );
}