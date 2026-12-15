// 界面偏好里与主题无关的那一半：过程可见性、Composer 的忙碌行为、链接去向、
// 桌面通知，以及新会话的默认值。
//
// 为什么单独一个 store 而不是塞进 theme.ts：主题落 DOM（html.dataset.theme 与三个字号变量），
// 这一份不落 DOM，它决定转录画多少行、Enter 做什么、链接去哪、新会话填什么。两件事的读者不同、
// 生效方式不同，混在一起会让「改字号」和「改过程可见性」互相触发对方的订阅者。
//
// 持久化在 localStorage 的 'haijiawe.ui-preferences' 键下（JSON）。读不到合法值就回落默认，
// 永不抛错：一份坏掉的偏好不该让界面打不开。

/** 过程可见性三档。brief 只留对话，standard 留对话与工具卡，verbose 全摊开。 */
export type ProcessDetail = 'brief' | 'standard' | 'verbose';

export const PROCESS_DETAILS: readonly ProcessDetail[] = ['brief', 'standard', 'verbose'];

/** 默认档：对话正文 + 工具卡 + 轮结束页脚，过程行收起来。 */
export const DEFAULT_PROCESS: ProcessDetail = 'standard';

/**
 * 从执行图跳到聊天某一行的最小可见档位。
 *
 * brief 根本不渲染工具行，直接跳只能落到回合头；既然读者明确要求看这一行，
 * 就把档位抬到 standard，standard 与 verbose 原样保留。
 */
export function detailForJump(current: ProcessDetail): ProcessDetail {
  return current === 'brief' ? 'standard' : current;
}

/** 回合运行中按 Enter 的两种行为：引导当前回合，或排队等它结束。 */
export type BusyEnter = 'steer' | 'queue';

export const BUSY_ENTER_MODES: readonly BusyEnter[] = ['steer', 'queue'];

export const DEFAULT_BUSY_ENTER: BusyEnter = 'steer';

/** 正文里的 HTTP(S) 链接去哪：系统新标签页，或应用自己的右栏浏览器。 */
export type LinkOpening = 'new-tab' | 'sidebar';

export const LINK_OPENINGS: readonly LinkOpening[] = ['new-tab', 'sidebar'];

export const DEFAULT_LINK_OPENING: LinkOpening = 'new-tab';

/** 左栏怎么组织：按工作区分组，或一张扁平会话表。 */
export type SidebarGroupBy = 'workspace' | 'flat';

export const SIDEBAR_GROUP_BY: readonly SidebarGroupBy[] = ['workspace', 'flat'];

export const DEFAULT_SIDEBAR_GROUP_BY: SidebarGroupBy = 'workspace';

/** 已归档会话的显隐：默认藏起来，可混排，也可只看归档。 */
export type SidebarArchived = 'hide' | 'show' | 'only';

export const SIDEBAR_ARCHIVED: readonly SidebarArchived[] = ['hide', 'show', 'only'];

export const DEFAULT_SIDEBAR_ARCHIVED: SidebarArchived = 'hide';

/** 新会话页的默认值；只存本机，不改服务端契约。
 *
 * 工作台与模型不在这里：它们由「智能体预设」管理，避免同一件事有两套默认值。
 * 这里只保留预设没有覆盖的审批模式和工作区记忆。
 */
export interface NewSessionDefaults {
  readonly approve: string;
  readonly rememberWorkspace: boolean;
  readonly lastWorkspace: string;
}

/** 返回一份可安全修改的新会话默认值。 */
export function defaultNewSessionDefaults(): NewSessionDefaults {
  return { approve: '', rememberWorkspace: false, lastWorkspace: '' };
}

export interface PreferencesState {
  readonly process: ProcessDetail;
  readonly busyEnter: BusyEnter;
  readonly linkOpening: LinkOpening;
  readonly notifyOnComplete: boolean;
  readonly notifyOnApproval: boolean;
  readonly newSession: NewSessionDefaults;
  /**
   * 已经登记过的工作区目录。DSH 的工作区是会话的父级：一个目录被打开过，
   * 即使还没有会话，也要在左栏保留；它和「记住上次工作区」是两个独立开关，
   * 后者只决定新会话表单是否预填最后路径。
   */
  readonly workspaceFolders: readonly string[];
  /**
   * 已从侧栏移除的工作区路径。会话仍留在磁盘上，但不再自动把目录加回左栏，
   * 它们在侧栏落到「未分组」。重新打开该目录会把它从这份排除表里清掉。
   */
  readonly removedWorkspaceFolders: readonly string[];
  /**
   * 工作区的显示名。DSH 把标题持久化在 Host；这里落在同一份 UI 偏好里，
   * 路径仍是身份，标题只影响左栏怎么读。没有条目的目录按 basename 显示。
   */
  readonly workspaceTitles: Readonly<Record<string, string>>;
  /** 左栏视图选项：分组方式和归档显隐。 */
  readonly sidebarGroupBy: SidebarGroupBy;
  readonly sidebarArchived: SidebarArchived;
}

