// Decoders for the read-only desktop preview routes.
//
// The server is the only side that touches the screen. These parsers keep the
// page honest when an older server answers 404/501 or a field is missing:
// absent numbers become 0, an unknown action degrades to "move", and the
// overlay simply draws nothing rather than crashing the dock.

export type DesktopPointerAction = 'move' | 'click' | 'drag' | 'scroll';
export type DesktopButton = 'left' | 'right' | 'middle';

export interface DesktopPointer {
  x: number;
  y: number;
  action: DesktopPointerAction;
  atMs: number;
}

export interface DesktopDrag {
  fromX: number;
  fromY: number;
  toX: number;
  toY: number;
  button: DesktopButton;
  /** 0..1 along the path from press to release. */
  progress: number;
  active: boolean;
  startedMs: number;
  updatedMs: number;
}

export interface DesktopMonitor {
  index: number;
  primary: boolean;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface DesktopState {
  width: number;
  height: number;
  monitors: DesktopMonitor[];
  pointer: DesktopPointer | null;
  drag: DesktopDrag | null;
}

const EMPTY_STATE: DesktopState = {
  width: 0,
  height: 0,
  monitors: [],
  pointer: null,
  drag: null,
};

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : null;
}

function finiteNumber(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function nonNegative(value: unknown): number {
  const number = finiteNumber(value);
  return number !== null && number >= 0 ? number : 0;
}

function pointerAction(value: unknown): DesktopPointerAction {
  return value === 'click' || value === 'drag' || value === 'scroll' ? value : 'move';
}

function button(value: unknown): DesktopButton {
  return value === 'right' || value === 'middle' ? value : 'left';
}

function parsePointer(value: unknown): DesktopPointer | null {
  const raw = record(value);
  if (raw === null) return null;
  const x = finiteNumber(raw['x']);
  const y = finiteNumber(raw['y']);
  if (x === null || y === null) return null;
  return {
    x,
    y,
    action: pointerAction(raw['action']),
    atMs: nonNegative(raw['atMs']),
  };
}

function parseDrag(value: unknown): DesktopDrag | null {
  const raw = record(value);
  if (raw === null) return null;
  const fromX = finiteNumber(raw['fromX']);
  const fromY = finiteNumber(raw['fromY']);
  const toX = finiteNumber(raw['toX']);
  const toY = finiteNumber(raw['toY']);
  if (fromX === null || fromY === null || toX === null || toY === null) return null;
  const progress = finiteNumber(raw['progress']);
  return {
    fromX,
    fromY,
    toX,
    toY,
    button: button(raw['button']),
    progress: progress === null ? 0 : Math.min(1, Math.max(0, progress)),
    active: raw['active'] === true,
    startedMs: nonNegative(raw['startedMs']),
    updatedMs: nonNegative(raw['updatedMs']),
  };
}

function parseMonitor(value: unknown): DesktopMonitor | null {
  const raw = record(value);
  if (raw === null) return null;
  const index = finiteNumber(raw['index']);
  const width = finiteNumber(raw['width']);
  const height = finiteNumber(raw['height']);
  if (index === null || !Number.isInteger(index) || index < 0) return null;
  if (width === null || height === null || width < 0 || height < 0) return null;
  return {
    index,
    primary: raw['primary'] === true,
    x: finiteNumber(raw['x']) ?? 0,
    y: finiteNumber(raw['y']) ?? 0,
    width,
    height,
  };
}

function parseMonitors(value: unknown): DesktopMonitor[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<number>();
  const monitors: DesktopMonitor[] = [];
  for (const entry of value) {
    const monitor = parseMonitor(entry);
    if (monitor === null || seen.has(monitor.index)) continue;
    seen.add(monitor.index);
    monitors.push(monitor);
  }
  return monitors;
}

/** Parse `GET /api/desktop/state`; malformed input yields an empty state. */
export function parseDesktopState(value: unknown): DesktopState {
  const raw = record(value);
  if (raw === null) return EMPTY_STATE;
  return {
    width: nonNegative(raw['width']),
    height: nonNegative(raw['height']),
    monitors: parseMonitors(raw['monitors']),
    pointer: parsePointer(raw['pointer']),
    drag: parseDrag(raw['drag']),
  };
}