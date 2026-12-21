// 宿主布局是纯状态机：不挂 React、不碰 DOM，所以拖拽、预设、持久化都能在
// 这里直接测。面板内容是否渲染是另一层（浏览器验收），两件事不混。
import { describe, expect, it } from 'vitest';
import {
  HOST_DEFAULT_SIZES,
  HOST_PANEL_IDS,
  HOST_STORAGE_KEY,
  applyHostPreset,
  applyHostSavedLayout,
  autoTileHostFloats,
  closeHostPanel,
  defaultHostLayout,
  deleteHostSavedLayout,
  enterHostCanvasMode,
  exitHostCanvasMode,
  exportHostLayout,
  floatHostPanel,
  floatWindowOf,
  focusHostFloat,
  importHostLayout,
  loadHostLayout,
  minimizeHostFloat,
  moveHostFloat,
  moveHostFloatSnapped,
  moveHostPanel,
  normalizeHostLayout,
  openHostPanel,
  placeHostFloatInSlot,
  placementOfPanel,
  renameHostSavedLayout,
  resizeHostFloatSnapped,
  restoreHostFloat,
  saveHostLayout,
  saveHostSavedLayout,
  sendHostFloatToBack,
  serializeHostLayout,
  setHostActive,
  setHostPanelPlacement,
  setHostSizes,
  setHostSnapSettings,
  snapHostFloatMove,
  snapHostFloatResize,
  toggleHostFloatLocked,
  toggleHostFloatMaximized,
  type HostLayoutState,
} from './morrowHostLayout';

function state(overrides: Partial<HostLayoutState> = {}): HostLayoutState {
  return { ...defaultHostLayout(), ...overrides };
}

class MemoryStorage {
  private readonly values = new Map<string, string>();

  getItem(key: string): string | null {
    return this.values.get(key) ?? null;
  }

  setItem(key: string, value: string): void {
    this.values.set(key, value);
  }
}