/** 一次完整的默认状态。每次新建，调用方改了也不会污染别人。 */
export function defaultPreferencesState(): PreferencesState {
  return {
    process: DEFAULT_PROCESS,
    busyEnter: DEFAULT_BUSY_ENTER,
    linkOpening: DEFAULT_LINK_OPENING,
    notifyOnComplete: false,
    notifyOnApproval: false,
    newSession: defaultNewSessionDefaults(),
    workspaceFolders: [],
    removedWorkspaceFolders: [],
    workspaceTitles: {},
    sidebarGroupBy: DEFAULT_SIDEBAR_GROUP_BY,
    sidebarArchived: DEFAULT_SIDEBAR_ARCHIVED,
  };
}

export interface PreferencesStore {
  subscribe(listener: () => void): () => void;
  /** 身份稳定：没变过就是同一个对象，useSyncExternalStore 才不会无限重渲染。 */
  getSnapshot(): PreferencesState;
  setProcess(detail: ProcessDetail): void;
  setBusyEnter(mode: BusyEnter): void;
  setLinkOpening(mode: LinkOpening): void;
  setNotify(kind: 'complete' | 'approval', enabled: boolean): void;
  /** 只改传入的字段；空对象不会发布新快照。 */
  setNewSession(patch: Partial<NewSessionDefaults>): void;
  /** 记住刚创建成功的绝对路径；未开启「记住上次工作区」时什么也不做。 */
  rememberWorkspace(path: string): void;
  /** 登记一个工作区目录。空目录也会保留，重复登记不发布新快照。 */
  rememberWorkspaceFolder(path: string): void;
  /** 从工作区树里移除登记；只移除记录，不碰磁盘上的文件。 */
  forgetWorkspaceFolder(path: string): void;
  /** 给一个已登记的工作区起名；空标题恢复 basename。 */
  renameWorkspaceFolder(path: string, title: string): void;
  setSidebarGroupBy(mode: SidebarGroupBy): void;
  setSidebarArchived(mode: SidebarArchived): void;
  reset(): void;
}

/** 把任意值收敛成合法的档位；认不出来就是默认档，不猜。 */
export function normalizeProcess(value: unknown): ProcessDetail {
  return PROCESS_DETAILS.includes(value as ProcessDetail) ? (value as ProcessDetail) : DEFAULT_PROCESS;
}

export function normalizeBusyEnter(value: unknown): BusyEnter {
  return BUSY_ENTER_MODES.includes(value as BusyEnter) ? (value as BusyEnter) : DEFAULT_BUSY_ENTER;
}

export function normalizeLinkOpening(value: unknown): LinkOpening {
  return LINK_OPENINGS.includes(value as LinkOpening) ? (value as LinkOpening) : DEFAULT_LINK_OPENING;
}

export function normalizeSidebarGroupBy(value: unknown): SidebarGroupBy {
  return SIDEBAR_GROUP_BY.includes(value as SidebarGroupBy) ? (value as SidebarGroupBy) : DEFAULT_SIDEBAR_GROUP_BY;
}

export function normalizeSidebarArchived(value: unknown): SidebarArchived {
  return SIDEBAR_ARCHIVED.includes(value as SidebarArchived) ? (value as SidebarArchived) : DEFAULT_SIDEBAR_ARCHIVED;
}

