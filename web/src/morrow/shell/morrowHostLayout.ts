// 可停靠工作台的纯布局层（React 宿主壳）。
//
// 这一层刻意不 import React、不碰 DOM，也不认识任何面板内容：它只回答
// 「哪块面板在哪个 dock、当前显示哪一页、下一次拖拽/开关/保存之后布局是什么」。
// MorrowHostShell 只负责把这份状态画出来；以后换到生产 AppFrame，也可以
// 复用同一个状态机。
//
// 固定轨道：左栏会话与中列对话不参与停靠；右栏、底栏和任意多个浮动窗可重排。
// 浮动窗的几何、栏宽、面板顺序与用户保存的布局一起存在同一个 v2 存储键里，
// 旧的 v2 布局（没有 floats / savedLayouts 字段）读入时会自动补齐并迁移。

export type HostDock = 'right' | 'bottom';

/** Where one panel currently lives. `float` is an overlay, `closed` is absent. */
export type HostPlacement = HostDock | 'float' | 'closed';

/** `dock` is the classic rail/tray workbench; `canvas` unlocks every panel as a free window. */
export type HostLayoutMode = 'dock' | 'canvas';

/** Quick half-viewport placements offered from the canvas inspector. */
export type HostFloatSlot = 'left-half' | 'right-half' | 'top-half' | 'bottom-half';

export type HostPanelId =
  | 'files'
  | 'run'
  | 'plan'
  | 'manuscript'
  | 'work'
  | 'trajectory'
  | 'jobs'
  | 'git'
  | 'preview'
  | 'desktop'
  | 'terminal';

export type HostPreset = 'general' | 'coding' | 'focus' | 'review';

export interface HostPanelMeta {
  id: HostPanelId;
  /** i18n key; the shell translates it at render time. */
  labelKey: string;
  glyph: string;
  defaultDock: HostDock;
  /** Pinned panels are not draggable in v1 (files and conversation own state). */
  pinned?: boolean;
}

/**
 * The panel registry is deliberately small: this is the infrastructure surface,
 * not a catalogue of product features. Files, changes, preview and terminal are
 * the workbench; run is the one place that rolls up plan, tools, subagents,
 * delivery, cost and team boards.
 */
export const HOST_PANELS: readonly HostPanelMeta[] = [
  { id: 'files', labelKey: 'morrow.host.files', glyph: '▤', defaultDock: 'right' },
  { id: 'run', labelKey: 'morrow.host.run', glyph: '◉', defaultDock: 'right' },
  { id: 'plan', labelKey: 'morrow.host.planTab', glyph: '☑', defaultDock: 'right' },
  { id: 'manuscript', labelKey: 'morrow.host.manuscript', glyph: '✎', defaultDock: 'right' },
  { id: 'work', labelKey: 'morrow.host.work', glyph: '◎', defaultDock: 'right' },
  { id: 'trajectory', labelKey: 'morrow.host.trajectory', glyph: '⌁', defaultDock: 'right' },
  { id: 'jobs', labelKey: 'morrow.host.jobs', glyph: '⧉', defaultDock: 'right' },
  { id: 'git', labelKey: 'morrow.git.title', glyph: '◆', defaultDock: 'right' },
  { id: 'preview', labelKey: 'morrow.host.preview', glyph: '◫', defaultDock: 'right' },
  { id: 'desktop', labelKey: 'morrow.host.desktop', glyph: '▣', defaultDock: 'right' },
  { id: 'terminal', labelKey: 'morrow.terminal.title', glyph: '❯', defaultDock: 'bottom' },
];

export const HOST_PANEL_IDS: readonly HostPanelId[] = HOST_PANELS.map((panel) => panel.id);

const PANEL_BY_ID = new Map<HostPanelId, HostPanelMeta>(HOST_PANELS.map((panel) => [panel.id, panel]));

export function hostPanelMeta(id: HostPanelId): HostPanelMeta {
  const meta = PANEL_BY_ID.get(id);
  if (meta === undefined) throw new Error(`unknown host panel: ${id}`);
  return meta;
}

export interface HostSizes {
  left: number;
  right: number;
  bottom: number;
}

export interface HostFloatRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** One independently movable/resizable window. Higher `z` renders on top. */
export interface HostFloatWindow extends HostFloatRect {
  id: HostPanelId;
  z: number;
  /** Collapsed to the canvas tray; the saved rect is restored when re-opened. */
  minimized?: boolean;
  /** Fills the workspace; x/y/width/height remain the restore rect. */
  maximized?: boolean;
  /** Interactive drag/resize is ignored while locked. */
  locked?: boolean;
}

export interface HostLayoutSnapshot {
  right: HostPanelId[];
  bottom: HostPanelId[];
  activeRight: HostPanelId | null;
  activeBottom: HostPanelId | null;
  rightOpen: boolean;
  bottomOpen: boolean;
  floats: HostFloatWindow[];
  sizes: HostSizes;
  /** Dock workbench or unrestricted free canvas. Missing in old snapshots = dock. */
  mode: HostLayoutMode;
  /** Magnetic snapping to viewport / other window edges and centers. */
  snapEdges: boolean;
  /** Optional grid snap in px; 0 disables grid snapping. */
  gridSize: number;
}

/** A user-authored full layout (dock tabs, order, open state, floats and sizes). */
export interface HostSavedLayout {
  id: string;
  name: string;
  snapshot: HostLayoutSnapshot;
}

export interface HostLayoutState extends HostLayoutSnapshot {
  /** Topmost floating panel id, kept as a convenience/compatibility view of `floats`. */
  floating: HostPanelId | null;
  preset: HostPreset | 'custom';
  savedLayouts: HostSavedLayout[];
}

export interface HostViewport {
  width: number;
  height: number;
}

/**
 * 宿主暴露给页面脚本/agent 的命令面。它只调用纯布局函数，不碰 DOM；
 * 以后换成 command bus 时，这组方法名可以原样保留。
 */
