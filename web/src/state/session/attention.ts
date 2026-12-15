// Which failed turn the operator has chosen to stop being reminded about.
//
// This is deliberately a browser-local decision, not a log event. A turn that
// ended `error`, `cancelled` or `interrupted` is already closed; "abandon" says
// "I am not going to retry this one", and writing a new event just to record a
// UI preference would rewrite the meaning of the transcript. The log stays the
// log; this file only remembers which closed turn the reader dismissed.
const PREFIX = 'haijiawe.dismissed-turn.';

/** The two methods this store needs, so tests can pass an in-memory object. */
export interface AttentionStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

function defaultStorage(): AttentionStorage | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    // A browser that refuses storage (private mode, disabled cookies) still
    // gets the page; it just cannot remember the dismissal across reloads.
    return null;
  }
}

function keyFor(sessionId: string): string {
  return PREFIX + sessionId;
}

/** The turn dismissed in this browser for this session, if any. */
export function dismissedTurn(
  sessionId: string,
  storage: AttentionStorage | null = defaultStorage(),
): number | null {
  if (storage === null || sessionId === '') return null;
  const raw = storage.getItem(keyFor(sessionId));
  if (raw === null) return null;
  const turn = Number(raw);
  return Number.isSafeInteger(turn) && turn > 0 ? turn : null;
}

/** Stop showing the attention banner for one closed turn in this browser. */
export function dismissTurn(
  sessionId: string,
  turn: number,
  storage: AttentionStorage | null = defaultStorage(),
): void {
  if (storage === null || sessionId === '' || !Number.isSafeInteger(turn) || turn <= 0) return;
  try {
    storage.setItem(keyFor(sessionId), String(turn));
  } catch {
    // A full or read-only storage must not break the transcript.
  }
}

/** Undo a dismissal, used when tests or a future "show again" control needs it. */
export function clearDismissedTurn(
  sessionId: string,
  storage: AttentionStorage | null = defaultStorage(),
): void {
  if (storage === null || sessionId === '') return;
  try {
    storage.removeItem(keyFor(sessionId));
  } catch {
    // Ignoring this is the same decision as above: cleanup is not a blocker.
  }
}