function normalizeString(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function normalizeNewSession(raw: unknown): NewSessionDefaults {
  const base = defaultNewSessionDefaults();
  if (typeof raw !== 'object' || raw === null) return base;
  const record = raw as Record<string, unknown>;
  return {
    approve: normalizeString(record['approve']),
    rememberWorkspace: record['rememberWorkspace'] === true,
    lastWorkspace: normalizeString(record['lastWorkspace']),
  };
}

/** 工作区登记只接受非空字符串；顺序保留第一次出现的顺序，坏项直接丢弃。 */
export function normalizeWorkspaceFolders(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const folders: string[] = [];
  for (const item of value) {
    if (typeof item !== 'string') continue;
    const path = item.trim();
    if (path === '' || folders.includes(path)) continue;
    folders.push(path);
  }
  return folders;
}

/** 工作区标题只保留非空字符串；键必须是路径字符串，坏项直接丢弃。 */
export function normalizeWorkspaceTitles(value: unknown): Record<string, string> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return {};
  const titles: Record<string, string> = {};
  for (const [path, title] of Object.entries(value as Record<string, unknown>)) {
    if (typeof title !== 'string') continue;
    const key = path.trim();
    const label = title.trim();
    if (key === '' || label === '') continue;
    titles[key] = label;
  }
  return titles;
}

/** localStorage 里承载这份偏好的键。 */
export const PREFERENCES_STORAGE_KEY = 'haijiawe.ui-preferences';

