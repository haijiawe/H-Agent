// 智能体预设：给「工作台 + 模型」起一个名字，新建会话时一键套用。
//
// 这里刻意不复制工作台里的提示词、工具白名单或技能。预设只是两个已有事实的
// 组合：一个服务端真实提供的工作台 slug，和一个可选的模型名。真正生效的仍然
// 是 session/start 里的 workbench 与 model；删除预设不会改变任何会话。
//
// 存储放在 localStorage，因为这一层没有账号，也没有跨设备同步。同一台机器上
// 的浏览器共享这份列表；换浏览器就看不到，和主题、字号的行为一致。
const STORAGE_KEY = 'h-agent.agent-presets';
const VERSION = 1;
export const MAX_AGENT_PRESETS = 24;
export const MAX_PRESET_NAME = 40;
export const MAX_PRESET_DESCRIPTION = 160;
export const MAX_PRESET_MODEL = 120;

export interface AgentPreset {
  id: string;
  name: string;
  description: string;
  /** 服务端工作台目录里的 slug；预设不拥有工作台。 */
  workbench: string;
  /** 空串表示沿用进程当前模型。 */
  model: string;
  createdAt: number;
  updatedAt: number;
}

export interface AgentPresetInput {
  name: string;
  description?: string;
  workbench: string;
  model?: string;
}

export interface AgentPresetsState {
  presets: readonly AgentPreset[];
  defaultId: string | null;
}

export interface AgentPresetStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export interface AgentPresetOptions {
  /** 显式传 null 表示不落盘（测试或隐私模式）。省略则用浏览器 localStorage。 */
  storage?: AgentPresetStorage | null;
  now?: () => number;
  id?: () => string;
}

export interface AgentPresetsStore {
  getSnapshot(): AgentPresetsState;
  subscribe(listener: () => void): () => void;
  create(input: AgentPresetInput): AgentPreset | null;
  update(id: string, input: AgentPresetInput): AgentPreset | null;
  remove(id: string): boolean;
  setDefault(id: string | null): boolean;
  /** 清空并移除存储键；组件测试之间用它复位。 */
  reset(): void;
}

const EMPTY: AgentPresetsState = { presets: [], defaultId: null };

function browserStorage(): AgentPresetStorage | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

function text(value: unknown, max: number): string {
  return typeof value === 'string' ? value.trim().slice(0, max) : '';
}

function timestamp(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : 0;
}

function normalizePreset(value: unknown): AgentPreset | null {
  if (typeof value !== 'object' || value === null) return null;
  const record = value as Record<string, unknown>;
  const id = text(record.id, 80);
  const name = text(record.name, MAX_PRESET_NAME);
  const workbench = text(record.workbench, 120);
  if (id === '' || name === '' || workbench === '') return null;
  return {
    id,
    name,
    description: text(record.description, MAX_PRESET_DESCRIPTION),
    workbench,
    model: text(record.model, MAX_PRESET_MODEL),
    createdAt: timestamp(record.createdAt),
    updatedAt: timestamp(record.updatedAt),
  };
}

/** 读坏数据不抛错：设置页要能在任何一份旧缓存上打开。 */
export function loadAgentPresets(storage: AgentPresetStorage | null): AgentPresetsState {
  if (storage === null) return EMPTY;
  let raw: string | null;
  try {
    raw = storage.getItem(STORAGE_KEY);
  } catch {
    return EMPTY;
  }
  if (raw === null || raw === '') return EMPTY;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return EMPTY;
  }
  if (typeof parsed !== 'object' || parsed === null) return EMPTY;
  const record = parsed as Record<string, unknown>;
  const list = Array.isArray(record.presets) ? record.presets : [];
  const presets: AgentPreset[] = [];
  const seen = new Set<string>();
  for (const item of list) {
    const preset = normalizePreset(item);
    if (preset === null || seen.has(preset.id)) continue;
    seen.add(preset.id);
    presets.push(preset);
    if (presets.length >= MAX_AGENT_PRESETS) break;
  }
  const requestedDefault = text(record.defaultId, 80);
  const defaultId = requestedDefault !== '' && seen.has(requestedDefault)
    ? requestedDefault
    : presets[0]?.id ?? null;
  return { presets, defaultId };
}