describe('morrowHostLayout', () => {
  it('starts in General with the right detail rail open and no bottom dock', () => {
    const layout = defaultHostLayout();
    expect(layout.preset).toBe('general');
    expect(layout.right).toEqual(['files', 'terminal', 'plan', 'run', 'manuscript', 'preview', 'desktop']);
    expect(layout.bottom).toEqual([]);
    expect(layout.activeRight).toBe('run');
    expect(layout.activeBottom).toBeNull();
    expect(layout.rightOpen).toBe(true);
    expect(layout.bottomOpen).toBe(false);
    expect(layout.floating).toBeNull();
    expect(layout.sizes).toEqual(HOST_DEFAULT_SIZES);
  });

  it('keeps the panel ids a closed set', () => {
    expect(new Set(HOST_PANEL_IDS).size).toBe(HOST_PANEL_IDS.length);
    expect(HOST_PANEL_IDS).toEqual([
      'files',
      'run',
      'plan',
      'manuscript',
      'work',
      'trajectory',
      'jobs',
      'git',
      'preview',
      'desktop',
      'terminal',
    ]);
  });

  it('opens an unopened panel in its default dock instead of duplicating it', () => {
    const layout = openHostPanel(
      state({ right: [], bottom: [], activeRight: null, activeBottom: null, rightOpen: false }),
      'terminal',
    );
    expect(layout.bottom).toEqual(['terminal']);
    expect(layout.activeBottom).toBe('terminal');
    expect(layout.preset).toBe('custom');
  });

  it('opens a right panel once and only activates it the second time', () => {
    const first = openHostPanel(state(), 'git');
    expect(first.right.filter((id) => id === 'git')).toHaveLength(1);
    const second = openHostPanel(first, 'git');
    expect(second.right.filter((id) => id === 'git')).toHaveLength(1);
    expect(second.activeRight).toBe('git');
  });

  it('closing the active tab falls back to the next tab and closes an empty dock', () => {
    const closed = closeHostPanel(state({ right: ['files', 'git'], activeRight: 'files', rightOpen: true }), 'files');
    expect(closed.activeRight).toBe('git');
    expect(closed.rightOpen).toBe(true);
    const only = state({ right: ['preview'], activeRight: 'preview' });
    const empty = closeHostPanel(only, 'preview');
    expect(empty.right).toEqual([]);
    expect(empty.activeRight).toBeNull();
    expect(empty.rightOpen).toBe(false);
  });

  it('moves a panel across docks without leaving a duplicate', () => {
    const moved = moveHostPanel(state({ right: ['files', 'git'], activeRight: 'files', rightOpen: true, bottom: ['terminal'], activeBottom: 'terminal', bottomOpen: true }), 'git', 'bottom', 'terminal');
    expect(moved.right).not.toContain('git');
    expect(moved.bottom).toEqual(['git', 'terminal']);
    expect(moved.activeBottom).toBe('git');
    expect(moved.rightOpen).toBe(true);
  });

  it('moves a panel before a named tab inside one dock', () => {
    const moved = moveHostPanel(state({ right: ['files', 'git'], activeRight: 'files' }), 'git', 'right', 'files');
    expect(moved.right).toEqual(['git', 'files']);
    expect(moved.activeRight).toBe('git');
  });

  it('applies the two product presets as complete layouts', () => {
    const coding = applyHostPreset(state(), 'coding');
    expect(coding.right).toEqual(['files', 'git', 'preview']);
    expect(coding.bottom).toEqual(['terminal']);
    expect(coding.activeRight).toBe('files');
    expect(coding.activeBottom).toBe('terminal');
    expect(coding.rightOpen).toBe(true);
    expect(coding.bottomOpen).toBe(true);
    const general = applyHostPreset(coding, 'general');
    expect(general.right).toEqual(['files', 'terminal', 'plan', 'run', 'manuscript', 'preview', 'desktop']);
    expect(general.bottom).toEqual([]);
    expect(general.activeRight).toBe('run');
    expect(general.rightOpen).toBe(true);
    expect(general.bottomOpen).toBe(false);
  });

  it('adds Focus and Review as common layouts with a skeleton-friendly shape', () => {
    const focus = applyHostPreset(state(), 'focus');
    expect(focus.right).toEqual([]);
    expect(focus.bottom).toEqual([]);
    expect(focus.activeRight).toBeNull();
    expect(focus.rightOpen).toBe(false);
    expect(focus.bottomOpen).toBe(false);
    const review = applyHostPreset(focus, 'review');
    expect(review.right).toEqual(['files', 'git', 'preview']);
    expect(review.bottom).toEqual([]);
    expect(review.activeRight).toBe('git');
    expect(review.rightOpen).toBe(true);
    expect(review.preset).toBe('review');
  });

  it('places a panel on the right, bottom, floating or closed through one command', () => {
    const base = applyHostPreset(state(), 'coding');
    expect(placementOfPanel(base, 'git')).toBe('right');
    expect(placementOfPanel(base, 'terminal')).toBe('bottom');
    expect(placementOfPanel(base, 'run')).toBe('closed');

    const bottom = setHostPanelPlacement(base, 'run', 'bottom');
    expect(bottom.bottom).toContain('run');
    expect(bottom.right).not.toContain('run');
    expect(placementOfPanel(bottom, 'run')).toBe('bottom');

    const floating = setHostPanelPlacement(bottom, 'run', 'float');
    expect(floating.floating).toBe('run');
    expect(floating.bottom).not.toContain('run');
    expect(floating.right).not.toContain('run');
    expect(floating.preset).toBe('custom');
    expect(placementOfPanel(floating, 'run')).toBe('float');

    const docked = setHostPanelPlacement(floating, 'run', 'right');
    expect(docked.floating).toBeNull();
    expect(docked.right).toContain('run');
    expect(docked.activeRight).toBe('run');

    const closed = setHostPanelPlacement(docked, 'run', 'closed');
    expect(placementOfPanel(closed, 'run')).toBe('closed');
    expect(closed.right).not.toContain('run');
  });

  it('allows several floating windows with independent geometry and stacking order', () => {
    const viewport = { width: 1280, height: 800 };
    const first = floatHostPanel(
      state(),
      'run',
      { x: -20, y: 40, width: 500, height: 320 },
      viewport,
    );
    expect(first.floating).toBe('run');
    expect(first.floats).toHaveLength(1);
    expect(floatWindowOf(first, 'run')).toMatchObject({
      id: 'run',
      x: 0,
      y: 40,
      width: 500,
      height: 320,
      z: 1,
    });
    const second = floatHostPanel(
      first,
      'preview',
      { x: 900, y: 560, width: 100, height: 100 },
      viewport,
    );
    expect(second.floats).toHaveLength(2);
    expect(second.floating).toBe('preview');
    expect(floatWindowOf(second, 'preview')).toMatchObject({
      x: 900,
      y: 560,
      width: 320,
      height: 220,
      z: 2,
    });
    expect(placementOfPanel(second, 'run')).toBe('float');
    expect(placementOfPanel(second, 'preview')).toBe('float');

    const focused = focusHostFloat(second, 'run');
    expect(focused.floating).toBe('run');
    expect(focused.floats.map((window) => window.id)).toEqual(['preview', 'run']);
    const moved = moveHostFloat(
      focused,
      'run',
      { x: 50, y: 60, width: 700, height: 450 },
      viewport,
    );
    expect(moved.floating).toBe('run');
    expect(floatWindowOf(moved, 'run')).toMatchObject({
      x: 50,
      y: 60,
      width: 700,
      height: 450,
    });
    expect(moved.preset).toBe('custom');

    const docked = moveHostPanel(second, 'preview', 'bottom');
    expect(docked.floating).toBe('run');
    expect(docked.bottom).toContain('preview');
    expect(docked.floats.map((window) => window.id)).toEqual(['run']);
    const closed = closeHostPanel(second, 'preview');
    expect(closed.floating).toBe('run');
    expect(closed.floats.map((window) => window.id)).toEqual(['run']);
    const closedAll = closeHostPanel(closed, 'run');
    expect(closedAll.floating).toBeNull();
    expect(closedAll.floats).toEqual([]);

    const saved = serializeHostLayout(first);
    const loaded = normalizeHostLayout(JSON.parse(saved) as unknown);
    expect(loaded.floating).toBe('run');
    expect(loaded.floats).toHaveLength(1);
    expect(loaded.right).not.toContain('run');

    const duplicate = normalizeHostLayout({ ...JSON.parse(saved), right: ['run'], floating: 'run' });
    expect(duplicate.floating).toBeNull();
    expect(duplicate.floats).toEqual([]);
    const unknown = normalizeHostLayout({ ...JSON.parse(saved), floating: 'nope', floats: [] });
    expect(unknown.floating).toBeNull();
  });

  it('migrates the legacy single floating field into the float stack', () => {
    const legacy = normalizeHostLayout({
      v: 2,
      right: ['files'],
      bottom: [],
      activeRight: 'files',
      activeBottom: null,
      rightOpen: true,
      bottomOpen: false,
      floating: 'run',
      preset: 'custom',
      sizes: { left: 264, right: 420, bottom: 190 },
    });
    expect(legacy.floating).toBe('run');
    expect(legacy.floats).toHaveLength(1);
    expect(legacy.floats[0]?.id).toBe('run');
    expect(placementOfPanel(legacy, 'run')).toBe('float');
  });

  it('saves, updates, renames, applies and deletes custom layouts', () => {
    const base = floatHostPanel(
      setHostSizes(applyHostPreset(state(), 'coding'), { right: 520 }),
      'run',
      { x: 30, y: 40, width: 480, height: 300 },
      { width: 1280, height: 800 },
    );
    const saved = saveHostSavedLayout(base, '写作');
    expect(saved.savedLayouts).toHaveLength(1);
    const entry = saved.savedLayouts[0];
    if (entry === undefined) throw new Error('missing saved layout');
    expect(entry.id).toBe('layout-1');
    expect(entry.name).toBe('写作');
    expect(entry.snapshot.floats).toHaveLength(1);
    expect(entry.snapshot.sizes.right).toBe(520);

    const changed = applyHostPreset(saved, 'focus');
    expect(changed.savedLayouts).toHaveLength(1);
    const applied = applyHostSavedLayout(changed, entry.id);
    expect(applied.preset).toBe('custom');
    expect(applied.right).toEqual(['files', 'git', 'preview']);
    expect(applied.bottom).toEqual(['terminal']);
    expect(applied.sizes.right).toBe(520);
    expect(applied.floating).toBe('run');
    expect(applied.savedLayouts).toHaveLength(1);

    const overwritten = saveHostSavedLayout(
      setHostSizes(applied, { right: 380 }),
      '写作',
    );
    expect(overwritten.savedLayouts).toHaveLength(1);
    expect(overwritten.savedLayouts[0]?.snapshot.sizes.right).toBe(380);

    const renamed = renameHostSavedLayout(overwritten, entry.id, '夜间写作');
    expect(renamed.savedLayouts[0]?.name).toBe('夜间写作');
    expect(renameHostSavedLayout(renamed, entry.id, '   ')).toBe(renamed);
    const second = saveHostSavedLayout(renamed, '调试');
    expect(second.savedLayouts).toHaveLength(2);
    expect(saveHostSavedLayout(second, '  ')).toBe(second);
    expect(renameHostSavedLayout(second, entry.id, '调试')).toBe(second);
    const deleted = deleteHostSavedLayout(second, entry.id);
    expect(deleted.savedLayouts.map((layout) => layout.name)).toEqual(['调试']);
  });

  it('exports and imports portable layouts while keeping existing custom layouts', () => {
    const base = saveHostSavedLayout(
      setHostSizes(applyHostPreset(state(), 'review'), { bottom: 240 }),
      '审阅布局',
    );
    const floating = floatHostPanel(base, 'run', { x: 80, y: 90, width: 560, height: 360 });
    const exported = exportHostLayout(floating);
    expect(JSON.parse(exported)).toMatchObject({ v: 2, kind: 'h-agent-host-layout' });

    const fresh = state({
      savedLayouts: [{ id: 'local-1', name: '本地布局', snapshot: base.savedLayouts[0]!.snapshot }],
    });
    const imported = importHostLayout(fresh, exported);
    expect(imported).not.toBeNull();
    expect(imported?.right).toEqual(['files', 'git', 'preview']);
    expect(imported?.activeRight).toBe('git');
    expect(imported?.floating).toBe('run');
    expect(imported?.sizes.bottom).toBe(240);
    expect(imported?.savedLayouts.map((layout) => layout.name)).toEqual(['本地布局', '审阅布局']);

    const fromSerialized = importHostLayout(state(), serializeHostLayout(floating));
    expect(fromSerialized?.floating).toBe('run');
    expect(fromSerialized?.preset).toBe('custom');
    expect(importHostLayout(state(), '{not-json')).toBeNull();
    expect(importHostLayout(state(), JSON.stringify({ v: 99, right: ['files'] }))).toBeNull();
    expect(importHostLayout(state(), JSON.stringify({ v: 2 }))).toBeNull();
  });

  it('activates a panel only when it is already in that dock', () => {
    const layout = setHostActive(state({ right: ['git'], activeRight: 'git' }), 'right', 'git');
    expect(layout.activeRight).toBe('git');
    const opened = setHostActive(state(), 'right', 'preview');
    expect(opened.right).toContain('preview');
    expect(opened.activeRight).toBe('preview');
  });

  it('clamps sizes and ignores malformed saved layouts', () => {
    const layout = setHostSizes(state(), { left: 9999, right: 10, bottom: 100 });
    expect(layout.sizes.left).toBe(340);
    expect(layout.sizes.right).toBe(300);
    expect(layout.sizes.bottom).toBe(150);
    expect(normalizeHostLayout(null).preset).toBe('general');
    expect(normalizeHostLayout({ v: 99, right: ['git'] }).preset).toBe('general');
  });

  it('uses the session workbench as the first-run fallback', () => {
    const storage = new MemoryStorage();
    const coding = loadHostLayout(storage, 'coding');
    expect(coding.preset).toBe('coding');
    expect(coding.right).toEqual(['files', 'git', 'preview']);
    expect(coding.bottom).toEqual(['terminal']);
    expect(coding.rightOpen).toBe(true);
    expect(coding.bottomOpen).toBe(true);
  });

  it('round-trips through storage and drops retired panel ids', () => {
    const storage = new MemoryStorage();
    const layout = applyHostPreset(state(), 'coding');
    saveHostLayout(storage, layout);
    expect(storage.getItem(HOST_STORAGE_KEY)).toBe(serializeHostLayout(layout));
    const loaded = loadHostLayout(storage);
    expect(loaded.right).toEqual(['files', 'git', 'preview']);
    expect(loaded.bottom).toEqual(['terminal']);
    expect(loaded.activeRight).toBe('files');
    expect(loaded.preset).toBe('coding');
    const dirty = normalizeHostLayout({
      v: 2,
      right: ['git', 'not-a-panel', 'git', 'presents', 'team', 'search', 'checkpoints', 'files'],
      bottom: ['plan', 'git', 'terminal'],
      activeRight: 'team',
      activeBottom: 'plan',
      rightOpen: true,
      bottomOpen: true,
      preset: 'team',
      sizes: { left: 260, right: 380, bottom: 200 },
    });
    expect(dirty.right).toEqual(['git', 'run', 'files']);
    expect(dirty.bottom).toEqual(['plan', 'terminal']);
    expect(dirty.activeRight).toBe('run');
    expect(dirty.activeBottom).toBe('plan');
    expect(dirty.preset).toBe('custom');

    // A Coding layout saved before the preview panel existed gains the new tab;
    // a custom layout keeps exactly what the reader arranged.
    const oldCoding = normalizeHostLayout({
      v: 2,
      right: ['files', 'git'],
      bottom: ['terminal'],
      activeRight: 'files',
      activeBottom: 'terminal',
      rightOpen: true,
      bottomOpen: true,
      preset: 'coding',
      sizes: { left: 248, right: 420, bottom: 190 },
    });
    expect(oldCoding.right).toEqual(['files', 'git', 'preview']);
    const oldCustom = normalizeHostLayout({
      v: 2,
      right: ['files', 'git'],
      bottom: ['terminal'],
      activeRight: 'files',
      activeBottom: 'terminal',
      rightOpen: true,
      bottomOpen: true,
      preset: 'custom',
      sizes: { left: 248, right: 420, bottom: 190 },
    });
    expect(oldCustom.right).toEqual(['files', 'git']);
    const oldGeneral = normalizeHostLayout({
      v: 2,
      right: [],
      bottom: [],
      activeRight: null,
      activeBottom: null,
      rightOpen: false,
      bottomOpen: false,
      preset: 'general',
      sizes: { left: 248, right: 420, bottom: 190 },
    });
    expect(oldGeneral.right).toEqual(['files', 'terminal', 'plan', 'run', 'manuscript', 'preview', 'desktop']);
    expect(oldGeneral.activeRight).toBe('run');
    expect(oldGeneral.rightOpen).toBe(true);
  });
});