export interface WorkspaceHostApi {
  getState(): HostLayoutState;
  panels(): readonly HostPanelMeta[];
  applyPreset(preset: HostPreset): void;
  openPanel(id: HostPanelId, dock?: HostDock): void;
  closePanel(id: HostPanelId): void;
  movePanel(id: HostPanelId, dock: HostDock, before?: HostPanelId | null): void;
  floatPanel(id: HostPanelId, rect?: Partial<HostFloatRect>): void;
  setPanelPlacement(id: HostPanelId, placement: HostPlacement): void;
  setSizes(sizes: Partial<HostSizes>): void;
  enterCanvas(): void;
  exitCanvas(): void;
  autoTile(): void;
  moveFloat(id: HostPanelId, rect: Partial<HostFloatRect>): void;
  resizeFloat(id: HostPanelId, size: Partial<Pick<HostFloatRect, 'width' | 'height'>>): void;
  moveFloatSnapped(id: HostPanelId, rect: Partial<HostFloatRect>): void;
  resizeFloatSnapped(id: HostPanelId, rect: Partial<HostFloatRect>): void;
  focusFloat(id: HostPanelId): void;
  minimizeFloat(id: HostPanelId): void;
  restoreFloat(id: HostPanelId): void;
  toggleFloatMaximized(id: HostPanelId): void;
  toggleFloatLocked(id: HostPanelId): void;
  placeFloatSlot(id: HostPanelId, slot: HostFloatSlot): void;
  sendFloatToBack(id: HostPanelId): void;
  setSnap(gridSize: number, snapEdges: boolean): void;
  saveLayout(name: string): string;
  applySavedLayout(id: string): boolean;
  renameSavedLayout(id: string, name: string): boolean;
  deleteSavedLayout(id: string): boolean;
  exportLayout(): string;
  importLayout(raw: string): boolean;
  reset(): void;
}

export const HOST_STORAGE_KEY = 'h-agent.morrow.host.v2';
// v2 is kept so existing custom layouts survive. Normalization maps the retired
// team / presents tabs into 'run' and drops search / checkpoints.
const HOST_STORAGE_VERSION = 2;

export const HOST_SIZE_LIMITS = {
  left: { min: 220, max: 340 },
  right: { min: 300, max: 600 },
  bottom: { min: 150, max: 360 },
} as const;

export const HOST_DEFAULT_SIZES: HostSizes = { left: 264, right: 420, bottom: 190 };

export const HOST_FLOAT_LIMITS = {
  minWidth: 320,
  minHeight: 220,
  maxWidth: 1200,
  maxHeight: 960,
  cascadeX: 28,
  cascadeY: 24,
} as const;

export const HOST_DEFAULT_FLOAT_RECT: HostFloatRect = { x: 420, y: 120, width: 520, height: 400 };

export const HOST_DEFAULT_SNAP = { edges: true, gridSize: 0 } as const;
export const HOST_GRID_MAX = 64;

/** The four-panel starting canvas when entering it from an empty Focus layout. */
export const HOST_CANVAS_DEFAULT_PANELS: readonly HostPanelId[] = ['run', 'plan', 'files', 'terminal'];

export const HOST_CANVAS_MARGIN = 10;
export const HOST_CANVAS_GAP = 10;

export const HOST_PRESETS: Record<HostPreset, {
  right: readonly HostPanelId[];
  bottom: readonly HostPanelId[];
  activeRight: HostPanelId | null;
  activeBottom: HostPanelId | null;
}> = {
  // 协作台默认：左栏会话 + 中列对话 + 右栏详情。右栏以「运行」为首屏，
  // 打开就能看到计划、工具、子代理、交付和团队，而不是空着一张画布。
  general: {
    right: ['files', 'terminal', 'plan', 'run', 'manuscript', 'preview', 'desktop'],
    bottom: [],
    activeRight: 'run',
    activeBottom: null,
  },
  coding: {
    right: ['files', 'git', 'preview'],
    bottom: ['terminal'],
    activeRight: 'files',
    activeBottom: 'terminal',
  },
  // 对话优先：右栏和底栏都收起，只留中列对话。
  focus: {
    right: [],
    bottom: [],
    activeRight: null,
    activeBottom: null,
  },
  // 审阅：右栏只看改动相关文件，底栏留给终端以外的阅读空间。
  review: {
    right: ['files', 'git', 'preview'],
    bottom: [],
    activeRight: 'git',
    activeBottom: null,
  },
};

export const HOST_PRESET_ORDER: readonly HostPreset[] = ['general', 'coding', 'focus', 'review'];

export const HOST_PRESET_LABEL_KEYS: Record<HostPreset, string> = {
  general: 'morrow.host.general',
  coding: 'morrow.host.coding',
  focus: 'morrow.host.focus',
  review: 'morrow.host.review',
};

export function clampHostSize(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, Math.round(value)));
}

