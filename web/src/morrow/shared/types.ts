// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 视图模型是预览壳与 H 真实会话之间的唯一契约（docs/18 §6）。
// 这里只有形状，没有逻辑：demo.ts 与将来的 agentAdapter.ts 必须产出同一个
// MorrowShellModel，组件里因此不允许出现 `if (demo)`。
import type { Plan } from '../../state/session/plan';
import type { TurnChangeTurn } from '../../state/transcript/turnChanges';

/** 左栏一条会话。字段是 H 能如实给出的那些，不是 Morrow store 的全集。 */
export interface NavSession {
  id: string;
  title: string;
  /** 分组名，左栏按它分段；Wave 1 只有「项目」「临时」两组。 */
  group: string;
  /**
   * 会话运行的文件夹。真实会话有，demo 没有；有值时左栏按文件夹分组，
   * 文件夹本身成为可切换、可在其中新建对话的一等入口。
   */
  workspace?: string;
  /** 运行中的会话在左栏有金色呼吸点。 */
  running?: boolean;
  /** 等待审批：点变成 rust 色，语义与 SessionHeader 的四态一致。 */
  attention?: boolean;
  /** 右侧的短标记：时间或计划进度（如 5/5）。 */
  meta?: string;
  /**
   * 还没有标题：标题位只是占位词。重命名时预填空串，而不是把占位词当成
   * 用户起的名字存回去；样式上也据此把占位词压短、把时刻让到 meta 列。
   */
  untitled?: boolean;
  /**
   * 还没有发出过第一条消息的空白会话。DSH 只把当前选中的那一条画成
   * 「新会话」；其余空白会话不占左栏，否则一屏全是同名占位行。
   */
  blank?: boolean;
  /**
   * 已归档：这个会话不再开始新工作。
   *
   * 它**仍然出现在左栏**——归档是声明，不是删除（events-v1 §4.0）。
   * 这里只用来把标题压暗，以及让「归档」动作变成「已经归档」。
   */
  archived?: boolean;
}

export interface ExecItem {
  id: string;
  label: string;
  status: 'running' | 'done' | 'error';
  /** The exact call, when the log recorded it. */
  args?: unknown;
  /** The result body, capped by the writer; absent until the result arrives. */
  output?: string;
  /** False only when the result said the tool failed. */
  ok?: boolean;
  /** Wall time between call and result, when both timestamps exist. */
  durationMs?: number;
  /** Machine error code from the result, when the tool failed. */
  errorCode?: string;
}

/** What the log recorded on one user message: a reference, not a re-download. */
export interface MorrowAttachment {
  id?: string;
  kind: string;
  name?: string;
  path?: string;
  bytes: number;
  mediaType?: string;
}

export type MorrowMessage =
  | { kind: 'user'; id: string; text: string; seq?: number; attachments?: readonly MorrowAttachment[] }
  | { kind: 'assistant'; id: string; text: string; streaming?: boolean; seq?: number }
  | { kind: 'thinking'; id: string; text: string; done: boolean }
  | { kind: 'exec'; id: string; title: string; status: 'running' | 'done' | 'error'; items: ExecItem[] }
  | { kind: 'plan'; id: string; done: number; total: number }
  /** 一轮的失败。日志里有 error 行就得画出来，不然界面比日志少一条事实。 */
  | { kind: 'error'; id: string; message: string; retryable?: boolean }
  /** 轮次分隔：Morrow 的对话流按轮分段，段头写「第 N 轮」。 */
  | { kind: 'turn'; id: string; turn: number; seq?: number; endSeq?: number };

/** 右画布的文档页。Wave 1 只有 demo 文本，PDF/Office 明确留空态。 */
export interface MorrowCanvasModel {
  open: boolean;
  width: number;
  title: string;
  tabs: Array<{ id: string; label: string; active?: boolean }>;
  document: { kind: 'html' | 'markdown' | 'text'; title: string; text?: string };
}

/** Morrow 标题栏与 SessionHeader 共用的四个状态词。 */
export type MorrowStatus = 'connecting' | 'live' | 'resync' | 'ended';

export interface MorrowComposerModel {
  disabled: boolean;
  running: boolean;
  model: string;
  mode: string;
  /** 当前生效的权限预设，已经是给人看的字（仅可查看 / 工作区内修改 / 完全权限）。 */
  permission: string;
  /**
   * 当前预设的 id（workspace-write / danger-full-access / custom）。界面据此
   * 标出菜单里哪一项是当前值，而不是凭猜。
   */
  permissionValue?: string;
  /**
   * 这个进程提供的权限预设，沙箱与审批打包在一起。空数组表示启动参数没暴露
   * 选择权；那时菜单只解释当前值，不画点了没反应的选项。
   */
  permissionOptions?: readonly import('../../api/core/protocol').PermissionPreset[];
}

