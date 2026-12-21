// 宿主布局是纯状态机：不挂 React、不碰 DOM，所以拖拽、预设、持久化都能在
// 这里直接测。面板内容是否渲染是另一层（浏览器验收），两件事不混。
import { describe, expect, it } from 'vitest';
import {
  HOST_DEFAULT_SIZES,
  HOST_PANEL_IDS,
  HOST_STORAGE_KEY,
  applyHostPreset,
  applyHostSavedLayout,
  closeHostPanel,
  defaultHostLayout,
  deleteHostSavedLayout,
  exportHostLayout,
  floatHostPanel,
  floatWindowOf,
  focusHostFloat,
  importHostLayout,
  loadHostLayout,
  moveHostFloat,
  moveHostPanel,
  normalizeHostLayout,
  openHostPanel,
  placementOfPanel,
  renameHostSavedLayout,
  saveHostLayout,
  saveHostSavedLayout,
  serializeHostLayout,
  setHostActive,
  setHostPanelPlacement,
  setHostSizes,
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
