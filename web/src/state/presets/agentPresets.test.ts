import { describe, expect, it, vi } from 'vitest';
import {
  H_AGENT_PRESETS_STORAGE_KEY,
  MAX_AGENT_PRESETS,
  createAgentPresetsStore,
  loadAgentPresets,
} from './agentPresets';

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

const input = {
  name: '写小说',
  description: '长篇连载',
  workbench: 'writing',
  model: 'deepseek-v4',
};

describe('agent presets', () => {
  it('没有存储、坏 JSON、坏形状都回落空表，不抛', () => {
    expect(loadAgentPresets(null)).toEqual({ presets: [], defaultId: null });
    const storage = new MemoryStorage();
    expect(loadAgentPresets(storage)).toEqual({ presets: [], defaultId: null });
    storage.setItem(H_AGENT_PRESETS_STORAGE_KEY, '{not json');
    expect(loadAgentPresets(storage)).toEqual({ presets: [], defaultId: null });
    storage.setItem(H_AGENT_PRESETS_STORAGE_KEY, '[]');
    expect(loadAgentPresets(storage)).toEqual({ presets: [], defaultId: null });
    storage.setItem(H_AGENT_PRESETS_STORAGE_KEY, JSON.stringify({ presets: [null, 3, {}] }));
    expect(loadAgentPresets(storage)).toEqual({ presets: [], defaultId: null });
  });

  it('读回时去重、丢掉坏条目，默认落空就选第一个', () => {
    const storage = new MemoryStorage();
    storage.setItem(H_AGENT_PRESETS_STORAGE_KEY, JSON.stringify({
      presets: [
        { id: 'a', name: '甲', workbench: 'general', description: '一', model: 'm1' },
        { id: 'a', name: '重复', workbench: 'coding' },
        { id: 'b', name: '', workbench: 'coding' },
        { id: 'c', name: '丙', workbench: 'writing' },
      ],
      defaultId: 'missing',
    }));
    const state = loadAgentPresets(storage);
    expect(state.presets.map((preset) => preset.id)).toEqual(['a', 'c']);
    expect(state.presets[0]).toMatchObject({ name: '甲', description: '一', model: 'm1' });
    expect(state.defaultId).toBe('a');
  });

  it('创建会裁剪首尾空白、默认第一枚，并落盘通知', () => {
    const storage = new MemoryStorage();
    let at = 100;
    const ids = ['p1', 'p2'];
    const store = createAgentPresetsStore({ storage, now: () => at, id: () => ids.shift() ?? 'x' });
    const before = store.getSnapshot();
    const seen = vi.fn();
    store.subscribe(seen);

    const created = store.create({ ...input, name: '  写小说  ', description: '  长篇  ' });
    expect(created).toMatchObject({ id: 'p1', name: '写小说', description: '长篇', createdAt: 100 });
    expect(store.getSnapshot()).not.toBe(before);
    expect(store.getSnapshot().defaultId).toBe('p1');
    expect(seen).toHaveBeenCalledTimes(1);
    expect(JSON.parse(storage.getItem(H_AGENT_PRESETS_STORAGE_KEY) ?? '{}').presets).toHaveLength(1);

    at = 200;
    const second = store.create({ ...input, name: '写代码', workbench: 'coding' });
    expect(second?.id).toBe('p2');
    expect(store.getSnapshot().defaultId).toBe('p1');
  });

  it('名字或工作台为空时不创建，达到上限也不创建', () => {
    const store = createAgentPresetsStore({ storage: new MemoryStorage(), id: () => 'p' });
    expect(store.create({ ...input, name: '   ' })).toBeNull();
    expect(store.create({ ...input, workbench: '  ' })).toBeNull();
    for (let index = 0; index < MAX_AGENT_PRESETS; index += 1) {
      expect(store.create({ ...input, name: `预设 ${index}` })).not.toBeNull();
    }
    expect(store.create({ ...input, name: '多出来的' })).toBeNull();
    expect(store.getSnapshot().presets).toHaveLength(MAX_AGENT_PRESETS);
  });

  it('更新保留 id 与创建时间，未知 id 返回 null', () => {
    let at = 100;
    const store = createAgentPresetsStore({ storage: new MemoryStorage(), now: () => at, id: () => 'p1' });
    store.create(input);
    at = 300;
    const next = store.update('p1', {
      name: '写长篇',
      description: '新说明',
      workbench: 'writing',
      model: '',
    });
    expect(next).toMatchObject({
      id: 'p1',
      name: '写长篇',
      description: '新说明',
      model: '',
      createdAt: 100,
      updatedAt: 300,
    });
    expect(store.update('missing', input)).toBeNull();
    expect(store.update('p1', { ...input, name: ' ' })).toBeNull();
  });

  it('删除默认预设后顺延到下一枚；删光就清空默认', () => {
    const ids = ['a', 'b'];
    const store = createAgentPresetsStore({ storage: new MemoryStorage(), id: () => ids.shift() ?? 'x' });
    store.create({ ...input, name: '甲' });
    store.create({ ...input, name: '乙' });
    expect(store.getSnapshot().defaultId).toBe('a');

    expect(store.remove('a')).toBe(true);
    expect(store.getSnapshot().defaultId).toBe('b');
    expect(store.remove('missing')).toBe(false);
    expect(store.remove('b')).toBe(true);
    expect(store.getSnapshot().defaultId).toBeNull();
  });

  it('设默认只接受存在的 id；设成同一个不通知', () => {
    const store = createAgentPresetsStore({ storage: new MemoryStorage(), id: () => 'a' });
    store.create(input);
    const seen = vi.fn();
    store.subscribe(seen);
    expect(store.setDefault('a')).toBe(true);
    expect(seen).not.toHaveBeenCalled();
    expect(store.setDefault('missing')).toBe(false);
  });

  it('reset 清空快照并移除存储键', () => {
    const storage = new MemoryStorage();
    const store = createAgentPresetsStore({ storage, id: () => 'a' });
    store.create(input);
    store.reset();
    expect(store.getSnapshot()).toEqual({ presets: [], defaultId: null });
    expect(storage.getItem(H_AGENT_PRESETS_STORAGE_KEY)).toBeNull();
  });

  it('存储写不进去时，内存里的预设仍然生效', () => {
    const storage = new MemoryStorage();
    storage.setItem = () => {
      throw new Error('quota');
    };
    const store = createAgentPresetsStore({ storage, id: () => 'a' });
    expect(store.create(input)).not.toBeNull();
    expect(store.getSnapshot().presets).toHaveLength(1);
  });
});