function saveAgentPresets(storage: AgentPresetStorage | null, state: AgentPresetsState): void {
  if (storage === null) return;
  try {
    storage.setItem(STORAGE_KEY, JSON.stringify({ version: VERSION, ...state }));
  } catch {
    // 配额满或隐私模式：内存里的预设仍然可用，下一次写入再试。
  }
}

function randomId(): string {
  try {
    if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
      return crypto.randomUUID();
    }
  } catch {
    // 落到下面的时间戳 id。
  }
  return `preset-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

export function createAgentPresetsStore(options: AgentPresetOptions = {}): AgentPresetsStore {
  const storage = options.storage === undefined ? browserStorage() : options.storage;
  const now = options.now ?? (() => Date.now());
  const makeId = options.id ?? randomId;
  let state = loadAgentPresets(storage);
  const listeners = new Set<() => void>();

  const emit = (): void => {
    for (const listener of listeners) listener();
  };

  const commit = (next: AgentPresetsState): void => {
    state = next;
    saveAgentPresets(storage, state);
    emit();
  };

  const uniqueId = (): string => {
    for (let attempt = 0; attempt < 8; attempt += 1) {
      const candidate = makeId().trim();
      if (candidate !== '' && !state.presets.some((preset) => preset.id === candidate)) {
        return candidate;
      }
    }
    return `preset-${now().toString(36)}-${state.presets.length + 1}`;
  };

  return {
    getSnapshot: () => state,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    create: (input) => {
      const name = text(input.name, MAX_PRESET_NAME);
      const workbench = text(input.workbench, 120);
      if (name === '' || workbench === '' || state.presets.length >= MAX_AGENT_PRESETS) {
        return null;
      }
      const at = now();
      const preset: AgentPreset = {
        id: uniqueId(),
        name,
        description: text(input.description ?? '', MAX_PRESET_DESCRIPTION),
        workbench,
        model: text(input.model ?? '', MAX_PRESET_MODEL),
        createdAt: at,
        updatedAt: at,
      };
      commit({
        presets: [...state.presets, preset],
        defaultId: state.defaultId ?? preset.id,
      });
      return preset;
    },
    update: (id, input) => {
      const current = state.presets.find((preset) => preset.id === id);
      const name = text(input.name, MAX_PRESET_NAME);
      const workbench = text(input.workbench, 120);
      if (current === undefined || name === '' || workbench === '') return null;
      const next: AgentPreset = {
        ...current,
        name,
        description: text(input.description ?? '', MAX_PRESET_DESCRIPTION),
        workbench,
        model: text(input.model ?? '', MAX_PRESET_MODEL),
        updatedAt: now(),
      };
      commit({
        presets: state.presets.map((preset) => (preset.id === id ? next : preset)),
        defaultId: state.defaultId,
      });
      return next;
    },
    remove: (id) => {
      const next = state.presets.filter((preset) => preset.id !== id);
      if (next.length === state.presets.length) return false;
      commit({
        presets: next,
        defaultId: state.defaultId === id ? next[0]?.id ?? null : state.defaultId,
      });
      return true;
    },
    setDefault: (id) => {
      if (id !== null && !state.presets.some((preset) => preset.id === id)) return false;
      if (state.defaultId === id) return true;
      commit({ presets: state.presets, defaultId: id });
      return true;
    },
    reset: () => {
      try {
        storage?.removeItem(STORAGE_KEY);
      } catch {
        // 读不到存储也不影响内存里的复位。
      }
      state = EMPTY;
      emit();
    },
  };
}

let singleton: AgentPresetsStore | null = null;

/** 设置页、会话页与 App 共用同一份内存快照；两个实例会互相覆盖。 */
export function agentPresetsStore(): AgentPresetsStore {
  singleton ??= createAgentPresetsStore();
  return singleton;
}

export const H_AGENT_PRESETS_STORAGE_KEY = STORAGE_KEY;
