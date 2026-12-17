// 主题偏好与字号：纯逻辑 + 一个可持久化的偏好 store，外加把结果落到 DOM 的初始化。
//
// 与 DSH 的 dsh-client-ui-theme/theme-settings.ts 对齐：preference 取 light/dark/system
// （默认 system），另加一个显式的 anime（二次元）。light/dark/system 仍按系统解析；
// anime 是固定主题，不跟系统走。字号夹在 10..22，三个角色 text/code/terminal 各自独立。
// 偏好持久化在 localStorage 的 'h-agent.ui-theme' 键下（JSON）；读不到合法值就回落默认，
// 绝不因为一段坏数据让界面起不来。

/** 用户选择的主题偏好：固定亮、固定暗、跟随系统，或二次元。 */
export type ThemePreference = 'light' | 'dark' | 'system' | 'anime';

/** 偏好解析后真正生效的主题。 */
export type ResolvedTheme = 'light' | 'dark' | 'anime';

/** 二次元星海的动态强度；对其它主题不起作用，但偏好本身仍保存。 */
export type MotionPreference = 'full' | 'reduced' | 'off';

export const MOTION_PREFERENCES: readonly MotionPreference[] = ['full', 'reduced', 'off'];

export const DEFAULT_MOTION: MotionPreference = 'full';

/** 三个可独立调字号的角色：正文、代码、终端。 */
export type FontRole = 'text' | 'code' | 'terminal';

/** 全部合法偏好，顺序即界面呈现顺序。 */
export const THEME_PREFERENCES: readonly ThemePreference[] = ['light', 'dark', 'system', 'anime'];

/** 无任何持久化记录时的默认偏好。 */
export const DEFAULT_PREFERENCE: ThemePreference = 'system';

/** 全部字号角色。 */
export const FONT_ROLES: readonly FontRole[] = ['text', 'code', 'terminal'];

/** 字号下限（px）。 */
export const FONT_SIZE_MIN = 10;

/** 字号上限（px）。 */
export const FONT_SIZE_MAX = 22;

/** 正文缺省字号（px），与 DSH 的 DEFAULT_FONT_SIZE 一致。 */
export const DEFAULT_FONT_SIZE = 14;

/** 三个角色的缺省字号（px）。 */
export const DEFAULT_FONT_SIZES: Readonly<Record<FontRole, number>> = Object.freeze({
  text: 14,
  code: 11,
  terminal: 13,
});

/** localStorage 里承载整份主题偏好的键（命名空间即 h-agent.ui-theme）。 */
export const THEME_STORAGE_KEY = 'h-agent.ui-theme';

/** 每个角色对应的 CSS 自定义属性名，直接写在 <html> 上供样式消费。 */
export const FONT_SIZE_VARS: Readonly<Record<FontRole, string>> = Object.freeze({
  text: '--h-agent-font-size-text',
  code: '--h-agent-font-size-code',
  terminal: '--h-agent-font-size-terminal',
});

/** 一份完整的主题状态：偏好 + 三角色字号 + 星海动态强度。 */
export interface ThemeState {
  preference: ThemePreference;
  fontSizes: Readonly<Record<FontRole, number>>;
  motion: MotionPreference;
}

/**
 * 把偏好解析成实际主题。system 时跟随 systemDark。
 * @param preference - 用户偏好。
 * @param systemDark - 系统当前是否处于暗色。
 * @returns 生效的亮或暗。
 */
export function resolve(preference: ThemePreference, systemDark: boolean): ResolvedTheme {
  if (preference === 'anime') return 'anime';
  if (preference === 'light') return 'light';
  if (preference === 'dark') return 'dark';
  return systemDark ? 'dark' : 'light';
}

/**
 * 把任意数字夹到 10..22 并取整；非有限数回落正文默认值。
 * @param px - 候选字号。
 * @returns 落在合法区间内的整数。
 */
export function clampFontSize(px: number): number {
  if (!Number.isFinite(px)) return DEFAULT_FONT_SIZE;
  return Math.min(FONT_SIZE_MAX, Math.max(FONT_SIZE_MIN, Math.round(px)));
}

