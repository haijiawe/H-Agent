// Pinned sessions are a view preference, not session data: the log never learns
// about them, and a browser that clears storage simply loses the pins. That is
// deliberate — pinning must not become a second, hidden source of truth about
// which work matters.
const KEY = 'haijiawe.nav.pins.v1';

export function loadPins(storage: Pick<Storage, 'getItem'> | undefined = storageOrUndefined()): Set<string> {
  if (storage === undefined) return new Set();
  try {
    const raw = storage.getItem(KEY);
    if (raw === null || raw === '') return new Set();
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((value): value is string => typeof value === 'string' && value !== ''));
  } catch {
    // A malformed preference is not an error worth a banner: drop it and move on.
    return new Set();
  }
}

export function savePins(ids: ReadonlySet<string>): void {
  const storage = storageOrUndefined();
  if (storage === undefined) return;
  try {
    storage.setItem(KEY, JSON.stringify([...ids]));
  } catch {
    // Quota or a privacy mode that denies storage: the in-memory set still works.
  }
}

function storageOrUndefined(): Storage | undefined {
  if (typeof window === 'undefined') return undefined;
  try {
    return window.localStorage;
  } catch {
    return undefined;
  }
}
