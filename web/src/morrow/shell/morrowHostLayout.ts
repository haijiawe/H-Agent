// 可停靠工作台的纯布局层（React 宿主壳）。
//
// 这一层刻意不 import React、不碰 DOM，也不认识任何面板内容：它只回答
// 「哪块面板在哪个 dock、当前显示哪一页、下一次拖拽/开关之后布局是什么」。
// MorrowHostShell 只负责把这份状态画出来；以后换到生产 AppFrame，也可以
// 复用同一个状态机。
//
// v1 的边界：左栏会话与中列对话是固定轨道，只有右栏与底栏是可停靠的。
// 这和 Godot 的中央视口一样：编辑器可以重排，但视口本身不跟着跑。

export type HostDock = 'right' | 'bottom';

/** Where one panel currently lives. `float` is an overlay, `closed` is absent. */
export type HostPlacement = HostDock | 'float' | 'closed';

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

export interface HostLayoutState {
  right: HostPanelId[];
  bottom: HostPanelId[];
  activeRight: HostPanelId | null;
  activeBottom: HostPanelId | null;
  rightOpen: boolean;
  bottomOpen: boolean;
  /** At most one panel floats above the grid; it never also sits in a dock. */
  floating: HostPanelId | null;
  preset: HostPreset | 'custom';
  sizes: HostSizes;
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
  floatPanel(id: HostPanelId): void;
  setPanelPlacement(id: HostPanelId, placement: HostPlacement): void;
  setSizes(sizes: Partial<HostSizes>): void;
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

function clampSizes(sizes: Partial<HostSizes> | undefined): HostSizes {
  return {
    left: clampHostSize(
      sizes?.left ?? HOST_DEFAULT_SIZES.left,
      HOST_SIZE_LIMITS.left.min,
      HOST_SIZE_LIMITS.left.max,
    ),
    right: clampHostSize(
      sizes?.right ?? HOST_DEFAULT_SIZES.right,
      HOST_SIZE_LIMITS.right.min,
      HOST_SIZE_LIMITS.right.max,
    ),
    bottom: clampHostSize(
      sizes?.bottom ?? HOST_DEFAULT_SIZES.bottom,
      HOST_SIZE_LIMITS.bottom.min,
      HOST_SIZE_LIMITS.bottom.max,
    ),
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
    preset,
    sizes: { ...HOST_DEFAULT_SIZES },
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

/**
 * Read a saved layout. Unknown panel ids are dropped rather than rendered as an
 * empty tab; a corrupt shell is worse than a lossy one. Version mismatch and
 * malformed JSON both fall back to the caller's preset.
 */
export function normalizeHostLayout(raw: unknown, fallback: HostPreset = 'general'): HostLayoutState {
  if (typeof raw !== 'object' || raw === null) return defaultHostLayout(fallback);
  const record = raw as Record<string, unknown>;
  if (record['v'] !== HOST_STORAGE_VERSION) return defaultHostLayout(fallback);
  const right = dedupeKnown(Array.isArray(record['right']) ? record['right'] : []);
  const bottom = dedupeKnown(Array.isArray(record['bottom']) ? record['bottom'] : []);
  // A panel cannot be in both docks; right wins because it is the older dock.
  for (const id of right) {
    const index = bottom.indexOf(id);
    if (index >= 0) bottom.splice(index, 1);
  }
  const preset = HOST_PRESET_ORDER.includes(record['preset'] as HostPreset)
    ? (record['preset'] as HostPreset)
    : 'custom';
  const activeRightCandidate = knownOrNull(record['activeRight']);
  const activeBottomCandidate = knownOrNull(record['activeBottom']);
  const floatingCandidate = knownOrNull(record['floating']);
  const activeRight =
    activeRightCandidate !== null && right.includes(activeRightCandidate)
      ? activeRightCandidate
      : (right[0] ?? null);
  const activeBottom =
    activeBottomCandidate !== null && bottom.includes(activeBottomCandidate)
      ? activeBottomCandidate
      : (bottom[0] ?? null);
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
    };
  }
  // v2 的 Coding 布局是在 preview 面板存在之前保存的。补上它，老用户不用
  // 先打开面板菜单才能看到第七个面板；自定义布局不碰，避免把用户主动关掉
  // 的标签又塞回去。
  if (preset === 'coding' && !right.includes('preview')) right.push('preview');
  const floating =
    floatingCandidate !== null && !right.includes(floatingCandidate) && !bottom.includes(floatingCandidate)
      ? floatingCandidate
      : null;
  return {
    right,
    bottom,
    activeRight,
    activeBottom,
    rightOpen: record['rightOpen'] === true && right.length > 0,
    bottomOpen: record['bottomOpen'] === true && bottom.length > 0,
    floating,
    preset,
    sizes: clampSizes(
      typeof record['sizes'] === 'object' && record['sizes'] !== null
        ? (record['sizes'] as Partial<HostSizes>)
        : undefined,
    ),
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
    preset,
  };
}

function removeFrom(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  return {
    ...state,
    right: state.right.filter((panel) => panel !== id),
    bottom: state.bottom.filter((panel) => panel !== id),
    floating: state.floating === id ? null : state.floating,
  };
}

export function placementOfPanel(state: HostLayoutState, id: HostPanelId): HostPlacement {
  if (state.right.includes(id)) return 'right';
  if (state.bottom.includes(id)) return 'bottom';
  if (state.floating === id) return 'float';
  return 'closed';
}

/** Lift a panel out of both docks into the single floating overlay. */
export function floatHostPanel(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  hostPanelMeta(id);
  const right = state.right.filter((panel) => panel !== id);
  const bottom = state.bottom.filter((panel) => panel !== id);
  return {
    ...state,
    right,
    bottom,
    activeRight: state.activeRight === id ? (right[0] ?? null) : state.activeRight,
    activeBottom: state.activeBottom === id ? (bottom[0] ?? null) : state.activeBottom,
    rightOpen: state.rightOpen && right.length > 0,
    bottomOpen: state.bottomOpen && bottom.length > 0,
    floating: id,
    preset: 'custom',
  };
}

/** The one command the position picker calls; each placement has its own invariant. */
export function setHostPanelPlacement(
  state: HostLayoutState,
  id: HostPanelId,
  placement: HostPlacement,
): HostLayoutState {
  if (placement === 'closed') return closeHostPanel(state, id);
  if (placement === 'float') return floatHostPanel(state, id);
  return moveHostPanel(state, id, placement);
}

/**
 * Open a panel in its default dock, or activate it where it already lives.
 * Opening a panel never duplicates it: the id is removed from both docks first.
 */
export function openHostPanel(state: HostLayoutState, id: HostPanelId): HostLayoutState {
  const meta = hostPanelMeta(id);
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
  const sourceRight = state.right.filter((panel) => panel !== id);
  const sourceBottom = state.bottom.filter((panel) => panel !== id);
  const target = dock === 'right' ? [...sourceRight] : [...sourceBottom];
  const beforeIndex = before === undefined || before === null ? -1 : target.indexOf(before);
  if (beforeIndex >= 0) target.splice(beforeIndex, 0, id);
  else target.push(id);
  const base: HostLayoutState = {
    ...state,
    right: dock === 'right' ? target : sourceRight,
    bottom: dock === 'bottom' ? target : sourceBottom,
    activeRight: dock === 'right' ? id : state.activeRight,
    activeBottom: dock === 'bottom' ? id : state.activeBottom,
    rightOpen: dock === 'right' ? true : state.rightOpen && sourceRight.length > 0,
    bottomOpen: dock === 'bottom' ? true : state.bottomOpen && sourceBottom.length > 0,
    floating: state.floating === id ? null : state.floating,
    preset: 'custom',
  };
  return base;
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
  return { ...state, sizes: clampSizes({ ...state.sizes, ...sizes }) };
}

export function setHostActive(state: HostLayoutState, dock: HostDock, id: HostPanelId): HostLayoutState {
  if (dock === 'right' && state.right.includes(id)) return { ...state, activeRight: id };
  if (dock === 'bottom' && state.bottom.includes(id)) return { ...state, activeBottom: id };
  return openHostPanel(state, id);
}
