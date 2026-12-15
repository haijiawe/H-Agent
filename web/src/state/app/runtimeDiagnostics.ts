// Local runtime observation for a long-lived workbench.
//
// This is deliberately not a telemetry client: the app has no collector
// endpoint, and pretending to report would be worse than saying nothing. What
// it does keep is a bounded, local record of uncaught errors and the browser
// performance entries that explain a slow surface (long tasks, layout shift,
// largest contentful paint). The settings maintenance section reads it and the
// operator can copy it into a bug report; nothing leaves the machine.

export type RuntimeIncidentKind = 'error' | 'rejection';

export interface RuntimeIncident {
  at: number;
  kind: RuntimeIncidentKind;
  message: string;
  source: string;
}

export interface RuntimeMetrics {
  since: number;
  longTasks: number;
  longestTaskMs: number;
  layoutShift: number;
  largestContentfulPaintMs: number | null;
  navigationMs: number | null;
}

export interface RuntimeDiagnostics {
  incidents: readonly RuntimeIncident[];
  metrics: RuntimeMetrics;
}

const STORAGE_KEY = 'haijiawe.runtime.v1';
const MAX_INCIDENTS = 20;

function emptyMetrics(): RuntimeMetrics {
  return {
    since: Date.now(),
    longTasks: 0,
    longestTaskMs: 0,
    layoutShift: 0,
    largestContentfulPaintMs: null,
    navigationMs: null,
  };
}

function readStoredIncidents(): RuntimeIncident[] {
  if (typeof window === 'undefined') return [];
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (raw === null) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((entry): entry is RuntimeIncident => {
      if (entry === null || typeof entry !== 'object') return false;
      const value = entry as Record<string, unknown>;
      return (
        typeof value.at === 'number' &&
        (value.kind === 'error' || value.kind === 'rejection') &&
        typeof value.message === 'string' &&
        typeof value.source === 'string'
      );
    }).slice(-MAX_INCIDENTS);
  } catch {
    return [];
  }
}

let incidents: RuntimeIncident[] = readStoredIncidents();
let metrics: RuntimeMetrics = emptyMetrics();
let installed = false;
const listeners = new Set<() => void>();

function notify(): void {
  for (const listener of [...listeners]) listener();
}

function persist(): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(incidents));
  } catch {
    // A full or blocked storage area must not turn an error report into another
    // error; the in-memory copy still renders for this tab.
  }
}

function record(kind: RuntimeIncidentKind, message: string, source: string): void {
  const text = message.trim();
  if (text === '') return;
  incidents = [...incidents, { at: Date.now(), kind, message: text, source }].slice(-MAX_INCIDENTS);
  persist();
  notify();
}

function observe(type: string, callback: (entry: PerformanceEntry) => void): void {
  if (typeof PerformanceObserver === 'undefined') return;
  try {
    const observer = new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) callback(entry);
    });
    observer.observe({ type, buffered: true });
  } catch {
    // Chromium exposes longtask; Safari does not. A missing metric is a blank
    // row, not a broken settings page.
  }
}

/** Install once from main.tsx; calling twice is a no-op. */
export function installRuntimeDiagnostics(): void {
  if (installed || typeof window === 'undefined') return;
  installed = true;

  window.addEventListener('error', (event) => {
    const error = event.error;
    const message = error instanceof Error ? error.message : event.message;
    const where = typeof event.filename === 'string' && event.filename !== ''
      ? `${event.filename}:${String(event.lineno)}:${String(event.colno)}`
      : 'window';
    record('error', message, where);
  });

  window.addEventListener('unhandledrejection', (event) => {
    const reason = event.reason;
    record(
      'rejection',
      reason instanceof Error ? reason.message : String(reason),
      'unhandledrejection',
    );
  });

  const navigation = typeof performance !== 'undefined'
    ? performance.getEntriesByType('navigation')[0]
    : undefined;
  if (navigation !== undefined) {
    metrics = { ...metrics, navigationMs: Math.round(navigation.duration) };
  }

  observe('longtask', (entry) => {
    metrics = {
      ...metrics,
      longTasks: metrics.longTasks + 1,
      longestTaskMs: Math.max(metrics.longestTaskMs, Math.round(entry.duration)),
    };
    notify();
  });
  observe('layout-shift', (entry) => {
    const shift = entry as PerformanceEntry & { value?: number; hadRecentInput?: boolean };
    if (shift.hadRecentInput === true) return;
    metrics = { ...metrics, layoutShift: metrics.layoutShift + (shift.value ?? 0) };
    notify();
  });
  observe('largest-contentful-paint', (entry) => {
    metrics = { ...metrics, largestContentfulPaintMs: Math.round(entry.startTime) };
    notify();
  });
}

export function readRuntimeDiagnostics(): RuntimeDiagnostics {
  return { incidents, metrics };
}

export function subscribeRuntimeDiagnostics(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function clearRuntimeDiagnostics(): void {
  incidents = [];
  metrics = emptyMetrics();
  persist();
  notify();
}