function resolveStorage(storage?: Storage | null): Storage | null {
  if (storage !== undefined) return storage;
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

export function loadPreferences(storage?: Storage | null): PreferencesState {
  const backend = resolveStorage(storage);
  if (backend === null) return defaultPreferencesState();
  try {
    const text = backend.getItem(PREFERENCES_STORAGE_KEY);
    if (text === null || text === '') return defaultPreferencesState();
    const parsed: unknown = JSON.parse(text);
    if (typeof parsed !== 'object' || parsed === null) return defaultPreferencesState();
    const record = parsed as Record<string, unknown>;
    return {
      process: normalizeProcess(record['process']),
      busyEnter: normalizeBusyEnter(record['busyEnter']),
      linkOpening: normalizeLinkOpening(record['linkOpening']),
      notifyOnComplete: record['notifyOnComplete'] === true,
      notifyOnApproval: record['notifyOnApproval'] === true,
      newSession: normalizeNewSession(record['newSession']),
      workspaceFolders: normalizeWorkspaceFolders(record['workspaceFolders']),
      removedWorkspaceFolders: normalizeWorkspaceFolders(record['removedWorkspaceFolders']),
      workspaceTitles: normalizeWorkspaceTitles(record['workspaceTitles']),
      sidebarGroupBy: normalizeSidebarGroupBy(record['sidebarGroupBy']),
      sidebarArchived: normalizeSidebarArchived(record['sidebarArchived']),
    };
  } catch {
    return defaultPreferencesState();
  }
}

export function savePreferences(state: PreferencesState, storage?: Storage | null): void {
  const backend = resolveStorage(storage);
  if (backend === null) return;
  try {
    backend.setItem(PREFERENCES_STORAGE_KEY, JSON.stringify(state));
  } catch {
    // 存不进去（隐私模式、配额）不影响这次会话里的选择。
  }
}

function sameNewSession(a: NewSessionDefaults, b: NewSessionDefaults): boolean {
  return a.approve === b.approve
    && a.rememberWorkspace === b.rememberWorkspace
    && a.lastWorkspace === b.lastWorkspace;
}

function sameWorkspaceFolders(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((path, index) => path === b[index]);
}

export function createPreferencesStore(storage?: Storage | null): PreferencesStore {
  const backend = resolveStorage(storage);
  let state = loadPreferences(backend);
  const listeners = new Set<() => void>();
  const publish = (next: PreferencesState): void => {
    if (next === state) return;
    state = next;
    savePreferences(state, backend);
    for (const listener of listeners) listener();
  };
  return {
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    getSnapshot: (): PreferencesState => state,
    setProcess(detail: ProcessDetail): void {
      const process = normalizeProcess(detail);
      if (process === state.process) return;
      publish({ ...state, process });
    },
    setBusyEnter(mode: BusyEnter): void {
      const busyEnter = normalizeBusyEnter(mode);
      if (busyEnter === state.busyEnter) return;
      publish({ ...state, busyEnter });
    },
    setLinkOpening(mode: LinkOpening): void {
      const linkOpening = normalizeLinkOpening(mode);
      if (linkOpening === state.linkOpening) return;
      publish({ ...state, linkOpening });
    },
    setSidebarGroupBy(mode: SidebarGroupBy): void {
      const sidebarGroupBy = normalizeSidebarGroupBy(mode);
      if (sidebarGroupBy === state.sidebarGroupBy) return;
      publish({ ...state, sidebarGroupBy });
    },
    setSidebarArchived(mode: SidebarArchived): void {
      const sidebarArchived = normalizeSidebarArchived(mode);
      if (sidebarArchived === state.sidebarArchived) return;
      publish({ ...state, sidebarArchived });
    },
    setNotify(kind: 'complete' | 'approval', enabled: boolean): void {
      const key = kind === 'complete' ? 'notifyOnComplete' : 'notifyOnApproval';
      if (state[key] === enabled) return;
      publish({ ...state, [key]: enabled });
    },
    setNewSession(patch: Partial<NewSessionDefaults>): void {
      const next = { ...state.newSession, ...patch };
      if (sameNewSession(state.newSession, next)) return;
      publish({ ...state, newSession: next });
    },
    rememberWorkspace(path: string): void {
      const trimmed = path.trim();
      if (!state.newSession.rememberWorkspace || trimmed === '') return;
      if (state.newSession.lastWorkspace === trimmed) return;
      publish({ ...state, newSession: { ...state.newSession, lastWorkspace: trimmed } });
    },
    rememberWorkspaceFolder(path: string): void {
      const trimmed = path.trim();
      if (trimmed === '') return;
      const workspaceFolders = normalizeWorkspaceFolders([...state.workspaceFolders, trimmed]);
      const removedWorkspaceFolders = state.removedWorkspaceFolders.filter((folder) => folder !== trimmed);
      const foldersSame = sameWorkspaceFolders(state.workspaceFolders, workspaceFolders);
      const removedSame = sameWorkspaceFolders(state.removedWorkspaceFolders, removedWorkspaceFolders);
      if (foldersSame && removedSame) return;
      publish({ ...state, workspaceFolders, removedWorkspaceFolders });
    },
    forgetWorkspaceFolder(path: string): void {
      const trimmed = path.trim();
      if (trimmed === '') return;
      const workspaceFolders = state.workspaceFolders.filter((folder) => folder !== trimmed);
      const removedWorkspaceFolders = normalizeWorkspaceFolders([...state.removedWorkspaceFolders, trimmed]);
      const clearLast = state.newSession.lastWorkspace === trimmed;
      const hadTitle = state.workspaceTitles[trimmed] !== undefined;
      const foldersSame = sameWorkspaceFolders(state.workspaceFolders, workspaceFolders);
      const removedSame = sameWorkspaceFolders(state.removedWorkspaceFolders, removedWorkspaceFolders);
      if (foldersSame && removedSame && !hadTitle && !clearLast) return;
      const workspaceTitles = { ...state.workspaceTitles };
      delete workspaceTitles[trimmed];
      publish({
        ...state,
        workspaceFolders,
        removedWorkspaceFolders,
        workspaceTitles,
        ...(clearLast ? { newSession: { ...state.newSession, lastWorkspace: '' } } : {}),
      });
    },
    renameWorkspaceFolder(path: string, title: string): void {
      const trimmed = path.trim();
      if (trimmed === '') return;
      const registered = state.workspaceFolders.includes(trimmed);
      const workspaceFolders = registered
        ? state.workspaceFolders
        : normalizeWorkspaceFolders([...state.workspaceFolders, trimmed]);
      const removedWorkspaceFolders = state.removedWorkspaceFolders.filter((folder) => folder !== trimmed);
      const label = title.trim();
      const current = state.workspaceTitles[trimmed] ?? '';
      if (registered && current === label) return;
      const workspaceTitles = { ...state.workspaceTitles };
      if (label === '') delete workspaceTitles[trimmed];
      else workspaceTitles[trimmed] = label;
      publish({ ...state, workspaceFolders, removedWorkspaceFolders, workspaceTitles });
    },
    reset(): void {
      const next = defaultPreferencesState();
      publish(next);
    },
  };
}

let singleton: PreferencesStore | null = null;

/**
 * 全界面共用的那一份。设置页写它，转录读它。
 *
 * 两个 createPreferencesStore 实例会互相覆盖：设置页改完档，另一个实例还拿着旧快照，
 * 下一次它自己发布时就把用户刚做的选择盖回去了。所以这里只允许有一个。
 */
export function preferencesStore(): PreferencesStore {
  singleton ??= createPreferencesStore();
  return singleton;
}
