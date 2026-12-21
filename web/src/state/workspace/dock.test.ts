import { beforeEach, describe, expect, it, vi } from 'vitest';
import { DockStore, defaultDockForPack, isDockTab, withGlobalDockTabs, type DockStorage } from './dock';

beforeEach(() => {
  // Legacy tests use the real storage-backed constructor and reuse session ids.
  // A previous test's saved dock must not be read as this test's first state.
  window.localStorage.clear();
});

function memoryStorage(): DockStorage {
  const values = new Map<string, string>();
  return {
    read: (key) => values.get(key) ?? null,
    write: (key, value) => {
      values.set(key, value);
    },
  };
}

describe('defaultDockForPack', () => {
  it('opens the declared dock when it is one of the tabs', () => {
    expect(defaultDockForPack({ dock: 'terminal', tabs: ['files', 'terminal'] })).toEqual({
      open: true,
      active: 'terminal',
      fullscreen: false,
    });
  });

  it('can open the plan panel when the pack lists it', () => {
    expect(defaultDockForPack({ dock: 'plan', tabs: ['files', 'plan'] })).toEqual({
      open: true,
      active: 'plan',
      fullscreen: false,
    });
  });

  it('is closed when dock is none', () => {
    expect(defaultDockForPack({ dock: 'none', tabs: ['files'] })).toEqual({
      open: false,
      active: 'files',
      fullscreen: false,
    });
  });

  it('is closed when dock names a tab this workbench does not declare', () => {
    expect(defaultDockForPack({ dock: 'manuscript', tabs: ['files', 'terminal'] })).toEqual({
      open: false,
      active: 'files',
      fullscreen: false,
    });
  });

  it('treats an illegal dock value like none', () => {
    expect(defaultDockForPack({ dock: 'bogus', tabs: ['files', 'bogus'] })).toEqual({
      open: false,
      active: 'files',
      fullscreen: false,
    });
  });

  it('is pure: same input yields an equal but fresh object', () => {
    const a = defaultDockForPack({ dock: 'files', tabs: ['files'] });
    const b = defaultDockForPack({ dock: 'files', tabs: ['files'] });
    expect(a).not.toBe(b);
    expect(a).toEqual(b);
  });
});

describe('withGlobalDockTabs', () => {
  it('puts the plan after the first page, presents and details next, and the browser and desktop last', () => {
    expect(withGlobalDockTabs(['files', 'terminal'])).toEqual([
      'files',
      'plan',
      'presents',
      'details',
      'terminal',
      'browser',
      'desktop',
    ]);
    expect(withGlobalDockTabs(['manuscript', 'files'])).toEqual([
      'manuscript',
      'plan',
      'presents',
      'details',
      'files',
      'browser',
      'desktop',
    ]);
    expect(withGlobalDockTabs(['files', 'browser', 'plan', 'terminal'])).toEqual([
      'files',
      'browser',
      'plan',
      'presents',
      'details',
      'terminal',
      'desktop',
    ]);
  });
});