function finiteNumber(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

function clampSizes(sizes: Partial<HostSizes> | undefined): HostSizes {
  return {
    left: clampHostSize(
      finiteNumber(sizes?.left, HOST_DEFAULT_SIZES.left),
      HOST_SIZE_LIMITS.left.min,
      HOST_SIZE_LIMITS.left.max,
    ),
    right: clampHostSize(
      finiteNumber(sizes?.right, HOST_DEFAULT_SIZES.right),
      HOST_SIZE_LIMITS.right.min,
      HOST_SIZE_LIMITS.right.max,
    ),
    bottom: clampHostSize(
      finiteNumber(sizes?.bottom, HOST_DEFAULT_SIZES.bottom),
      HOST_SIZE_LIMITS.bottom.min,
      HOST_SIZE_LIMITS.bottom.max,
    ),
  };
}

/**
 * Clamp a floating rect to the configured limits and, when the shell knows the
 * viewport, keep at least a resizable sliver of the window on screen.
 */
export function clampHostFloatRect(
  rect: Partial<HostFloatRect> | undefined,
  viewport?: HostViewport | null,
): HostFloatRect {
  const hasViewport =
    viewport !== undefined &&
    viewport !== null &&
    Number.isFinite(viewport.width) &&
    Number.isFinite(viewport.height) &&
    viewport.width > 0 &&
    viewport.height > 0;
  const maxWidth = hasViewport
    ? Math.min(
        HOST_FLOAT_LIMITS.maxWidth,
        Math.max(220, Math.round(viewport.width) - 16),
      )
    : HOST_FLOAT_LIMITS.maxWidth;
  const maxHeight = hasViewport
    ? Math.min(
        HOST_FLOAT_LIMITS.maxHeight,
        Math.max(160, Math.round(viewport.height) - 16),
      )
    : HOST_FLOAT_LIMITS.maxHeight;
  const minWidth = Math.min(HOST_FLOAT_LIMITS.minWidth, maxWidth);
  const minHeight = Math.min(HOST_FLOAT_LIMITS.minHeight, maxHeight);
  const width = clampHostSize(finiteNumber(rect?.width, HOST_DEFAULT_FLOAT_RECT.width), minWidth, maxWidth);
  const height = clampHostSize(finiteNumber(rect?.height, HOST_DEFAULT_FLOAT_RECT.height), minHeight, maxHeight);
  const rawX = Math.round(finiteNumber(rect?.x, HOST_DEFAULT_FLOAT_RECT.x));
  const rawY = Math.round(finiteNumber(rect?.y, HOST_DEFAULT_FLOAT_RECT.y));
  const maxX = hasViewport ? Math.max(0, Math.round(viewport.width) - width) : Number.MAX_SAFE_INTEGER;
  const maxY = hasViewport ? Math.max(0, Math.round(viewport.height) - height) : Number.MAX_SAFE_INTEGER;
  return {
    x: Math.min(maxX, Math.max(0, rawX)),
    y: Math.min(maxY, Math.max(0, rawY)),
    width,
    height,
  };
}

export function defaultHostLayout(preset: HostPreset = 'general'): HostLayoutState {
  const chosen = HOST_PRESETS[preset];
  return {
    right: [...chosen.right],
    bottom: [...chosen.bottom],
    activeRight: chosen.activeRight,
    activeBottom: chosen.activeBottom,
    rightOpen: chosen.right.length > 0,
    bottomOpen: chosen.bottom.length > 0,
    floating: null,
    floats: [],
    preset,
    sizes: { ...HOST_DEFAULT_SIZES },
    mode: 'dock',
    snapEdges: HOST_DEFAULT_SNAP.edges,
    gridSize: HOST_DEFAULT_SNAP.gridSize,
    savedLayouts: [],
  };
}

/**
 * The old shell exposed plan, team and delivery as separate dock tabs. They now
 * collapse into one run panel; old saved layouts are migrated instead of being
 * discarded (search and checkpoints have no basic-panel home, so they drop).
 */
const LEGACY_PANEL_IDS: Readonly<Record<string, HostPanelId>> = {
  team: 'run',
  presents: 'run',
};

function migratePanelId(value: unknown): HostPanelId | null {
  if (typeof value !== 'string') return null;
  const legacy = LEGACY_PANEL_IDS[value];
  if (legacy !== undefined) return legacy;
  return (HOST_PANEL_IDS as readonly string[]).includes(value)
    ? (value as HostPanelId)
    : null;
}

function dedupeKnown(ids: readonly unknown[]): HostPanelId[] {
  const out: HostPanelId[] = [];
  for (const value of ids) {
    const id = migratePanelId(value);
    if (id === null || out.includes(id)) continue;
    out.push(id);
  }
  return out;
}

function knownOrNull(value: unknown): HostPanelId | null {
  return migratePanelId(value);
}

function normalizeFloatWindows(raw: unknown, excluded: ReadonlySet<HostPanelId>): HostFloatWindow[] {
  if (!Array.isArray(raw)) return [];
  const out: HostFloatWindow[] = [];
  const seen = new Set<HostPanelId>();
  let fallbackZ = 0;
  for (const item of raw) {
    if (typeof item !== 'object' || item === null) continue;
    const record = item as Record<string, unknown>;
    const id = migratePanelId(record['id']);
    if (id === null || seen.has(id) || excluded.has(id)) continue;
    seen.add(id);
    fallbackZ += 1;
    const rawZ = finiteNumber(record['z'], fallbackZ);
    const z = Math.max(1, Math.round(rawZ));
    const rect = clampHostFloatRect(
      {
        x: finiteNumber(record['x'], HOST_DEFAULT_FLOAT_RECT.x),
        y: finiteNumber(record['y'], HOST_DEFAULT_FLOAT_RECT.y),
        width: finiteNumber(record['width'], HOST_DEFAULT_FLOAT_RECT.width),
        height: finiteNumber(record['height'], HOST_DEFAULT_FLOAT_RECT.height),
      },
      null,
    );
    const window: HostFloatWindow = { id, ...rect, z };
    if (record['minimized'] === true) window.minimized = true;
    if (record['maximized'] === true) window.maximized = true;
    if (record['locked'] === true) window.locked = true;
    out.push(window);
  }
  out.sort((a, b) => a.z - b.z);
  return out.map((window, index) => ({ ...window, z: index + 1 }));
}

function clampGridSize(value: unknown): number {
  return Math.min(HOST_GRID_MAX, Math.max(0, Math.round(finiteNumber(value, 0))));
}

function sanitizeSnapshot(raw: Record<string, unknown>): HostLayoutSnapshot {
  const mode: HostLayoutMode = raw['mode'] === 'canvas' ? 'canvas' : 'dock';
  const right = dedupeKnown(Array.isArray(raw['right']) ? raw['right'] : []);
  const bottom = dedupeKnown(Array.isArray(raw['bottom']) ? raw['bottom'] : []);
  // A panel cannot be in both docks; right wins because it is the older dock.
  for (const id of right) {
    const index = bottom.indexOf(id);
    if (index >= 0) bottom.splice(index, 1);
  }
  const occupied = new Set<HostPanelId>([...right, ...bottom]);
  const floats = normalizeFloatWindows(raw['floats'], mode === 'canvas' ? new Set<HostPanelId>() : occupied);
  // Legacy v2 layouts had a single `floating` field and no `floats` array.
  if (floats.length === 0 && !Array.isArray(raw['floats'])) {
    const legacyFloat = knownOrNull(raw['floating']);
    if (legacyFloat !== null && (mode === 'canvas' || !occupied.has(legacyFloat))) {
      floats.push({ id: legacyFloat, ...clampHostFloatRect(undefined, null), z: 1 });
    }
  }
  if (mode === 'canvas') {
    // Canvas invariant: every visible panel is a free window, never also a dock tab.
    const normalizedRight = right.splice(0, right.length);
    const normalizedBottom = bottom.splice(0, bottom.length);
    const stray = [...normalizedRight, ...normalizedBottom];
    let offset = floats.length;
    for (const id of stray) {
      if (floats.some((window) => window.id === id)) continue;
      offset += 1;
      floats.push({
        id,
        ...clampHostFloatRect({
          ...HOST_DEFAULT_FLOAT_RECT,
          x: HOST_DEFAULT_FLOAT_RECT.x + offset * HOST_FLOAT_LIMITS.cascadeX,
          y: HOST_DEFAULT_FLOAT_RECT.y + offset * HOST_FLOAT_LIMITS.cascadeY,
        }, null),
        z: offset,
      });
    }
    floats.sort((a, b) => a.z - b.z).forEach((window, index) => { window.z = index + 1; });
  }
  const activeRightCandidate = knownOrNull(raw['activeRight']);
  const activeBottomCandidate = knownOrNull(raw['activeBottom']);
  const activeRight =
    activeRightCandidate !== null && right.includes(activeRightCandidate)
      ? activeRightCandidate
      : (right[0] ?? null);
  const activeBottom =
    activeBottomCandidate !== null && bottom.includes(activeBottomCandidate)
      ? activeBottomCandidate
      : (bottom[0] ?? null);
  return {
    right,
    bottom,
    activeRight: mode === 'canvas' ? null : activeRight,
    activeBottom: mode === 'canvas' ? null : activeBottom,
    rightOpen: mode !== 'canvas' && raw['rightOpen'] === true && right.length > 0,
    bottomOpen: mode !== 'canvas' && raw['bottomOpen'] === true && bottom.length > 0,
    floats,
    sizes: clampSizes(
      typeof raw['sizes'] === 'object' && raw['sizes'] !== null
        ? (raw['sizes'] as Partial<HostSizes>)
        : undefined,
    ),
    mode,
    snapEdges: raw['snapEdges'] !== false,
    gridSize: clampGridSize(raw['gridSize']),
  };
}

function normalizeSavedLayouts(raw: unknown): HostSavedLayout[] {
  if (!Array.isArray(raw)) return [];
  const out: HostSavedLayout[] = [];
  const seen = new Set<string>();
  for (const item of raw) {
    if (typeof item !== 'object' || item === null) continue;
    const record = item as Record<string, unknown>;
    const rawId = typeof record['id'] === 'string' ? record['id'].trim() : '';
    const rawName = typeof record['name'] === 'string' ? record['name'].trim() : '';
    const snapshotRaw = record['snapshot'];
    if (rawId === '' || rawName === '' || typeof snapshotRaw !== 'object' || snapshotRaw === null) continue;
    const id = rawId.slice(0, 64);
    if (seen.has(id)) continue;
    seen.add(id);
    out.push({
      id,
      name: rawName.slice(0, 80),
      snapshot: sanitizeSnapshot(snapshotRaw as Record<string, unknown>),
    });
  }
  return out;
}

function snapshotFloatingId(snapshot: Pick<HostLayoutSnapshot, 'floats'>): HostPanelId | null {
  const last = snapshot.floats[snapshot.floats.length - 1];
  return last === undefined ? null : last.id;
}

/**
 * Read a saved layout. Unknown panel ids are dropped rather than rendered as an
 * empty tab; a corrupt shell is worse than a lossy one. Version mismatch and
 * malformed JSON both fall back to the caller's preset.
 */
export function normalizeHostLayout(raw: unknown, fallback: HostPreset = 'general'): HostLayoutState {
  if (typeof raw !== 'object' || raw === null) return defaultHostLayout(fallback);
  const record = raw as Record<string, unknown>;
  if (record['v'] !== HOST_STORAGE_VERSION) return defaultHostLayout(fallback);
  const preset = HOST_PRESET_ORDER.includes(record['preset'] as HostPreset)
    ? (record['preset'] as HostPreset)
    : 'custom';
  const savedLayouts = normalizeSavedLayouts(record['savedLayouts']);
  // 旧版 General 把右栏全部收起来保存过；升级到协作台默认布局后，
  // 这份空布局会让老用户仍看到旧界面，所以在读入时迁移成新的默认右栏。
  if (preset === 'general') {
    return {
      ...defaultHostLayout('general'),
      sizes: clampSizes(
        typeof record['sizes'] === 'object' && record['sizes'] !== null
          ? (record['sizes'] as Partial<HostSizes>)
          : undefined,
      ),
      savedLayouts,
    };
  }
  const snapshot = sanitizeSnapshot(record);
  // v2 的 Coding 布局是在 preview 面板存在之前保存的。补上它，老用户不用
  // 先打开面板菜单才能看到第七个面板；自定义布局不碰，避免把用户主动关掉
  // 的标签又塞回去。
  if (preset === 'coding' && !snapshot.right.includes('preview')) snapshot.right.push('preview');
  return {
    ...snapshot,
    floating: snapshotFloatingId(snapshot),
    preset,
    savedLayouts,
  };
}

export function serializeHostLayout(state: HostLayoutState): string {
  return JSON.stringify({ v: HOST_STORAGE_VERSION, ...state });
}

export function loadHostLayout(
  storage: Pick<Storage, 'getItem'> | null,
  fallback: HostPreset = 'general',
): HostLayoutState {
  if (storage === null) return defaultHostLayout(fallback);
  try {
    const raw = storage.getItem(HOST_STORAGE_KEY);
    if (raw === null || raw === '') return defaultHostLayout(fallback);
    return normalizeHostLayout(JSON.parse(raw) as unknown, fallback);
  } catch {
    return defaultHostLayout(fallback);
  }
}

export function saveHostLayout(storage: Pick<Storage, 'setItem'> | null, state: HostLayoutState): void {
  if (storage === null) return;
  try {
    storage.setItem(HOST_STORAGE_KEY, serializeHostLayout(state));
  } catch {
    // Storage is an enhancement; the in-memory layout still works.
  }
}

export function captureHostLayoutSnapshot(state: HostLayoutSnapshot): HostLayoutSnapshot {
  return {
    right: [...state.right],
    bottom: [...state.bottom],
    activeRight: state.activeRight,
    activeBottom: state.activeBottom,
    rightOpen: state.rightOpen,
    bottomOpen: state.bottomOpen,
    floats: state.floats.map((window) => ({ ...window })),
    sizes: { ...state.sizes },
    mode: state.mode,
    snapEdges: state.snapEdges,
    gridSize: state.gridSize,
  };
}

function applyHostSnapshot(
  state: HostLayoutState,
  snapshot: HostLayoutSnapshot,
  preset: HostLayoutState['preset'] = 'custom',
): HostLayoutState {
  const clean = sanitizeSnapshot(snapshot as unknown as Record<string, unknown>);
  return {
    ...state,
    ...clean,
    floating: snapshotFloatingId(clean),
    preset,
    savedLayouts: state.savedLayouts,
  };
}

export function applyHostPreset(state: HostLayoutState, preset: HostPreset): HostLayoutState {
  const chosen = HOST_PRESETS[preset];
  return {
    ...state,
    right: [...chosen.right],
    bottom: [...chosen.bottom],
    activeRight: chosen.activeRight,
    activeBottom: chosen.activeBottom,
    rightOpen: chosen.right.length > 0,
    bottomOpen: chosen.bottom.length > 0,
    floating: null,
    floats: [],
    mode: 'dock',
    preset,
  };
}

function finalizeFloats(state: HostLayoutState, floats: readonly HostFloatWindow[]): HostLayoutState {
  const ordered = [...floats]
    .filter((window) => !state.right.includes(window.id) && !state.bottom.includes(window.id))
    .sort((a, b) => a.z - b.z);
  const topmost =
    [...ordered].reverse().find((window) => window.minimized !== true) ?? ordered[ordered.length - 1];
  return {
    ...state,
    floats: ordered,
    floating: topmost?.id ?? null,
  };
}

function removeFrom(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const floats = state.floats.filter((window) => window.id !== id);
  return finalizeFloats(
    {
      ...state,
      right: state.right.filter((panel) => panel !== id),
      bottom: state.bottom.filter((panel) => panel !== id),
    },
    floats,
  );
}

export function placementOfPanel(state: HostLayoutState, id: HostPanelId): HostPlacement {
  if (state.floats.some((window) => window.id === id)) return 'float';
  if (state.right.includes(id)) return 'right';
  if (state.bottom.includes(id)) return 'bottom';
  return 'closed';
}

export function floatWindowOf(state: HostLayoutState, id: HostPanelId): HostFloatWindow | null {
  return state.floats.find((window) => window.id === id) ?? null;
}

/** Bring a floating window to the front without changing its geometry. */
export function focusHostFloat(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const target = floatWindowOf(state, id);
  if (target === null) return state;
  const top = state.floats[state.floats.length - 1];
  if (top !== undefined && top.id === id) return state;
  const nextZ = state.floats.reduce((max, window) => Math.max(max, window.z), 0) + 1;
  const floats = state.floats
    .filter((window) => window.id !== id)
    .map((window) => ({ ...window }))
    .concat({ ...target, z: nextZ });
  return finalizeFloats(state, floats);
}

/** Lift a panel out of both docks into its own floating overlay window. */
export function floatHostPanel(
  state: HostLayoutState,
  id: HostPanelId,
  rect?: Partial<HostFloatRect> | null,
  viewport?: HostViewport | null,
): HostLayoutState {
  hostPanelMeta(id);
  if (floatWindowOf(state, id) !== null) {
    const restored = restoreHostFloat(state, id);
    return rect === undefined || rect === null
      ? restored
      : moveHostFloat(restored, id, rect, viewport);
  }
  const cleared = removeFrom(state, id);
  const nextZ = cleared.floats.reduce((max, window) => Math.max(max, window.z), 0) + 1;
  const cascade = cleared.floats.length;
  const seed: Partial<HostFloatRect> = rect ?? {
    ...HOST_DEFAULT_FLOAT_RECT,
    x: HOST_DEFAULT_FLOAT_RECT.x + cascade * HOST_FLOAT_LIMITS.cascadeX,
    y: HOST_DEFAULT_FLOAT_RECT.y + cascade * HOST_FLOAT_LIMITS.cascadeY,
  };
  const clamped = clampHostFloatRect(seed, viewport);
  const floats = [...cleared.floats, { id, ...clamped, z: nextZ }];
  const right = cleared.right;
  const bottom = cleared.bottom;
  return finalizeFloats(
    {
      ...cleared,
      right,
      bottom,
      activeRight: state.activeRight === id ? (right[0] ?? null) : cleared.activeRight,
      activeBottom: state.activeBottom === id ? (bottom[0] ?? null) : cleared.activeBottom,
      rightOpen: cleared.rightOpen && right.length > 0,
      bottomOpen: cleared.bottomOpen && bottom.length > 0,
      preset: 'custom',
    },
    floats,
  );
}

/**
 * Restore a minimized window to the screen (without changing its z-order).
 * Closing/minimizing is reversible; the saved rect is never discarded.
 */
export function restoreHostFloat(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const current = floatWindowOf(state, id);
  if (current === null || current.minimized !== true) return state;
  const floats = state.floats.map((window) =>
    window.id === id ? { ...window, minimized: false } : window,
  );
  return { ...state, floats };
}

/** Collapse a window into the tray; maximizing is cleared so restore returns to the windowed rect. */
export function minimizeHostFloat(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const current = floatWindowOf(state, id);
  if (current === null) return state;
  const floats = state.floats.map((window) =>
    window.id === id ? { ...window, minimized: true, maximized: false } : window,
  );
  return finalizeFloats({ ...state, preset: 'custom' }, floats);
}

export function toggleHostFloatMaximized(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const current = floatWindowOf(state, id);
  if (current === null) return state;
  const nextMaximized = current.maximized !== true;
  const floats = state.floats.map((window) =>
    window.id === id
      ? { ...window, maximized: nextMaximized, minimized: false }
      : window,
  );
  return finalizeFloats({ ...state, preset: 'custom' }, floats);
}

export function toggleHostFloatLocked(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const current = floatWindowOf(state, id);
  if (current === null) return state;
  const floats = state.floats.map((window) =>
    window.id === id ? { ...window, locked: window.locked !== true } : window,
  );
  return { ...state, floats };
}

/** Send a window to the bottom of the stack without changing its geometry. */
export function sendHostFloatToBack(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const target = floatWindowOf(state, id);
  if (target === null) return state;
  const floats = [
    ...state.floats
      .filter((window) => window.id !== id)
      .map((window) => ({ ...window, z: window.z + 1 })),
    { ...target, z: 1 },
  ].sort((a, b) => a.z - b.z);
  return finalizeFloats({ ...state, preset: 'custom' }, floats);
}

/** Move and/or resize one floating window; the rect is clamped to its limits. */
export function moveHostFloat(
  state: HostLayoutState,
  id: HostPanelId,
  patch: Partial<HostFloatRect>,
  viewport?: HostViewport | null,
): HostLayoutState {
  const current = floatWindowOf(state, id);
  if (current === null) return state;
  const nextRect = clampHostFloatRect({ ...current, ...patch }, viewport);
  const floats = state.floats.map((window) =>
    window.id === id ? { ...window, ...nextRect } : window,
  );
  return finalizeFloats({ ...state, preset: 'custom' }, floats);
}

export function resizeHostFloat(
  state: HostLayoutState,
  id: HostPanelId,
  size: Partial<Pick<HostFloatRect, 'width' | 'height'>>,
  viewport?: HostViewport | null,
): HostLayoutState {
  return moveHostFloat(state, id, size, viewport);
}

function resolvedViewport(viewport?: HostViewport | null): HostViewport {
  if (
    viewport !== undefined &&
    viewport !== null &&
    Number.isFinite(viewport.width) &&
    Number.isFinite(viewport.height) &&
    viewport.width > 0 &&
    viewport.height > 0
  ) {
    return { width: Math.round(viewport.width), height: Math.round(viewport.height) };
  }
  return { width: 1280, height: 800 };
}

/** Row-major non-overlapping tile rectangles that respect min window sizes when the viewport allows. */
function autoTileRects(count: number, viewport?: HostViewport | null): HostFloatRect[] {
  if (count <= 0) return [];
  const vp = resolvedViewport(viewport);
  const margin = HOST_CANVAS_MARGIN;
  const gap = HOST_CANVAS_GAP;
  const availW = Math.max(HOST_FLOAT_LIMITS.minWidth, vp.width - margin * 2);
  const availH = Math.max(HOST_FLOAT_LIMITS.minHeight, vp.height - margin * 2);
  let best: { cols: number; rows: number; cellW: number; cellH: number; score: number } | null = null;
  for (let cols = 1; cols <= count; cols += 1) {
    const rows = Math.ceil(count / cols);
    const cellW = (availW - gap * (cols - 1)) / cols;
    const cellH = (availH - gap * (rows - 1)) / rows;
    const invalid = cellW < HOST_FLOAT_LIMITS.minWidth || cellH < HOST_FLOAT_LIMITS.minHeight;
    const ratio = cellW / Math.max(1, cellH);
    const score = (invalid ? 100000 : 0) + Math.abs(ratio - 1.45) + (cols * rows - count) * 0.08;
    if (best === null || score < best.score) best = { cols, rows, cellW, cellH, score };
  }
  const chosen = best ?? { cols: 1, rows: 1, cellW: availW, cellH: availH };
  const cellW = Math.max(120, Math.floor(chosen.cellW));
  const cellH = Math.max(100, Math.floor(chosen.cellH));
  const rects: HostFloatRect[] = [];
  for (let index = 0; index < count; index += 1) {
    const col = index % chosen.cols;
    const row = Math.floor(index / chosen.cols);
    rects.push(
      clampHostFloatRect(
        {
          x: margin + col * (cellW + gap),
          y: margin + row * (cellH + gap),
          width: cellW,
          height: cellH,
        },
        vp,
      ),
    );
  }
  return rects;
}

/**
 * Turn every currently visible panel into a tiled free window and enter canvas
 * mode. Panels that were closed stay closed; an empty layout starts with four
 * useful workbench windows instead of a blank sheet.
 */
export function enterHostCanvasMode(
  state: HostLayoutState,
  viewport?: HostViewport | null,
): HostLayoutState {
  if (state.mode === 'canvas') return state;
  const ids: HostPanelId[] = [];
  for (const id of [...state.right, ...state.bottom, ...state.floats.map((window) => window.id)]) {
    if (!ids.includes(id)) ids.push(id);
  }
  if (ids.length === 0) ids.push(...HOST_CANVAS_DEFAULT_PANELS);
  const byId = new Map(state.floats.map((window) => [window.id, window]));
  const rects = autoTileRects(ids.length, viewport);
  const floats: HostFloatWindow[] = ids.map((id, index) => {
    const previous = byId.get(id);
    const rect = rects[index] ?? clampHostFloatRect(undefined, viewport);
    const window: HostFloatWindow = { id, ...rect, z: index + 1 };
    if (previous?.locked === true) window.locked = true;
    return window;
  });
  return {
    ...state,
    right: [],
    bottom: [],
    activeRight: null,
    activeBottom: null,
    rightOpen: false,
    bottomOpen: false,
    floats,
    floating: floats[floats.length - 1]?.id ?? null,
    mode: 'canvas',
    preset: 'custom',
  };
}

/** Return to dock mode by placing canvas windows back into their default rail/tray. */
export function exitHostCanvasMode(state: HostLayoutState): HostLayoutState {
  if (state.mode !== 'canvas') return state;
  const ordered = [...state.floats].sort((a, b) => {
    const order = HOST_PANEL_IDS.indexOf(a.id) - HOST_PANEL_IDS.indexOf(b.id);
    return order !== 0 ? order : a.z - b.z;
  });
  const right: HostPanelId[] = [];
  const bottom: HostPanelId[] = [];
  for (const window of ordered) {
    const dock = hostPanelMeta(window.id).defaultDock;
    if (dock === 'right') {
      if (!right.includes(window.id)) right.push(window.id);
    } else if (!bottom.includes(window.id)) {
      bottom.push(window.id);
    }
  }
  return {
    ...state,
    right,
    bottom,
    activeRight: right[0] ?? null,
    activeBottom: bottom[0] ?? null,
    rightOpen: right.length > 0,
    bottomOpen: bottom.length > 0,
    floats: [],
    floating: null,
    mode: 'dock',
    preset: 'custom',
  };
}

export function switchHostLayoutMode(
  state: HostLayoutState,
  mode: HostLayoutMode,
  viewport?: HostViewport | null,
): HostLayoutState {
  return mode === 'canvas' ? enterHostCanvasMode(state, viewport) : exitHostCanvasMode(state);
}

/** Re-tile all free windows into a clean non-overlapping grid and reveal collapsed ones. */
export function autoTileHostFloats(
  state: HostLayoutState,
  viewport?: HostViewport | null,
): HostLayoutState {
  if (state.floats.length === 0) return state;
  const ordered = [...state.floats].sort((a, b) => a.z - b.z);
  const rects = autoTileRects(ordered.length, viewport);
  const floats = ordered.map((window, index) => {
    const rect = rects[index] ?? clampHostFloatRect(window, viewport);
    return {
      ...window,
      ...rect,
      z: index + 1,
      minimized: false,
      maximized: false,
    };
  });
  return finalizeFloats({ ...state, preset: 'custom' }, floats);
}

export function setHostSnapSettings(
  state: HostLayoutState,
  patch: { snapEdges?: boolean; gridSize?: number },
): HostLayoutState {
  return {
    ...state,
    snapEdges: patch.snapEdges ?? state.snapEdges,
    gridSize: clampGridSize(patch.gridSize ?? state.gridSize),
  };
}

function nearestSnapDelta(anchors: readonly number[], targets: readonly number[], threshold: number): number | null {
  let best: number | null = null;
  let bestAbs = threshold + 0.001;
  for (const anchor of anchors) {
    for (const target of targets) {
      const delta = target - anchor;
      const abs = Math.abs(delta);
      if (abs <= threshold && abs < bestAbs) {
        best = delta;
        bestAbs = abs;
      }
    }
  }
  return best;
}

function snapTargets(
  viewport: HostViewport,
  others: readonly HostFloatRect[],
  horizontal: boolean,
): number[] {
  const length = horizontal ? viewport.width : viewport.height;
  const targets = [0, length / 2, length];
  for (const other of others) {
    const start = horizontal ? other.x : other.y;
    const size = horizontal ? other.width : other.height;
    targets.push(start, start + size / 2, start + size);
  }
  return targets;
}

/** Snap a moving window's edges/center to the viewport and sibling windows. */
export function snapHostFloatMove(
  rect: HostFloatRect,
  viewport?: HostViewport | null,
  others: readonly HostFloatRect[] = [],
  snapEdges: boolean = HOST_DEFAULT_SNAP.edges,
  gridSize: number = 0,
  threshold = 8,
): HostFloatRect {
  const vp = resolvedViewport(viewport);
  const current = clampHostFloatRect(rect, vp);
  let x = current.x;
  let y = current.y;
  let snappedX = false;
  let snappedY = false;
  if (snapEdges) {
    const dx = nearestSnapDelta(
      [current.x, current.x + current.width / 2, current.x + current.width],
      snapTargets(vp, others, true),
      threshold,
    );
    if (dx !== null) {
      x = current.x + dx;
      snappedX = true;
    }
    const dy = nearestSnapDelta(
      [current.y, current.y + current.height / 2, current.y + current.height],
      snapTargets(vp, others, false),
      threshold,
    );
    if (dy !== null) {
      y = current.y + dy;
      snappedY = true;
    }
  }
  if (gridSize > 0) {
    if (!snappedX) x = Math.round(x / gridSize) * gridSize;
    if (!snappedY) y = Math.round(y / gridSize) * gridSize;
  }
  return clampHostFloatRect({ ...current, x, y }, vp);
}

/** Snap a resized window's right/bottom edges to guides or the optional grid. */
export function snapHostFloatResize(
  rect: HostFloatRect,
  viewport?: HostViewport | null,
  others: readonly HostFloatRect[] = [],
  snapEdges: boolean = HOST_DEFAULT_SNAP.edges,
  gridSize: number = 0,
  threshold = 8,
): HostFloatRect {
  const vp = resolvedViewport(viewport);
  const current = clampHostFloatRect(rect, vp);
  let width = current.width;
  let height = current.height;
  let snappedW = false;
  let snappedH = false;
  if (snapEdges) {
    const dw = nearestSnapDelta(
      [current.x + current.width],
      snapTargets(vp, others, true),
      threshold,
    );
    if (dw !== null) {
      width = current.width + dw;
      snappedW = true;
    }
    const dh = nearestSnapDelta(
      [current.y + current.height],
      snapTargets(vp, others, false),
      threshold,
    );
    if (dh !== null) {
      height = current.height + dh;
      snappedH = true;
    }
  }
  if (gridSize > 0) {
    if (!snappedW) width = Math.round(width / gridSize) * gridSize;
    if (!snappedH) height = Math.round(height / gridSize) * gridSize;
  }
  return clampHostFloatRect({ ...current, width, height }, vp);
}

function siblingFloats(state: HostLayoutState, id: HostPanelId): HostFloatRect[] {
  return state.floats
    .filter((window) => window.id !== id && window.minimized !== true && window.maximized !== true)
    .map(({ id: _id, z: _z, minimized: _m, maximized: _x, locked: _l, ...rect }) => rect);
}

export function moveHostFloatSnapped(
  state: HostLayoutState,
  id: HostPanelId,
  patch: Partial<HostFloatRect>,
  viewport?: HostViewport | null,
): HostLayoutState {
  const current = floatWindowOf(state, id);
  if (current === null) return state;
  const snapped = snapHostFloatMove(
    { ...current, ...patch },
    viewport,
    siblingFloats(state, id),
    state.snapEdges,
    state.gridSize,
  );
  return moveHostFloat(state, id, snapped, viewport);
}

export function resizeHostFloatSnapped(
  state: HostLayoutState,
  id: HostPanelId,
  patch: Partial<HostFloatRect>,
  viewport?: HostViewport | null,
): HostLayoutState {
  const current = floatWindowOf(state, id);
  if (current === null) return state;
  const snapped = snapHostFloatResize(
    { ...current, ...patch },
    viewport,
    siblingFloats(state, id),
    state.snapEdges,
    state.gridSize,
  );
  return moveHostFloat(state, id, snapped, viewport);
}

/** Pin a window to a half of the workspace; the foundation of quick split layouts. */
export function placeHostFloatInSlot(
  state: HostLayoutState,
  id: HostPanelId,
  slot: HostFloatSlot,
  viewport?: HostViewport | null,
): HostLayoutState {
  const current = floatWindowOf(state, id);
  if (current === null) return state;
  const vp = resolvedViewport(viewport);
  const margin = HOST_CANVAS_MARGIN;
  const gap = HOST_CANVAS_GAP;
  const availW = Math.max(120, vp.width - margin * 2);
  const availH = Math.max(100, vp.height - margin * 2);
  const halfW = Math.floor((availW - gap) / 2);
  const halfH = Math.floor((availH - gap) / 2);
  const raw: HostFloatRect =
    slot === 'left-half'
      ? { x: margin, y: margin, width: halfW, height: availH }
      : slot === 'right-half'
        ? { x: margin + halfW + gap, y: margin, width: halfW, height: availH }
        : slot === 'top-half'
          ? { x: margin, y: margin, width: availW, height: halfH }
          : { x: margin, y: margin + halfH + gap, width: availW, height: halfH };
  const rect = clampHostFloatRect(raw, vp);
  const nextZ = state.floats.reduce((max, window) => Math.max(max, window.z), 0) + 1;
  const floats = state.floats.map((window) =>
    window.id === id
      ? { ...window, ...rect, z: nextZ, minimized: false, maximized: false }
      : window,
  );
  return finalizeFloats({ ...state, preset: 'custom' }, floats);
}

/** The one command the position picker calls; each placement has its own invariant. */
export function setHostPanelPlacement(
  state: HostLayoutState,
  id: HostPanelId,
  placement: HostPlacement,
  viewport?: HostViewport | null,
): HostLayoutState {
  if (placement === 'closed') return closeHostPanel(state, id);
  if (placement === 'float') return floatHostPanel(state, id, undefined, viewport);
  if (state.mode === 'canvas') {
    return moveHostPanel({ ...state, mode: 'dock' }, id, placement);
  }
  return moveHostPanel(state, id, placement);
}

/**
 * Open a panel in its default dock, or activate it where it already lives.
 * In canvas mode there are no docks: opening a panel spawns a free window.
 */
export function openHostPanel(
  state: HostLayoutState,
  id: HostPanelId,
  viewport?: HostViewport | null,
): HostLayoutState {
  const meta = hostPanelMeta(id);
  if (floatWindowOf(state, id) !== null) {
    return restoreHostFloat(focusHostFloat(state, id), id);
  }
  if (state.mode === 'canvas') {
    return floatHostPanel(state, id, undefined, viewport);
  }
  const alreadyRight = state.right.includes(id);
  const alreadyBottom = state.bottom.includes(id);
  const dock: HostDock = alreadyRight ? 'right' : alreadyBottom ? 'bottom' : meta.defaultDock;
  const next = removeFrom(state, id);
  if (dock === 'right') {
    next.right = [...next.right, id];
    next.activeRight = id;
    next.rightOpen = true;
  } else {
    next.bottom = [...next.bottom, id];
    next.activeBottom = id;
    next.bottomOpen = true;
  }
  return { ...next, preset: 'custom' };
}

export function closeHostPanel(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const next = removeFrom(state, id);
  const activeRight = next.activeRight === id ? (next.right[0] ?? null) : next.activeRight;
  const activeBottom = next.activeBottom === id ? (next.bottom[0] ?? null) : next.activeBottom;
  return {
    ...next,
    activeRight,
    activeBottom,
    rightOpen: next.rightOpen && next.right.length > 0,
    bottomOpen: next.bottomOpen && next.bottom.length > 0,
    preset: 'custom',
  };
}

/** Move a panel to a dock, optionally before another tab. */
export function moveHostPanel(
  state: HostLayoutState,
  id: HostPanelId,
  dock: HostDock,
  before?: HostPanelId | null,
): HostLayoutState {
  const cleared = removeFrom(state, id);
  const sourceRight = cleared.right;
  const sourceBottom = cleared.bottom;
  const target = dock === 'right' ? [...sourceRight] : [...sourceBottom];
  const beforeIndex = before === undefined || before === null ? -1 : target.indexOf(before);
  if (beforeIndex >= 0) target.splice(beforeIndex, 0, id);
  else target.push(id);
  return {
    ...cleared,
    right: dock === 'right' ? target : sourceRight,
    bottom: dock === 'bottom' ? target : sourceBottom,
    activeRight: dock === 'right' ? id : cleared.activeRight,
    activeBottom: dock === 'bottom' ? id : cleared.activeBottom,
    rightOpen: dock === 'right' ? true : cleared.rightOpen && sourceRight.length > 0,
    bottomOpen: dock === 'bottom' ? true : cleared.bottomOpen && sourceBottom.length > 0,
    mode: state.mode === 'canvas' ? 'dock' : state.mode,
    preset: 'custom',
  };
}

export function setHostDockOpen(state: HostLayoutState, dock: HostDock, open: boolean): HostLayoutState {
  if (open && (dock === 'right' ? state.right.length === 0 : state.bottom.length === 0)) {
    return openHostPanel(state, dock === 'right' ? 'files' : 'terminal');
  }
  return {
    ...state,
    rightOpen: dock === 'right' ? open : state.rightOpen,
    bottomOpen: dock === 'bottom' ? open : state.bottomOpen,
    preset: state.preset,
  };
}

export function setHostSizes(state: HostLayoutState, sizes: Partial<HostSizes>): HostLayoutState {
  return {
    ...state,
    sizes: clampSizes({ ...state.sizes, ...sizes }),
    preset: 'custom',
  };
}

export function setHostActive(state: HostLayoutState, dock: HostDock, id: HostPanelId): HostLayoutState {
  if (dock === 'right' && state.right.includes(id)) return { ...state, activeRight: id };
  if (dock === 'bottom' && state.bottom.includes(id)) return { ...state, activeBottom: id };
  return openHostPanel(state, id);
}

function nextSavedLayoutId(saved: readonly HostSavedLayout[]): string {
  let max = 0;
  for (const layout of saved) {
    const match = /^layout-(\d+)$/.exec(layout.id);
    if (match !== null) max = Math.max(max, Number(match[1]));
  }
  return `layout-${String(max + 1)}`;
}

/**
 * Save the current full layout under a name. Saving again with the same name
 * overwrites that entry so users can iterate on one custom layout without
 * piling up duplicates.
 */
export function saveHostSavedLayout(state: HostLayoutState, name: string): HostLayoutState {
  const trimmed = name.trim().slice(0, 80);
  if (trimmed === '') return state;
  const snapshot = captureHostLayoutSnapshot(state);
  const existing = state.savedLayouts.find((layout) => layout.name === trimmed);
  if (existing !== undefined) {
    return {
      ...state,
      savedLayouts: state.savedLayouts.map((layout) =>
        layout.id === existing.id ? { ...layout, snapshot } : layout,
      ),
    };
  }
  const entry: HostSavedLayout = {
    id: nextSavedLayoutId(state.savedLayouts),
    name: trimmed,
    snapshot,
  };
  return { ...state, savedLayouts: [...state.savedLayouts, entry] };
}

export function applyHostSavedLayout(state: HostLayoutState, id: string): HostLayoutState {
  const saved = state.savedLayouts.find((layout) => layout.id === id);
  if (saved === undefined) return state;
  return applyHostSnapshot(state, saved.snapshot, 'custom');
}

export function renameHostSavedLayout(state: HostLayoutState, id: string, name: string): HostLayoutState {
  const trimmed = name.trim().slice(0, 80);
  if (trimmed === '') return state;
  if (state.savedLayouts.some((layout) => layout.id !== id && layout.name === trimmed)) return state;
  if (!state.savedLayouts.some((layout) => layout.id === id)) return state;
  return {
    ...state,
    savedLayouts: state.savedLayouts.map((layout) =>
      layout.id === id ? { ...layout, name: trimmed } : layout,
    ),
  };
}

export function deleteHostSavedLayout(state: HostLayoutState, id: string): HostLayoutState {
  if (!state.savedLayouts.some((layout) => layout.id === id)) return state;
  return {
    ...state,
    savedLayouts: state.savedLayouts.filter((layout) => layout.id !== id),
  };
}

function mergeSavedLayouts(
  current: readonly HostSavedLayout[],
  incoming: readonly HostSavedLayout[],
): HostSavedLayout[] {
  const out = current.map((layout) => ({
    ...layout,
    snapshot: captureHostLayoutSnapshot(layout.snapshot),
  }));
  for (const layout of incoming) {
    if (out.some((known) => known.id === layout.id || known.name === layout.name)) continue;
    const next: HostSavedLayout = {
      ...layout,
      snapshot: captureHostLayoutSnapshot(layout.snapshot),
    };
    if (out.some((known) => known.id === next.id)) next.id = nextSavedLayoutId(out);
    out.push(next);
  }
  return out;
}

/** Export the current layout plus the user's saved library as portable JSON. */
export function exportHostLayout(state: HostLayoutState): string {
  return JSON.stringify({
    v: HOST_STORAGE_VERSION,
    kind: 'h-agent-host-layout',
    snapshot: captureHostLayoutSnapshot(state),
    savedLayouts: state.savedLayouts.map((layout) => ({
      ...layout,
      snapshot: captureHostLayoutSnapshot(layout.snapshot),
    })),
  });
}

/**
 * Import either the portable export shape or a serialized v2 layout. Invalid
 * JSON or a wrong version returns null so callers never apply a half-parsed shell.
 */
export function importHostLayout(state: HostLayoutState, raw: string): HostLayoutState | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw) as unknown;
  } catch {
    return null;
  }
  if (typeof parsed !== 'object' || parsed === null) return null;
  const record = parsed as Record<string, unknown>;
  if (record['v'] !== HOST_STORAGE_VERSION) return null;
  if (record['kind'] === 'h-agent-host-layout') {
    const snapshotRaw = record['snapshot'];
    if (typeof snapshotRaw !== 'object' || snapshotRaw === null) return null;
    const snapshot = sanitizeSnapshot(snapshotRaw as Record<string, unknown>);
    const incomingSaved = normalizeSavedLayouts(record['savedLayouts']);
    const merged = mergeSavedLayouts(state.savedLayouts, incomingSaved);
    const withSaved: HostLayoutState = { ...state, savedLayouts: merged };
    return applyHostSnapshot(withSaved, snapshot, 'custom');
  }
  if (
    !Array.isArray(record['right']) &&
    !Array.isArray(record['bottom']) &&
    !Array.isArray(record['floats']) &&
    record['floating'] === undefined
  ) {
    return null;
  }
  const normalized = normalizeHostLayout(record, 'general');
  const merged = mergeSavedLayouts(state.savedLayouts, normalized.savedLayouts);
  return {
    ...normalized,
    preset: 'custom',
    savedLayouts: merged,
  };
}