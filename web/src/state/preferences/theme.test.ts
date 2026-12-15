import { describe, expect, it } from 'vitest';

import {
  DEFAULT_FONT_SIZE,
  DEFAULT_FONT_SIZES,
  DEFAULT_MOTION,
  DEFAULT_PREFERENCE,
  FONT_SIZE_MAX,
  FONT_SIZE_MIN,
  THEME_STORAGE_KEY,
  applyTheme,
  clampFontSize,
  createThemeStore,
  defaultThemeState,
  loadTheme,
  normalizeThemeState,
  resolve,
  saveTheme,
} from './theme';

/** 一个最小的内存 Storage，避免测试之间共享 jsdom 的 localStorage。 */
function memoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length(): number {
      return map.size;
    },
    clear(): void {
      map.clear();
    },
    getItem(key: string): string | null {
      return map.has(key) ? (map.get(key) as string) : null;
    },
    key(index: number): string | null {
      return Array.from(map.keys())[index] ?? null;
    },
    removeItem(key: string): void {
      map.delete(key);
    },
    setItem(key: string, value: string): void {
      map.set(key, String(value));
    },
  };
}

describe('resolve', () => {
  it('显式 light 不理会系统暗色', () => {
    expect(resolve('light', false)).toBe('light');
    expect(resolve('light', true)).toBe('light');
  });

  it('显式 dark 不理会系统亮色', () => {
    expect(resolve('dark', false)).toBe('dark');
    expect(resolve('dark', true)).toBe('dark');
  });

  it('system 跟随系统', () => {
    expect(resolve('system', true)).toBe('dark');
    expect(resolve('system', false)).toBe('light');
  });

  it('anime 是固定主题，不跟系统走', () => {
    expect(resolve('anime', true)).toBe('anime');
    expect(resolve('anime', false)).toBe('anime');
  });
});

describe('clampFontSize', () => {
  it('低于下限夹到 10', () => {
    expect(clampFontSize(FONT_SIZE_MIN - 5)).toBe(FONT_SIZE_MIN);
    expect(clampFontSize(-100)).toBe(FONT_SIZE_MIN);
  });

  it('高于上限夹到 22', () => {
    expect(clampFontSize(FONT_SIZE_MAX + 5)).toBe(FONT_SIZE_MAX);
    expect(clampFontSize(999)).toBe(FONT_SIZE_MAX);
  });

  it('区间内保留并取整', () => {
    expect(clampFontSize(14)).toBe(14);
    expect(clampFontSize(14.6)).toBe(15);
  });

  it('非有限数回落默认值', () => {
    expect(clampFontSize(Number.NaN)).toBe(DEFAULT_FONT_SIZE);
    expect(clampFontSize(Number.POSITIVE_INFINITY)).toBe(DEFAULT_FONT_SIZE);
  });
});

describe('默认状态', () => {
  it('没有存储记录时偏好为 system、字号取默认', () => {
    const state = loadTheme(memoryStorage());
    expect(state.preference).toBe(DEFAULT_PREFERENCE);
    expect(state.preference).toBe('system');
    expect(state.fontSizes).toEqual(DEFAULT_FONT_SIZES);
    expect(state.motion).toBe(DEFAULT_MOTION);
  });

  it('坏数据不抛错，回落默认', () => {
    const storage = memoryStorage();
    storage.setItem(THEME_STORAGE_KEY, '{ not json');
    expect(loadTheme(storage).preference).toBe(DEFAULT_PREFERENCE);

    storage.setItem(THEME_STORAGE_KEY, JSON.stringify({ preference: 'purple', fontSizes: { text: 999 } }));
    const normalized = loadTheme(storage);
    expect(normalized.preference).toBe(DEFAULT_PREFERENCE);
    expect(normalized.fontSizes.text).toBe(FONT_SIZE_MAX);
  });

  it('读取旧版单数 fontSize，避免升级后字号被重置', () => {
    const storage = memoryStorage();
    storage.setItem(
      THEME_STORAGE_KEY,
      JSON.stringify({ preference: 'anime', fontSize: { text: 18, code: 15, terminal: 17 } }),
    );
    expect(loadTheme(storage)).toEqual({
      preference: 'anime',
      fontSizes: { text: 18, code: 15, terminal: 17 },
      motion: DEFAULT_MOTION,
    });
  });
});

describe('持久化', () => {
  it('saveTheme 之后 loadTheme 能原样读回', () => {
    const storage = memoryStorage();
    const state = {
      preference: 'dark' as const,
      fontSizes: { text: 18, code: 12, terminal: 15 },
      motion: 'reduced' as const,
    };
    saveTheme(state, storage);
    expect(loadTheme(storage)).toEqual(state);
  });

  it('store 的改动会被写入存储，新 store 能读回', () => {
    const storage = memoryStorage();
    const store = createThemeStore(storage);
    store.setPreference('light');
    store.setFontSize('code', 40);

    const reopened = createThemeStore(storage);
    expect(reopened.get().preference).toBe('light');
    expect(reopened.get().fontSizes.code).toBe(FONT_SIZE_MAX);
  });

  it('reset 恢复默认并持久化', () => {
    const storage = memoryStorage();
    const store = createThemeStore(storage);
    store.setPreference('dark');
    store.reset();
    expect(loadTheme(storage)).toEqual(defaultThemeState());
  });

  it('动态效果强度会落盘并在新 store 里读回', () => {
    const storage = memoryStorage();
    const store = createThemeStore(storage);
    store.setMotion('reduced');
    expect(store.get().motion).toBe('reduced');
    expect(createThemeStore(storage).get().motion).toBe('reduced');
    store.setMotion('off');
    expect(loadTheme(storage).motion).toBe('off');
  });
});

describe('normalizeThemeState', () => {
  it('缺字段时用默认值补齐', () => {
    expect(normalizeThemeState({})).toEqual(defaultThemeState());
    expect(normalizeThemeState(null)).toEqual(defaultThemeState());
  });
});

describe('applyTheme', () => {
  it('把解析后的主题写到 html data-theme，并同步字号变量', () => {
    applyTheme(
      { preference: 'system', fontSizes: { text: 12, code: 10, terminal: 16 }, motion: 'full' },
      { document, matchMedia: () => ({ matches: true }) as MediaQueryList },
    );
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(document.documentElement.dataset.motion).toBe('full');
    expect(document.documentElement.style.getPropertyValue('--haijiawe-font-size-text')).toBe('12px');
    expect(document.documentElement.style.getPropertyValue('--haijiawe-font-size-terminal')).toBe('16px');
  });

  it('anime 直接写到 data-theme，不经过系统亮暗', () => {
    applyTheme(
      { preference: 'anime', fontSizes: DEFAULT_FONT_SIZES, motion: 'off' },
      { document, matchMedia: () => ({ matches: true }) as MediaQueryList },
    );
    expect(document.documentElement.dataset.theme).toBe('anime');
    expect(document.documentElement.dataset.motion).toBe('off');
  });
});
