// Choosing a workspace folder through the process that owns the desktop.
//
//   POST /api/workspaces/pick        {start}  -> {id, state: "waiting"}
//   GET  /api/workspaces/pick/{id}           -> {id, state, path, message}
//
// A browser cannot answer this on its own: `showDirectoryPicker()` returns a
// handle whose `name` is one component, and `webkitdirectory` returns entries
// whose `webkitRelativePath` is relative. The web app therefore asks the
// server, which runs on the same machine, to open the platform's own chooser.
//
// The dialog blocks until a person answers, so the route does not: the POST
// answers with an id and the GET is polled until the state is final. That is
// why this module — not the component — owns the polling loop: a page that
// re-renders must not start a second chooser, and the loop is one promise
// whose lifetime the caller can see.
//
// States are the server's four words and are not translated here:
//
//   waiting    the dialog is still on screen
//   done       `path` is the chosen folder, absolute
//   cancelled  the person closed the dialog; not an error
//   failed     `message` says why (no display, bad path, dialog timeout)

import { HaijiaweClient, captureToken } from '../core/client';

export type WorkspacePickState = 'waiting' | 'done' | 'cancelled' | 'failed';

export interface WorkspacePickStart {
  id: string;
  state: WorkspacePickState;
}

export interface WorkspacePickStatus {
  id: string;
  state: WorkspacePickState;
  /** Absolute folder. Empty unless `state` is `done`. */
  path: string;
  message: string;
}

/** The two calls the polling loop needs, so a test can stand in for both. */
export interface PickTransport {
  beginWorkspacePick(start: string): Promise<WorkspacePickStart>;
  workspacePickStatus(id: string): Promise<WorkspacePickStatus>;
}

let fallback: HaijiaweClient | null = null;

function http(): PickTransport {
  fallback ??= new HaijiaweClient({ token: captureToken() });
  return fallback;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function state(value: unknown): WorkspacePickState {
  if (value === 'waiting' || value === 'done' || value === 'cancelled' || value === 'failed') {
    return value;
  }
  // An unknown state is a server this build does not understand. Reading it as
  // `failed` makes the caller say so once and stop, instead of polling forever
  // on a word that will never become final.
  return 'failed';
}

export function parsePickStart(value: unknown): WorkspacePickStart {
  const body = asRecord(value);
  const id = text(body?.id);
  if (id === '') throw new Error('server did not return a folder-pick id');
  return { id, state: state(body?.state) };
}

export function parsePickStatus(value: unknown): WorkspacePickStatus {
  const body = asRecord(value);
  return {
    id: text(body?.id),
    state: state(body?.state),
    path: text(body?.path),
    message: text(body?.message),
  };
}

/** How often and for how long to look. Exported so the test can shrink both. */
export interface PickWait {
  intervalMs: number;
  /** Give up after this long; the server's own dialog timeout is 10 minutes. */
  timeoutMs: number;
}

export const DEFAULT_WAIT: PickWait = { intervalMs: 700, timeoutMs: 11 * 60 * 1000 };

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Start one chooser and wait for its answer.
 *
 * `null` means the person cancelled — the page must keep whatever it had,
 * because a cancel is not a failure and must not be reported as one. A
 * `failed` job rejects with the server's own sentence, which the page shows
 * next to the button so the operator learns why (and can type instead).
 */
export async function pickWorkspaceFolder(
  start: string,
  transport: PickTransport = http(),
  wait: PickWait = DEFAULT_WAIT,
  pause: (ms: number) => Promise<void> = sleep,
): Promise<string | null> {
  const job = await transport.beginWorkspacePick(start.trim());
  const deadline = Date.now() + wait.timeoutMs;
  while (true) {
    const status = await transport.workspacePickStatus(job.id);
    if (status.state === 'done') return status.path;
    if (status.state === 'cancelled') return null;
    if (status.state === 'failed') {
      throw new Error(status.message === '' ? 'the folder chooser failed' : status.message);
    }
    if (Date.now() >= deadline) {
      throw new Error('the folder chooser did not answer in time');
    }
    await pause(wait.intervalMs);
  }
}