/**
 * 判断一个值是否是合法偏好（用于跨越存储/边界时的收窄）。
 * @param value - 待判定值。
 * @returns 是否是 light/dark/system/anime 之一。
 */
export function isThemePreference(value: unknown): value is ThemePreference {
  return value === 'light' || value === 'dark' || value === 'system' || value === 'anime';
}

export function isMotionPreference(value: unknown): value is MotionPreference {
  return value === 'full' || value === 'reduced' || value === 'off';
}

/** 返回一份全新、可安全修改的默认状态。 */
export function defaultThemeState(): ThemeState {
  return { preference: DEFAULT_PREFERENCE, fontSizes: { ...DEFAULT_FONT_SIZES }, motion: DEFAULT_MOTION };
}

/**
 * 把任意解析结果（如 JSON.parse 的产物）收敛成合法 ThemeState，永不抛错。
 * @param raw - 未校验的原始值。
 * @returns 补齐默认值、越界字号被夹紧后的状态。
 */
export function normalizeThemeState(raw: unknown): ThemeState {
  const base = defaultThemeState();
  if (typeof raw !== 'object' || raw === null) return base;
  const record = raw as Record<string, unknown>;
  const preference = isThemePreference(record['preference']) ? record['preference'] : DEFAULT_PREFERENCE;
  const motion = isMotionPreference(record['motion']) ? record['motion'] : DEFAULT_MOTION;
  const fontSizes: Record<FontRole, number> = { ...base.fontSizes };
  // 旧版本把三角色字号存在单数 `fontSize` 下；现在写的是 `fontSizes`。
  // 读取时两种都认，避免升级后读者已经调过的字号被悄悄重置。
  const rawSizes = record['fontSizes'] ?? record['fontSize'];
  if (typeof rawSizes === 'object' && rawSizes !== null) {
    const sizes = rawSizes as Record<string, unknown>;
    for (const role of FONT_ROLES) {
      const value = sizes[role];
      if (typeof value === 'number') fontSizes[role] = clampFontSize(value);
    }
  }
  return { preference, fontSizes, motion };
}

/**
 * 取一个可用的 Storage；显式传入（含 null）时用它，否则尝试全局 localStorage。
 * @param storage - 调用方指定的存储，undefined 表示自动探测。
 * @returns 可用的 Storage 或 null。
 */