export interface MorrowShellModel {
  /**
   * 数据源。demo 与 h 必须产出同一个模型；组件里出现的唯一分支是这条提示条的
   * 文案，不是布局或行为——`if (demo)` 仍然不允许出现在渲染路径里。
   */
  source: 'demo' | 'h';
  /** The real session this model was folded from; absent in a fixture. */
  sessionId?: string;
  workspace: string;
  /** Capability pack the session started with; absent when the log recorded none. */
  workbench?: string;
  version: string;
  sessions: NavSession[];
  activeSessionId: string | null;
  title: string;
  status: MorrowStatus;
  messages: MorrowMessage[];
  plan: { done: number; total: number } | null;
  /**
   * 完整计划。`plan` 只够在标题栏画一个 4/9；计划面板需要每一项的文字与状态。
   * demo 与只读快照没有这份数据时留空，面板会画自己的空态。
   */
  planDetail?: Plan | null;
  /**
   * 每一轮写过的文件。宿主里的 Workbench 用它回答「这一轮改了什么」，
   * 没有会话数据时留空，不是「这一轮没改」。
   */
  turnChanges?: readonly TurnChangeTurn[];
  /** 最新一次文件写入；Workbench 用它判断正在看的文件是否已被代理改写。 */
  agentWrite?: { seq: number; path: string } | null;
  /** 最近一次请求真正带给模型的工具名；详情页的工具分面用它。 */
  toolNames?: readonly string[];
  /** 会话用量：真实会话从 GET /api/sessions/{id}/usage 读取；fixture 可以直接给。 */
  usage?: MorrowUsage | null;
  composer: MorrowComposerModel;
  canvas: MorrowCanvasModel | null;
  /**
   * 目标徽记：这个会话在做什么。null 表示「没有目标」，是一个事实，
   * 不是空态——不画徽记比画一个空壳诚实。
   */
  goal: MorrowGoal | null;
  /**
   * 团队工作板：这台机器上 `h-agent team run` 留下的运行记录。
   * 空数组表示「没跑过团队」，不是「还没读」。
   */
  boards: readonly MorrowBoard[];
  /**
   * 交给操作者的文件（`present` 工具的清单）。空数组表示没有交过，
   * 不是「还没读」。
   */
  presents: readonly MorrowPresent[];
  /**
   * 定时任务（`GET /api/schedules`）。空数组表示没有排过任务，
   * 不是「还没读」。
   */
  schedules: readonly MorrowSchedule[];
}

/** 与 `GET /api/schedules` 的一行同形。`nextMs` 为 null 是「这条规则没有下一次」。 */
export interface MorrowSchedule {
  id: string;
  rule: string;
  prompt: string;
  nextMs: number | null;
  lastRunMs: number | null;
  runs: number;
  /** True when the panel paused it; older preview fixtures omit the field. */
  paused?: boolean;
  /** A queued manual run, when the console asked for one. */
  runRequestedMs?: number | null;
  /** registry 读坏时，服务端给的人话诊断。 */
  diagnostics: readonly string[];
}

/** 与 web/src/api/presents 的 Present 同形。 */
export interface MorrowPresent {
  ts: number;
  path: string;
  size: number;
  description: string;
  /** Present only for a remote handoff (`--ssh-fs`). */
  remote?: { target: string; workspace: string };
}

/** 与 GET /api/sessions/{id}/usage 同形；contextWindow 只在能确认时出现。 */
export interface MorrowUsage {
  contextTokens: number;
  contextWindow?: number | null;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  compactions: number;
  turns: number;
  reportedMessages: number;
}

/** 与 web/src/api/teams 的 TeamBoard 同形，只带画布要显示的字段。 */
export interface MorrowBoard {
  board: string;
  team: string;
  createdAt: string | null;
  tasks: Array<{ id: string; subject: string; status: string; owner: string | null }>;
  workers: Array<{
    name: string;
    state: 'finished' | 'failed' | 'unknown' | 'running' | 'waiting';
    note: string;
    /** 只有运行中的 worker 才会写显式进度；缺省时不画一条假进度条。 */
    progress?: number;
  }>;
  diagnostics: string[];
}

/** 与 web/src/api/delivery/goal.ts 的 Goal 同形，但只带标题栏要显示的字段。 */
export interface MorrowGoal {
  text: string;
  status: string;
  /** 已经是「第几轮」（rounds + 1），不是 continuations 计数。 */
  round: number;
  maxRounds: number;
}