describe('DockStore', () => {
  it('keeps per-session state and hands back an identity-stable snapshot', () => {
    const store = new DockStore();
    const first = store.getSnapshot('s1');
    expect(store.getSnapshot('s1')).toBe(first);

    store.setActive('s1', 'terminal');
    const second = store.getSnapshot('s1');
    expect(second).not.toBe(first);
    expect(second.active).toBe('terminal');

    // Another session is its own state.
    expect(store.getSnapshot('s2')).not.toBe(second);
  });

  it('keeps the same object when a setter is a no-op', () => {
    const store = new DockStore();
    store.setActive('s1', 'files');
    const first = store.getSnapshot('s1');
    store.setActive('s1', 'files');
    expect(store.getSnapshot('s1')).toBe(first);
  });

  it('notifies subscribers and stops after unsubscribe', () => {
    const store = new DockStore();
    const listener = vi.fn();
    const off = store.subscribe(listener);

    store.setOpen('s1', true);
    expect(listener).toHaveBeenCalledTimes(1);

    off();
    store.setOpen('s1', false);
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it('applies the pack only the first time it sees a session', () => {
    const store = new DockStore();
    store.applyPack('s1', { dock: 'terminal', tabs: ['files', 'terminal'] });
    expect(store.getSnapshot('s1')).toEqual({ open: true, active: 'terminal', fullscreen: false });

    // A later pack for the same session must not move the user's view.
    store.applyPack('s1', { dock: 'files', tabs: ['files', 'terminal'] });
    expect(store.getSnapshot('s1').active).toBe('terminal');
  });

  it('never lets a pack overwrite a manual choice made first', () => {
    const store = new DockStore();
    store.setActive('s1', 'manuscript');
    store.applyPack('s1', { dock: 'terminal', tabs: ['files', 'terminal'] });
    expect(store.getSnapshot('s1').active).toBe('manuscript');
  });

  it('leaves other sessions untouched when one changes', () => {
    const store = new DockStore();
    store.applyPack('a', { dock: 'files', tabs: ['files'] });
    store.applyPack('b', { dock: 'terminal', tabs: ['terminal'] });
    store.setOpen('a', false);
    expect(store.getSnapshot('b')).toEqual({ open: true, active: 'terminal', fullscreen: false });
  });

  it('setFullscreen and setOpen record their fields independently', () => {
    const store = new DockStore();
    store.applyPack('s1', { dock: 'files', tabs: ['files'] });
    store.setFullscreen('s1', true);
    store.setOpen('s1', false);
    expect(store.getSnapshot('s1')).toEqual({ open: false, active: 'files', fullscreen: true });
  });

  it('restores open and active from storage, and the pack cannot take them back', () => {
    const storage = memoryStorage();
    const first = new DockStore(storage);
    first.setActive('s1', 'terminal');
    first.setOpen('s1', true);

    const reopened = new DockStore(storage);
    expect(reopened.isInitialized('s1')).toBe(true);
    expect(reopened.getSnapshot('s1')).toEqual({
      open: true,
      active: 'terminal',
      fullscreen: false,
    });

    reopened.applyPack('s1', { dock: 'files', tabs: ['files', 'terminal'] });
    expect(reopened.getSnapshot('s1').active).toBe('terminal');
  });

  it('keeps fullscreen transient across a reload', () => {
    const storage = memoryStorage();
    const first = new DockStore(storage);
    first.setFullscreen('s1', true);
    expect(first.getSnapshot('s1').fullscreen).toBe(true);

    const reopened = new DockStore(storage);
    expect(reopened.getSnapshot('s1').fullscreen).toBe(false);
  });

  it('ignores a malformed saved payload and lets the pack initialize the session', () => {
    const storage = memoryStorage();
    storage.write('h-agent.dock.s1', '{not json');
    const store = new DockStore(storage);
    store.applyPack('s1', { dock: 'terminal', tabs: ['files', 'terminal'] });
    expect(store.getSnapshot('s1')).toEqual({ open: true, active: 'terminal', fullscreen: false });
  });

  it('accepts plugin-contributed right dock tabs and persists them', () => {
    expect(isDockTab('plugin:subscription-hub:hub')).toBe(true);
    expect(isDockTab('plugin:subscription-hub:')).toBe(false);
    expect(isDockTab('plugin:Bad Id:hub')).toBe(false);
    // A pack cannot declare a plugin tab before plugins load.
    expect(defaultDockForPack({ dock: 'plugin:subscription-hub:hub', tabs: ['plugin:subscription-hub:hub'] }))
      .toEqual({ open: false, active: 'files', fullscreen: false });

    const storage = memoryStorage();
    const store = new DockStore(storage);
    store.setActive('s1', 'plugin:subscription-hub:hub');
    store.setOpen('s1', true);
    expect(store.getSnapshot('s1').active).toBe('plugin:subscription-hub:hub');

    const reopened = new DockStore(storage);
    expect(reopened.getSnapshot('s1')).toEqual({
      open: true,
      active: 'plugin:subscription-hub:hub',
      fullscreen: false,
    });
  });
});