function resolveStorage(storage?: Storage | null): Storage | null {
  if (storage !== undefined) return storage;
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

/**
 * 从存储读取主题状态；无记录或坏数据都返回默认状态。
 * @param storage - 存储，缺省自动探测。
 * @returns 合法 ThemeState。
 */
export function loadTheme(storage?: Storage | null): ThemeState {
  const store = resolveStorage(storage);
  if (store === null) return defaultThemeState();
  try {
    const text = store.getItem(THEME_STORAGE_KEY);
    if (text === null) return defaultThemeState();
    return normalizeThemeState(JSON.parse(text));
  } catch {
    return defaultThemeState();
  }
}

/**
 * 把主题状态写回存储；写不进去（隐私模式/配额）就安静放弃，不影响使用。
 * @param state - 要持久化的状态。
 * @param storage - 存储，缺省自动探测。
 */
export function saveTheme(state: ThemeState, storage?: Storage | null): void {
  const store = resolveStorage(storage);
  if (store === null) return;
  try {
    store.setItem(THEME_STORAGE_KEY, JSON.stringify(state));
  } catch {
    /* 存储不可写不影响本次会话 */
  }
}

/** 一个极小的可订阅偏好 store。 */
export interface ThemeStore {
  /** 当前状态快照（引用稳定，未变更时不新建）。 */
  get(): ThemeState;
  /** 订阅变更；返回取消订阅函数。 */
  subscribe(listener: () => void): () => void;
  /** 设置偏好并持久化。 */
  setPreference(preference: ThemePreference): void;
  /** 设置某角色字号（越界会被夹紧）并持久化。 */
  setFontSize(role: FontRole, px: number): void;
  /** 设置星海动态强度并持久化。 */
  setMotion(motion: MotionPreference): void;
  /** 恢复默认并持久化。 */
  reset(): void;
}

/**
 * 创建偏好 store，启动时从存储恢复。
 * @param storage - 存储，缺省自动探测。
 * @returns 可读可写可订阅的 store。
 */
export function createThemeStore(storage?: Storage | null): ThemeStore {
  const backend = resolveStorage(storage);
  let state = loadTheme(backend);
  const listeners = new Set<() => void>();
  const commit = (next: ThemeState): void => {
    state = next;
    saveTheme(state, backend);
    for (const listener of listeners) listener();
  };
  return {
    get: () => state,
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    setPreference(preference: ThemePreference): void {
      if (!isThemePreference(preference) || preference === state.preference) return;
      commit({ ...state, preference });
    },
    setFontSize(role: FontRole, px: number): void {
      const size = clampFontSize(px);
      if (state.fontSizes[role] === size) return;
      commit({ ...state, fontSizes: { ...state.fontSizes, [role]: size } });
    },
    setMotion(motion: MotionPreference): void {
      if (!isMotionPreference(motion) || motion === state.motion) return;
      commit({ ...state, motion });
    },
    reset(): void {
      commit(defaultThemeState());
    },
  };
}

/** 落 DOM 所需的最小宿主：只要求 document，可选注入 matchMedia（便于测试）。 */
export interface ThemeHost {
  document: Document;
  matchMedia?: (query: string) => MediaQueryList;
}

/**
 * 把状态落到 DOM：写 <html data-theme> 与三角色字号 CSS 变量。
 * @param state - 主题状态。
 * @param host - DOM 宿主。
 * @returns 实际生效的亮、暗或二次元。
 */
export function applyTheme(state: ThemeState, host: ThemeHost): ResolvedTheme {
  const query = host.matchMedia?.('(prefers-color-scheme: dark)');
  const resolved = resolve(state.preference, query?.matches ?? false);
  const root = host.document.documentElement;
  root.dataset['theme'] = resolved;
  root.dataset['motion'] = state.motion;
  for (const role of FONT_ROLES) {
    root.style.setProperty(FONT_SIZE_VARS[role], `${state.fontSizes[role]}px`);
  }
  return resolved;
}

/**
 * 应用启动时的主题初始化：建 store、落到 DOM、并在 system 偏好下跟随系统亮暗变化。
 * @param host - 可选宿主覆盖（测试用）；缺省走全局 document/matchMedia。
 * @returns 供界面继续读写的 store。
 */
export function initTheme(host?: Partial<ThemeHost>): ThemeStore {
  const store = createThemeStore();
  const doc = host?.document ?? (typeof document === 'undefined' ? undefined : document);
  if (doc === undefined) return store;
  const matchMediaImpl =
    host?.matchMedia ??
    (typeof matchMedia === 'function' ? (query: string): MediaQueryList => matchMedia(query) : undefined);
  const apply = (): void => {
    applyTheme(store.get(), matchMediaImpl === undefined ? { document: doc } : { document: doc, matchMedia: matchMediaImpl });
  };
  apply();
  const query = matchMediaImpl?.('(prefers-color-scheme: dark)');
  if (query !== undefined && typeof query.addEventListener === 'function') {
    query.addEventListener('change', () => {
      if (store.get().preference === 'system') apply();
    });
  }
  store.subscribe(apply);
  return store;
}

/**
 * 进程内唯一的那个偏好 store。
 *
 * main.tsx 启动时调它把亮/暗落到 <html>，设置页读写的是同一份状态。两个各自
 * createThemeStore() 的实例会互相覆盖：设置页改了字号，启动那个实例并不知道，
 * 系统亮暗一变它就按自己手里的旧状态再落一次 DOM，把刚改的字号抹掉。
 */
let singleton: ThemeStore | null = null;

export function themeStore(): ThemeStore {
  singleton ??= initTheme();
  return singleton;
}