describe('morrowHostLayout free canvas', () => {
  const viewport = { width: 1000, height: 700 };

  function expectNoOverlap(layout: HostLayoutState): void {
    const windows = layout.floats.filter((window) => window.minimized !== true);
    for (let i = 0; i < windows.length; i += 1) {
      const a = windows[i];
      if (a === undefined) continue;
      for (let j = i + 1; j < windows.length; j += 1) {
        const other = windows[j];
        if (other === undefined) continue;
        const overlap =
          a.x < other.x + other.width &&
          other.x < a.x + a.width &&
          a.y < other.y + other.height &&
          other.y < a.y + a.height;
        expect(overlap).toBe(false);
      }
    }
  }

  it('turns every docked and floating panel into a tiled window and returns to docks', () => {
    const canvas = enterHostCanvasMode(defaultHostLayout(), viewport);
    expect(canvas.mode).toBe('canvas');
    expect(canvas.right).toEqual([]);
    expect(canvas.bottom).toEqual([]);
    expect(canvas.activeRight).toBeNull();
    expect(canvas.activeBottom).toBeNull();
    expect(canvas.rightOpen).toBe(false);
    expect(canvas.bottomOpen).toBe(false);
    expect(canvas.preset).toBe('custom');
    expect(canvas.floats.map((window) => window.id).sort()).toEqual(
      [...defaultHostLayout().right].sort(),
    );
    for (const window of canvas.floats) {
      expect(window.width).toBeGreaterThanOrEqual(320);
      expect(window.height).toBeGreaterThanOrEqual(220);
      expect(window.x).toBeGreaterThanOrEqual(0);
      expect(window.y).toBeGreaterThanOrEqual(0);
      expect(window.x + window.width).toBeLessThanOrEqual(viewport.width);
      expect(window.y + window.height).toBeLessThanOrEqual(viewport.height);
    }
    expect(canvas.floats.map((window) => window.z)).toEqual(
      canvas.floats.map((_window, index) => index + 1),
    );
    expectNoOverlap(canvas);

    // Entering from an empty Focus layout seeds four useful windows.
    const focusCanvas = enterHostCanvasMode(applyHostPreset(state(), 'focus'), viewport);
    expect(focusCanvas.floats.map((window) => window.id)).toEqual(['run', 'plan', 'files', 'terminal']);
    expectNoOverlap(focusCanvas);

    // Canvas mode is idempotent when entered twice.
    expect(enterHostCanvasMode(canvas, viewport)).toBe(canvas);

    const docked = exitHostCanvasMode(canvas);
    expect(docked.mode).toBe('dock');
    expect(docked.floats).toEqual([]);
    expect(docked.right).toContain('files');
    expect(docked.right).toContain('plan');
    expect(docked.bottom).toContain('terminal');
    expect(docked.rightOpen).toBe(true);
    expect(docked.bottomOpen).toBe(true);
    expect(exitHostCanvasMode(docked)).toBe(docked);
  });

  it('opens closed panels as canvas windows instead of dock tabs', () => {
    let canvas = enterHostCanvasMode(defaultHostLayout(), viewport);
    canvas = closeHostPanel(canvas, 'run');
    expect(placementOfPanel(canvas, 'run')).toBe('closed');
    expect(canvas.mode).toBe('canvas');
    canvas = openHostPanel(canvas, 'run', viewport);
    expect(placementOfPanel(canvas, 'run')).toBe('float');
    expect(canvas.right).toEqual([]);
    expect(canvas.bottom).toEqual([]);
    expect(canvas.mode).toBe('canvas');
    expect(floatWindowOf(canvas, 'run')).not.toBeNull();
    // Re-opening focuses and restores instead of duplicating.
    const restored = openHostPanel(minimizeHostFloat(canvas, 'run'), 'run', viewport);
    expect(restored.floats.filter((window) => window.id === 'run')).toHaveLength(1);
    expect(floatWindowOf(restored, 'run')?.minimized).toBe(false);
    expect(openHostPanel(restored, 'run', viewport).floats).toHaveLength(restored.floats.length);

    // Floating or closing from the picker stays in canvas mode.
    const closedAgain = setHostPanelPlacement(canvas, 'run', 'closed', viewport);
    expect(closedAgain.mode).toBe('canvas');
    expect(placementOfPanel(closedAgain, 'run')).toBe('closed');
    const floatedAgain = setHostPanelPlacement(closedAgain, 'run', 'float', viewport);
    expect(floatedAgain.mode).toBe('canvas');
    expect(placementOfPanel(floatedAgain, 'run')).toBe('float');

    // Explicitly docking a window returns to the classic workbench.
    const docked = setHostPanelPlacement(canvas, 'run', 'right', viewport);
    expect(docked.mode).toBe('dock');
    expect(docked.right).toContain('run');
    expect(docked.floats.some((window) => window.id === 'run')).toBe(false);
  });

  it('minimizes, restores, maximizes, locks and restacks windows', () => {
    let canvas = enterHostCanvasMode(defaultHostLayout(), viewport);
    const first = canvas.floats[0]?.id;
    const second = canvas.floats[1]?.id;
    if (first === undefined || second === undefined) throw new Error('missing windows');

    canvas = minimizeHostFloat(canvas, first);
    expect(floatWindowOf(canvas, first)?.minimized).toBe(true);
    expect(canvas.floating).not.toBe(first);
    canvas = restoreHostFloat(canvas, first);
    expect(floatWindowOf(canvas, first)?.minimized).toBe(false);

    canvas = toggleHostFloatMaximized(canvas, second);
    expect(floatWindowOf(canvas, second)?.maximized).toBe(true);
    expect(floatWindowOf(canvas, second)?.minimized).toBe(false);
    // Minimizing a maximized window clears maximize so restore is windowed.
    canvas = minimizeHostFloat(canvas, second);
    expect(floatWindowOf(canvas, second)?.minimized).toBe(true);
    expect(floatWindowOf(canvas, second)?.maximized).toBe(false);
    canvas = restoreHostFloat(canvas, second);
    canvas = toggleHostFloatMaximized(canvas, second);
    canvas = toggleHostFloatMaximized(canvas, second);
    expect(floatWindowOf(canvas, second)?.maximized).toBe(false);

    canvas = toggleHostFloatLocked(canvas, first);
    expect(floatWindowOf(canvas, first)?.locked).toBe(true);
    canvas = focusHostFloat(canvas, first);
    expect(canvas.floats.at(-1)?.id).toBe(first);
    expect(canvas.floating).toBe(first);
    const maxZ = Math.max(...canvas.floats.map((window) => window.z));
    expect(floatWindowOf(canvas, first)?.z).toBe(maxZ);
    canvas = sendHostFloatToBack(canvas, first);
    expect(floatWindowOf(canvas, first)?.z).toBe(1);
    expect(floatWindowOf(canvas, first)?.locked).toBe(true);
    expect(canvas.floats[0]?.id).toBe(first);

    // Minimized windows are not chosen as the focused top window while others show.
    const minimizedTop = minimizeHostFloat(canvas, canvas.floats.at(-1)?.id ?? first);
    const lastId = minimizedTop.floats.at(-1)?.id;
    if (lastId !== undefined && minimizedTop.floats.some((window) => window.minimized !== true)) {
      expect(minimizedTop.floating).not.toBe(lastId);
    }
  });

  it('snaps moving and resizing windows to edges, siblings, centers and the grid', () => {
    const other = { x: 500, y: 100, width: 320, height: 220 };
    const moved = snapHostFloatMove(
      { x: 176, y: 300, width: 320, height: 220 },
      viewport,
      [other],
      true,
      0,
    );
    expect(moved).toEqual({ x: 180, y: 300, width: 320, height: 220 });
    const centered = snapHostFloatMove(
      { x: 304, y: 50, width: 400, height: 220 },
      viewport,
      [],
      true,
      0,
    );
    expect(centered.x).toBe(300);
    const gridded = snapHostFloatMove(
      { x: 13, y: 31, width: 320, height: 220 },
      viewport,
      [],
      false,
      20,
    );
    expect(gridded.x).toBe(20);
    expect(gridded.y).toBe(40);
    const resized = snapHostFloatResize(
      { x: 100, y: 100, width: 396, height: 220 },
      viewport,
      [other],
      true,
      0,
    );
    expect(resized.width).toBe(400);
    expect(resized.height).toBe(220);
    const gridResized = snapHostFloatResize(
      { x: 100, y: 100, width: 323, height: 227 },
      viewport,
      [],
      false,
      10,
    );
    expect(gridResized.width).toBe(320);
    expect(gridResized.height).toBe(230);

    // State wrappers respect the stored snap settings.
    let canvas: HostLayoutState = {
      ...defaultHostLayout(),
      right: [],
      bottom: [],
      activeRight: null,
      activeBottom: null,
      rightOpen: false,
      bottomOpen: false,
      floats: [{ id: 'run', x: 100, y: 100, width: 320, height: 220, z: 1 }],
      preset: 'custom',
      mode: 'canvas',
    };
    canvas = setHostSnapSettings(canvas, { snapEdges: true, gridSize: 0 });
    const id = 'run';
    canvas = moveHostFloat(canvas, id, { x: 4, y: 6, width: 320, height: 220 }, viewport);
    canvas = moveHostFloatSnapped(canvas, id, {}, viewport);
    expect(floatWindowOf(canvas, id)?.x).toBe(0);
    expect(floatWindowOf(canvas, id)?.y).toBe(0);
    canvas = setHostSnapSettings(canvas, { snapEdges: false, gridSize: 10 });
    canvas = moveHostFloatSnapped(canvas, id, { x: 13, y: 26 }, viewport);
    expect(floatWindowOf(canvas, id)?.x).toBe(10);
    expect(floatWindowOf(canvas, id)?.y).toBe(30);
    canvas = resizeHostFloatSnapped(canvas, id, { width: 333, height: 229 }, viewport);
    expect(floatWindowOf(canvas, id)?.width).toBe(330);
    expect(floatWindowOf(canvas, id)?.height).toBe(230);
    // Out-of-range grid values clamp to the supported 0..64 range.
    expect(setHostSnapSettings(canvas, { gridSize: 999 }).gridSize).toBe(64);
    expect(setHostSnapSettings(canvas, { gridSize: -5 }).gridSize).toBe(0);
    expect(setHostSnapSettings(canvas, { gridSize: 0 }).snapEdges).toBe(false);
  });

  it('pins half-viewport slots and re-tiles windows without losing lock state', () => {
    let canvas = enterHostCanvasMode(defaultHostLayout(), viewport);
    const id = canvas.floats[0]?.id;
    if (id === undefined) throw new Error('missing window');
    canvas = placeHostFloatInSlot(canvas, id, 'left-half', viewport);
    expect(floatWindowOf(canvas, id)).toMatchObject({
      x: 10,
      y: 10,
      width: 485,
      height: 680,
    });
    expect(canvas.floats.at(-1)?.id).toBe(id);
    expect(floatWindowOf(canvas, id)?.z).toBeGreaterThan(1);
    canvas = placeHostFloatInSlot(canvas, id, 'right-half', viewport);
    expect(floatWindowOf(canvas, id)).toMatchObject({ x: 505, y: 10, width: 485, height: 680 });
    canvas = placeHostFloatInSlot(canvas, id, 'top-half', viewport);
    expect(floatWindowOf(canvas, id)).toMatchObject({ x: 10, y: 10, width: 980, height: 335 });
    canvas = placeHostFloatInSlot(canvas, id, 'bottom-half', viewport);
    expect(floatWindowOf(canvas, id)).toMatchObject({ x: 10, y: 355, width: 980, height: 335 });

    const other = canvas.floats.find((window) => window.id !== id)?.id;
    if (other === undefined) throw new Error('missing second window');
    canvas = toggleHostFloatLocked(canvas, id);
    canvas = minimizeHostFloat(canvas, id);
    canvas = toggleHostFloatMaximized(canvas, other);
    canvas = autoTileHostFloats(canvas, viewport);
    expect(floatWindowOf(canvas, id)?.minimized).toBe(false);
    expect(floatWindowOf(canvas, id)?.maximized).toBe(false);
    expect(floatWindowOf(canvas, id)?.locked).toBe(true);
    expect(floatWindowOf(canvas, other)?.maximized).toBe(false);
    expect(floatWindowOf(canvas, other)?.minimized).toBe(false);
    expectNoOverlap(canvas);
    for (const window of canvas.floats) {
      expect(window.x + window.width).toBeLessThanOrEqual(viewport.width);
      expect(window.y + window.height).toBeLessThanOrEqual(viewport.height);
    }
    expect(autoTileHostFloats(state(), viewport)).toEqual(state());
  });

  it('round-trips canvas mode, window flags and snap settings through storage and export', () => {
    let canvas = enterHostCanvasMode(defaultHostLayout(), viewport);
    canvas = setHostSnapSettings(canvas, { snapEdges: false, gridSize: 16 });
    const lockedId = canvas.floats[0]?.id;
    const minimizedId = canvas.floats[1]?.id;
    if (lockedId === undefined || minimizedId === undefined) throw new Error('missing windows');
    canvas = toggleHostFloatLocked(canvas, lockedId);
    canvas = minimizeHostFloat(canvas, minimizedId);
    canvas = saveHostSavedLayout(canvas, '自由画布');
    const savedId = canvas.savedLayouts[0]?.id;
    if (savedId === undefined) throw new Error('missing saved canvas layout');

    const reloaded = normalizeHostLayout(JSON.parse(serializeHostLayout(canvas)) as unknown);
    expect(reloaded.mode).toBe('canvas');
    expect(reloaded.snapEdges).toBe(false);
    expect(reloaded.gridSize).toBe(16);
    expect(floatWindowOf(reloaded, lockedId)?.locked).toBe(true);
    expect(floatWindowOf(reloaded, minimizedId)?.minimized).toBe(true);
    expect(reloaded.savedLayouts[0]?.snapshot.mode).toBe('canvas');

    const imported = importHostLayout(state(), exportHostLayout(canvas));
    expect(imported).not.toBeNull();
    expect(imported?.mode).toBe('canvas');
    expect(imported?.right).toEqual([]);
    expect(imported?.bottom).toEqual([]);
    expect(imported?.snapEdges).toBe(false);
    expect(imported?.gridSize).toBe(16);
    expect(floatWindowOf(imported ?? state(), lockedId)?.locked).toBe(true);
    expect(floatWindowOf(imported ?? state(), minimizedId)?.minimized).toBe(true);
    const restoredSaved = applyHostSavedLayout(imported ?? state(), savedId);
    expect(restoredSaved.mode).toBe('canvas');
    expect(restoredSaved.snapEdges).toBe(false);
    expect(restoredSaved.savedLayouts).toHaveLength(1);

    // Legacy snapshots default to dock mode with edge snapping and grid off.
    const legacy = normalizeHostLayout({
      v: 2,
      right: ['files'],
      bottom: [],
      activeRight: 'files',
      activeBottom: null,
      rightOpen: true,
      bottomOpen: false,
      preset: 'custom',
      sizes: { left: 248, right: 420, bottom: 190 },
    });
    expect(legacy.mode).toBe('dock');
    expect(legacy.snapEdges).toBe(true);
    expect(legacy.gridSize).toBe(0);

    // A malformed canvas snapshot with stray dock tabs folds them into free windows.
    const repaired = normalizeHostLayout({
      v: 2,
      preset: 'custom',
      mode: 'canvas',
      right: ['files'],
      bottom: ['terminal'],
      floats: [{ id: 'run', x: 100, y: 100, width: 400, height: 300, z: 1, locked: true }],
      sizes: { left: 248, right: 420, bottom: 190 },
    });
    expect(repaired.mode).toBe('canvas');
    expect(repaired.right).toEqual([]);
    expect(repaired.bottom).toEqual([]);
    expect(repaired.floats.map((window) => window.id).sort()).toEqual(['files', 'run', 'terminal']);
    expect(floatWindowOf(repaired, 'run')).toMatchObject({ x: 100, y: 100, locked: true });
    expect(repaired.floats.map((window) => window.z)).toEqual([1, 2, 3]);

    // Apply preset leaves canvas mode; saved layouts survive the exit.
    const preset = applyHostPreset(restoredSaved, 'focus');
    expect(preset.mode).toBe('dock');
    expect(preset.floats).toEqual([]);
    expect(preset.savedLayouts).toHaveLength(1);
  });
});
