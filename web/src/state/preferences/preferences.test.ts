import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  DEFAULT_BUSY_ENTER,
  DEFAULT_LINK_OPENING,
  DEFAULT_PROCESS,
  PREFERENCES_STORAGE_KEY,
  createPreferencesStore,
  defaultPreferencesState,
  detailForJump,
  loadPreferences,
  normalizeProcess,
  normalizeWorkspaceFolders,
  preferencesStore,
} from './preferences';

class MemoryStorage implements Storage {
  private map = new Map<string, string>();
  get length(): number {
    return this.map.size;
  }
  clear(): void {
    this.map.clear();
  }
  getItem(key: string): string | null {
    return this.map.get(key) ?? null;
  }
  key(index: number): string | null {
    return [...this.map.keys()][index] ?? null;
  }
  removeItem(key: string): void {
    this.map.delete(key);
  }
  setItem(key: string, value: string): void {
    this.map.set(key, value);
  }
}

describe('preferences', () => {
  it('认不出来的档位回落默认，不猜', () => {
    expect(normalizeProcess('verbose')).toBe('verbose');
    expect(normalizeProcess('loud')).toBe(DEFAULT_PROCESS);
    expect(normalizeProcess(null)).toBe(DEFAULT_PROCESS);
    expect(normalizeProcess(3)).toBe(DEFAULT_PROCESS);
  });

  it('精简档跳到聊天行时抬到标准，其余档不动', () => {
    expect(detailForJump('brief')).toBe('standard');
    expect(detailForJump('standard')).toBe('standard');
    expect(detailForJump('verbose')).toBe('verbose');
  });

  it('没有存储时读默认，存了就读回来', () => {
    const storage = new MemoryStorage();
    expect(loadPreferences(storage)).toEqual(defaultPreferencesState());
    storage.setItem(PREFERENCES_STORAGE_KEY, JSON.stringify({ process: 'brief' }));
    const loaded = loadPreferences(storage);
    expect(loaded.process).toBe('brief');
    expect(loaded.busyEnter).toBe(DEFAULT_BUSY_ENTER);
    expect(loaded.linkOpening).toBe(DEFAULT_LINK_OPENING);
  });

  it('坏 JSON 与坏形状都回落默认，不抛', () => {
    const storage = new MemoryStorage();
    storage.setItem(PREFERENCES_STORAGE_KEY, '{not json');
    expect(loadPreferences(storage).process).toBe(DEFAULT_PROCESS);
    storage.setItem(PREFERENCES_STORAGE_KEY, '[]');
    expect(loadPreferences(storage).process).toBe(DEFAULT_PROCESS);
    storage.setItem(PREFERENCES_STORAGE_KEY, JSON.stringify({ process: 'nope' }));
    expect(loadPreferences(storage).process).toBe(DEFAULT_PROCESS);
  });

  it('改档会通知订阅者并落盘，快照身份跟着变', () => {
    const storage = new MemoryStorage();
    const store = createPreferencesStore(storage);
    const before = store.getSnapshot();
    const seen = vi.fn();
    const off = store.subscribe(seen);
    store.setProcess('verbose');
    expect(seen).toHaveBeenCalledTimes(1);
    expect(store.getSnapshot()).not.toBe(before);
    expect(store.getSnapshot().process).toBe('verbose');
    expect(JSON.parse(storage.getItem(PREFERENCES_STORAGE_KEY) ?? '{}').process).toBe('verbose');
    off();
    store.setProcess('brief');
    expect(seen).toHaveBeenCalledTimes(1);
  });

  it('设成同一档不通知也不换快照', () => {
    const store = createPreferencesStore(new MemoryStorage());
    const before = store.getSnapshot();
    const seen = vi.fn();
    store.subscribe(seen);
    store.setProcess(DEFAULT_PROCESS);
    expect(seen).not.toHaveBeenCalled();
    expect(store.getSnapshot()).toBe(before);
  });

  it('坏掉的新字段回落默认，旧的工作台/模型默认值被丢弃', () => {
    const storage = new MemoryStorage();
    storage.setItem(
      PREFERENCES_STORAGE_KEY,
      JSON.stringify({
        process: 'verbose',
        busyEnter: 'explode',
        linkOpening: 'teleport',
        notifyOnComplete: 'yes',
        newSession: {
          workbench: 'coder',
          model: 'deepseek-v4',
          approve: 'always',
          rememberWorkspace: 'yes',
        },
      }),
    );
    const loaded = loadPreferences(storage);
    expect(loaded.process).toBe('verbose');
    expect(loaded.busyEnter).toBe(DEFAULT_BUSY_ENTER);
    expect(loaded.linkOpening).toBe(DEFAULT_LINK_OPENING);
    expect(loaded.notifyOnComplete).toBe(false);
    expect(loaded.newSession).toEqual({
      approve: 'always',
      rememberWorkspace: false,
      lastWorkspace: '',
    });
    expect('workbench' in loaded.newSession).toBe(false);
    expect('model' in loaded.newSession).toBe(false);
  });

  it('记住工作区只在开关打开时写入，并且会去空白', () => {
    const store = createPreferencesStore(new MemoryStorage());
    store.rememberWorkspace('  E:\\work\\one  ');
    expect(store.getSnapshot().newSession.lastWorkspace).toBe('');
    store.setNewSession({ rememberWorkspace: true });
    store.rememberWorkspace('  E:\\work\\one  ');
    expect(store.getSnapshot().newSession.lastWorkspace).toBe('E:\\work\\one');
    const before = store.getSnapshot();
    const seen = vi.fn();
    store.subscribe(seen);
    store.rememberWorkspace('E:\\work\\one');
    expect(seen).not.toHaveBeenCalled();
    expect(store.getSnapshot()).toBe(before);
  });

  it('工作区登记去空白、去重，空目录也会保留', () => {
    expect(normalizeWorkspaceFolders(['  E:\\work\\one  ', 'E:\\work\\one', '', 3, null])).toEqual([
      'E:\\work\\one',
    ]);
    const storage = new MemoryStorage();
    const store = createPreferencesStore(storage);
    const before = store.getSnapshot();
    store.rememberWorkspaceFolder('  ');
    expect(store.getSnapshot()).toBe(before);
    store.rememberWorkspaceFolder('E:\\work\\empty');
    expect(store.getSnapshot().workspaceFolders).toEqual(['E:\\work\\empty']);
    store.rememberWorkspaceFolder('E:\\work\\empty');
    expect(store.getSnapshot().workspaceFolders).toEqual(['E:\\work\\empty']);
    store.rememberWorkspaceFolder('E:\\work\\two');
    expect(store.getSnapshot().workspaceFolders).toEqual(['E:\\work\\empty', 'E:\\work\\two']);
    store.forgetWorkspaceFolder('E:\\work\\empty');
    expect(store.getSnapshot().workspaceFolders).toEqual(['E:\\work\\two']);
    expect(JSON.parse(storage.getItem(PREFERENCES_STORAGE_KEY) ?? '{}').workspaceFolders).toEqual([
      'E:\\work\\two',
    ]);
    store.setNewSession({ rememberWorkspace: true });
    store.rememberWorkspace('E:\\work\\two');
    store.forgetWorkspaceFolder('E:\\work\\two');
    expect(store.getSnapshot().newSession.lastWorkspace).toBe('');
  });

  it('旧偏好没有工作区数组时回落空数组，坏项被丢弃', () => {
    const storage = new MemoryStorage();
    storage.setItem(PREFERENCES_STORAGE_KEY, JSON.stringify({ process: 'brief' }));
    expect(loadPreferences(storage).workspaceFolders).toEqual([]);
    storage.setItem(
      PREFERENCES_STORAGE_KEY,
      JSON.stringify({ workspaceFolders: ['E:\\one', 'E:\\one', 7, '  '] }),
    );
    expect(loadPreferences(storage).workspaceFolders).toEqual(['E:\\one']);
  });

  it('工作区标题跟着登记走，移除后清掉；再次打开会从移除表里回来', () => {
    const store = createPreferencesStore(new MemoryStorage());
    store.rememberWorkspaceFolder('E:\\work\\one');
    store.renameWorkspaceFolder('E:\\work\\one', '  One workspace  ');
    expect(store.getSnapshot().workspaceTitles).toEqual({ 'E:\\work\\one': 'One workspace' });
    store.forgetWorkspaceFolder('E:\\work\\one');
    expect(store.getSnapshot().workspaceFolders).toEqual([]);
    expect(store.getSnapshot().workspaceTitles).toEqual({});
    expect(store.getSnapshot().removedWorkspaceFolders).toEqual(['E:\\work\\one']);
    store.rememberWorkspaceFolder('E:\\work\\one');
    expect(store.getSnapshot().workspaceFolders).toEqual(['E:\\work\\one']);
    expect(store.getSnapshot().removedWorkspaceFolders).toEqual([]);
  });

  it('给尚未登记的工作区起名时自动登记，避免标题丢在会话派生目录上', () => {
    const store = createPreferencesStore(new MemoryStorage());
    store.renameWorkspaceFolder('E:\\work\\derived', 'Derived');
    expect(store.getSnapshot().workspaceFolders).toEqual(['E:\\work\\derived']);
    expect(store.getSnapshot().workspaceTitles).toEqual({ 'E:\\work\\derived': 'Derived' });
  });

  it('侧栏视图选项只接受已知值，坏值回落默认', () => {    const storage = new MemoryStorage();
    storage.setItem(
      PREFERENCES_STORAGE_KEY,
      JSON.stringify({ sidebarGroupBy: 'tree', sidebarArchived: 'nope' }),
    );
    const loaded = loadPreferences(storage);
    expect(loaded.sidebarGroupBy).toBe('flat');
    expect(loaded.sidebarArchived).toBe('hide');
    const store = createPreferencesStore(storage);
    store.setSidebarGroupBy('flat');
    store.setSidebarArchived('only');
    expect(store.getSnapshot().sidebarGroupBy).toBe('flat');
    expect(store.getSnapshot().sidebarArchived).toBe('only');
    expect(JSON.parse(storage.getItem(PREFERENCES_STORAGE_KEY) ?? '{}').sidebarGroupBy).toBe('flat');
  });

  it('通知开关与链接去向都会发布新快照', () => {
    const store = createPreferencesStore(new MemoryStorage());
    const seen = vi.fn();
    store.subscribe(seen);
    store.setNotify('complete', true);
    store.setLinkOpening('sidebar');
    expect(store.getSnapshot().notifyOnComplete).toBe(true);
    expect(store.getSnapshot().linkOpening).toBe('sidebar');
    expect(seen).toHaveBeenCalledTimes(2);
  });

  it('reset 回到默认档', () => {
    const store = createPreferencesStore(new MemoryStorage());
    store.setProcess('brief');
    store.rememberWorkspaceFolder('E:\\work\\one');
    store.reset();
    expect(store.getSnapshot().process).toBe(DEFAULT_PROCESS);
    expect(store.getSnapshot().workspaceFolders).toEqual([]);
  });

  it('存储写不进去时，这次会话里的选择仍然生效', () => {
    const storage = new MemoryStorage();
    storage.setItem = () => {
      throw new Error('quota');
    };
    const store = createPreferencesStore(storage);
    store.setProcess('brief');
    expect(store.getSnapshot().process).toBe('brief');
  });
});

describe('preferencesStore 单例', () => {
  afterEach(() => {
    localStorage.clear();
  });

  it('两次拿到的是同一份，设置页与转录不会互相覆盖', () => {
    const a = preferencesStore();
    const b = preferencesStore();
    expect(a).toBe(b);
    a.setProcess('verbose');
    expect(b.getSnapshot().process).toBe('verbose');
    a.reset();
  });
});
