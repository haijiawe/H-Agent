// 每会话的停靠面板状态（阶段二核心）。
//
// 开 / 关、当前页存在 localStorage：刷新页面后读者回到同一个文档，而不是被能力包
// 的第一个 tab 重新带走。全屏不持久化——一次刷新把整个窗口让给右栏是惊吓，不是
// 记忆。宽度也不在这里：它是窗口偏好，放在 state/app/frame.ts。
//
// 为什么快照身份要稳定：useSyncExternalStore 用 Object.is 比对快照，没变就返回同一个
// 对象，否则每次读取都会触发一次无意义的渲染。

export type BuiltinDockTab =
  | 'files'
  | 'terminal'
  | 'manuscript'
  | 'plan'
  | 'presents'
  | 'details'
  | 'browser'
  | 'desktop';

/** 插件贡献的右栏页；`plugin:<plugin>:<id>` 与原生运行时同一编码。 */
export type PluginDockTab = `plugin:${string}`;

export type DockTab = BuiltinDockTab | PluginDockTab;

/** 界面内置的停靠页闭集；包里的字符串先过这一关。 */
export const KNOWN_DOCK_TABS: readonly BuiltinDockTab[] = [
  'files',
  'terminal',
  'manuscript',
  'plan',
  'presents',
  'details',
  'browser',
  'desktop',
];

export interface DockState {
  open: boolean;
  active: DockTab;
  fullscreen: boolean;
}

/** 一个能力包声明的停靠信息。tabs 用 string，因为它是从 wire 的 JSON 读回来的。 */
export interface DockPack {
  dock: string;
  tabs: readonly string[];
}

/** The tiny part of localStorage this store needs; injectable for tests. */
export interface DockStorage {
  read(key: string): string | null;
  write(key: string, value: string): void;
}

const DOCK_TABS = KNOWN_DOCK_TABS;
const DOCK_KEY_PREFIX = 'h-agent.dock.';
// v2: general 的 dock:none 不再被自动改写为 files。旧版本把空文件树默认
// 展开并持久化，升级后不能继续用那条旧记忆；一次失忆好过每次重开都挤窄对话。
const SAVED_VERSION = 2;

const PLUGIN_TAB = /^plugin:[a-z0-9][a-z0-9._-]*:[A-Za-z0-9._-]+$/;

/** Built-in tab 或原生插件贡献的 `plugin:<plugin>:<id>` 页。 */
export function isDockTab(value: unknown): value is DockTab {
  return typeof value === 'string'
    && ((DOCK_TABS as readonly string[]).includes(value) || PLUGIN_TAB.test(value));
}

function storageKey(sessionId: string): string {
  return DOCK_KEY_PREFIX + encodeURIComponent(sessionId);
}

function browserStorage(): DockStorage | null {
  if (typeof window === 'undefined') return null;
  try {
    const local = window.localStorage;
    return {
      read: (key) => local.getItem(key),
      write: (key, value) => local.setItem(key, value),
    };
  } catch {
    // Private mode / disabled storage: the in-memory state still works.
    return null;
  }
}

/** Read a saved open/active pair; an unknown shape is treated as no memory. */
function parseSaved(raw: string): DockState | null {
  let data: unknown;
  try {
    data = JSON.parse(raw) as unknown;
  } catch {
    return null;
  }
  if (typeof data !== 'object' || data === null) return null;
  const record = data as Record<string, unknown>;
  if (record['v'] !== SAVED_VERSION) return null;
  if (typeof record['open'] !== 'boolean' || !isDockTab(record['active'])) return null;
  return {
    open: record['open'],
    active: record['active'],
    // Fullscreen is deliberately transient; a reload starts in the normal grid.
    fullscreen: false,
  };
}

/** 未初始化的会话读到的常量。冻结保证所有调用拿到的是同一个对象。 */
export const IDLE_DOCK: DockState = Object.freeze({
  open: false,
  active: 'files',
  fullscreen: false,
});

/**
 * 纯函数：能力包决定第一次打开的样子。不读也不写任何外部状态，测试可以直接调用。
 *
 * dock 是 'none'、不在 tabs 里、或根本不是合法的 tab 名 —— 一律当作没有声明，关着。
 */
export function defaultDockForPack(pack: DockPack): DockState {
  if (pack.dock === 'none' || !(DOCK_TABS as readonly string[]).includes(pack.dock) || !pack.tabs.includes(pack.dock)) {
    return { open: false, active: 'files', fullscreen: false };
  }
  return { open: true, active: pack.dock as BuiltinDockTab, fullscreen: false };
}

/**
 * 每会话一份停靠状态。subscribe/getSnapshot 的身份稳定，直接喂给 useSyncExternalStore。
 *
 * applyPack 与手动 setter 共用同一个「已初始化」集合：一个会话只要被碰过（无论是包开页
 * 还是用户先动手），包就再也盖不回去。持久化恢复的会话同样算已初始化——刷新后包不能
 * 把读者刚选的页签盖回默认页。
 */
export class DockStore {
  private readonly states = new Map<string, DockState>();
  private readonly initialized = new Set<string>();
  private readonly hydrated = new Set<string>();
  private readonly listeners = new Set<() => void>();

  constructor(private readonly storage: DockStorage | null = browserStorage()) {}

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getSnapshot = (sessionId: string): DockState => this.hydrate(sessionId);

  setActive(sessionId: string, tab: DockTab): void {
    this.hydrate(sessionId);
    this.markInitialized(sessionId);
    const current = this.getSnapshot(sessionId);
    if (current.active === tab) return;
    this.commit(sessionId, { ...current, active: tab });
  }

  setFullscreen(sessionId: string, next: boolean): void {
    this.hydrate(sessionId);
    this.markInitialized(sessionId);
    const current = this.getSnapshot(sessionId);
    if (current.fullscreen === next) return;
    this.commit(sessionId, { ...current, fullscreen: next });
  }

  setOpen(sessionId: string, next: boolean): void {
    this.hydrate(sessionId);
    this.markInitialized(sessionId);
    const current = this.getSnapshot(sessionId);
    if (current.open === next) return;
    this.commit(sessionId, { ...current, open: next });
  }

  /**
   * 只在第一次见到这个会话时按包开页；之后绝不覆盖用户的手动选择或刷新回来的状态。
   *
   * 手动 setActive/setFullscreen/setOpen 也会把这个会话记成已初始化，所以即使用户
   * 抢在 applyPack 之前操作，包也不会把他们的选择盖回去。
   */
  applyPack(sessionId: string, pack: DockPack): void {
    this.hydrate(sessionId);
    if (this.initialized.has(sessionId)) return;
    this.initialized.add(sessionId);
    this.commit(sessionId, defaultDockForPack(pack));
  }

  /** 这个会话是否已经被初始化过（包开页、手动操作或持久化恢复都算）。 */
  isInitialized(sessionId: string): boolean {
    this.hydrate(sessionId);
    return this.initialized.has(sessionId);
  }

  private hydrate(sessionId: string): DockState {
    if (this.hydrated.has(sessionId)) {
      return this.states.get(sessionId) ?? IDLE_DOCK;
    }
    this.hydrated.add(sessionId);
    let raw: string | null = null;
    try {
      raw = this.storage?.read(storageKey(sessionId)) ?? null;
    } catch {
      return IDLE_DOCK;
    }
    if (raw === null) return IDLE_DOCK;
    const saved = parseSaved(raw);
    if (saved === null) return IDLE_DOCK;
    this.states.set(sessionId, saved);
    this.initialized.add(sessionId);
    return saved;
  }

  private markInitialized(sessionId: string): void {
    this.initialized.add(sessionId);
  }

  private commit(sessionId: string, next: DockState): void {
    this.states.set(sessionId, next);
    this.persist(sessionId, next);
    // 复制一份再遍历：监听器里若取消订阅，不会打乱本次通知。
    for (const listener of [...this.listeners]) listener();
  }

  private persist(sessionId: string, state: DockState): void {
    if (this.storage === null) return;
    try {
      this.storage.write(
        storageKey(sessionId),
        JSON.stringify({ v: SAVED_VERSION, open: state.open, active: state.active }),
      );
    } catch {
      // Storage is an enhancement; an in-memory state must still be usable.
    }
  }
}

/**
 * 把包声明的页排在前面，再把三个「所有工作台共有」的页补进去。
 *
 * 计划属于会话日志，交付与详情属于会话事实；三者都不该要求写作包在
 * `tabs` 里声明。计划放在第一页之后（工作区是主视图），交付跟在计划后面，
 * 详情再跟在交付后面——工具、子代理、成本、团队是读者要查的账，不是主视图。
 * 执行不在右栏：它已经内联进对话的时间线，另开一页只会把同一条日志画两次。
 * 浏览器放最后，不抢工作区与终端的主位；桌面投屏跟在浏览器后面，同为只读
 * 观察面，不依赖包声明。已经声明过的页不重复添加。
 */
export function withGlobalDockTabs(declared: readonly DockTab[]): DockTab[] {
  const ordered = [...declared];
  if (!ordered.includes('plan')) ordered.splice(1, 0, 'plan');
  if (!ordered.includes('presents')) {
    const afterPlan = ordered.indexOf('plan');
    ordered.splice(afterPlan < 0 ? ordered.length : afterPlan + 1, 0, 'presents');
  }
  if (!ordered.includes('details')) {
    const afterPresents = ordered.indexOf('presents');
    ordered.splice(afterPresents < 0 ? ordered.length : afterPresents + 1, 0, 'details');
  }
  if (!ordered.includes('browser')) ordered.push('browser');
  if (!ordered.includes('desktop')) ordered.push('desktop');
  return ordered;
}
