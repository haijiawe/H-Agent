// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 参考图的静态 fixture。它只产出 MorrowShellModel，和将来的 agentAdapter.ts
// 完全同形——组件里因此不出现「这份数据是不是 demo」的判断（docs/18 §6）。
//
// 内容刻意写成「正在把 shell 移植进 H」本身：字长、条目数、工具组和计划条
// 都贴近真实会话，好让溢出、折行、工具组状态色在 Wave 1 就能被看见。

import type {
  MorrowBoard,
  MorrowMessage,
  MorrowPresent,
  MorrowSchedule,
  MorrowShellModel,
  MorrowUsage,
  NavSession,
} from './types';
import type { TurnChangeTurn } from '../../state/transcript/turnChanges';

/** 一条会话的 fixture 规格：标题、用户那句话、assistant 的答复。 */
interface DemoSessionSpec {
  id: string;
  title: string;
  group: string;
  meta: string;
  running?: boolean;
  attention?: boolean;
  question: string;
  answer: string;
}

const SPECS: DemoSessionSpec[] = [
  {
    id: 'demo-morrow',
    title: '把 Morrow 的壳移植进 H',
    group: '项目',
    meta: '5/5',
    running: true,
    question:
      '按 docs/18 的 Wave 1 先把壳立起来：token、三栏、标题栏、空态。不要碰 AppFrame，也不要把 Morrow 的 store 搬进来。',
    answer:
      'Wave 1 只搬看得见的东西：Morrow 的墨夜色板、44px 标题栏、240px 左栏和 800px 阅读列。所有选择器都挂在 .morrow-root 下，H 的 :root 一个字节没动。',
  },
  {
    id: 'demo-composer',
    title: '修复 durable 队列与 Composer 信箱',
    group: '项目',
    meta: '2 小时前',
    attention: true,
    question: 'Composer 那 53 处 store 要不要照搬？',
    answer:
      '不照搬。先把草稿、附件、slash、计划模式和发送/停止抽成无 DOM 的 hook，Morrow 的外壳只收 props。这样发送逻辑只有一份。',
  },
  {
    id: 'demo-canvas',
    title: '重构 TeamBoards 跨进程 CAS',
    group: '项目',
    meta: '昨天',
    question: 'PDF 和 Office 预览要不要一起做成吗？',
    answer:
      '第一版只做 54px 画布头与文档页壳。PDF 与 Office 显示「尚未接入」的明确空态，不做点了没反应的按钮。',
  },
  {
    id: 'demo-audit',
    title: '补齐子代理实时控制工具',
    group: '项目',
    meta: '昨天',
    question: 'docs/18 里那张源码行数表还对吗？',
    answer:
      '表里 shell 972、chat 1549、composer 1932、artifacts 4017、components 2237、store 2726 都是旧值；当前磁盘是 1044 / 1642 / 2024 / 4236 / 2380 / 2887。以源码为准。',
  },
  {
    id: 'demo-tokens',
    title: '修复浏览器 helper 临时文件安全',
    group: '临时',
    meta: '周一',
    question: '强调色怎么用才不像霓虹？',
    answer:
      '金色只给关键动作、焦点环和画布编号。背景永远是 --bg 加右上暖金 glow、底部 vignette 和 0.026 的 grain，不做纯黑。',
  },
  {
    id: 'demo-kernel',
    title: '补齐可落地的内核缺口',
    group: '临时',
    meta: '昨天',
    question: '还缺什么可以落地的部分？',
    answer: '按优先级把能验证的缺口拆成小步，每一项都留下测试和证据。',
  },
];

/** 合成的定时任务，形状与 GET /api/schedules 的一行一致。 */
const DEMO_SCHEDULES: MorrowSchedule[] = [
  {
    id: '1c9f0d6ee0aa4b1f9d7a3c5e2b8460f1',
    rule: 'FREQ=WEEKLY;BYDAY=MO,WE,FR;BYHOUR=9;BYMINUTE=0',
    prompt: '把当天的改动过一遍，写下没做完的部分',
    nextMs: 1795766400000,
    lastRunMs: 1795507200000,
    runs: 6,
    diagnostics: [],
  },
  {
    id: '8a4b2d0c3f1e5a7b9c0d2e4f6a8b1c3d',
    rule: 'FREQ=DAILY;BYHOUR=21',
    prompt: '跑一遍夜间回归并汇报失败项',
    nextMs: null,
    lastRunMs: null,
    runs: 0,
    diagnostics: ['这条规则没有下一次触发'],
  },
];

/** 合成的交付清单，形状与 GET /api/presents 的 Present 一致。 */
const DEMO_PRESENTS: MorrowPresent[] = [
  { ts: 1795624331713, path: 'docs/records/18-morrow-shell-execution.md', size: 21402, description: '移植执行单：七个波次与验收' },
  { ts: 1795624300000, path: 'docs/decisions/17-morrow-shell-port.md', size: 18877, description: '视觉规格与组件 props' },
];

/** 一块合成的工作板，形状与 GET /api/teams 的 TeamBoard 一致。 */
const DEMO_BOARD: MorrowBoard[] = [
  {
    board: 'review-20261126-093000',
    team: 'review',
    createdAt: '2026-11-26T09:30:00Z',
    tasks: [
      { id: 't1', subject: '核对 docs/18 的源码行数表', status: 'completed', owner: 'reader' },
      { id: 't2', subject: '把样式细节状态补到 Morrow 规模', status: 'completed', owner: 'stylist' },
      { id: 't3', subject: '画布接真实文档', status: 'in_progress', owner: 'painter' },
      { id: 't4', subject: '跑 typecheck / test / build 验收', status: 'in_progress', owner: 'tester' },
      { id: 't5', subject: '对齐 17 号决策与实现', status: 'in_progress', owner: 'archivist' },
      { id: 't6', subject: '复核右栏与底栏停靠状态', status: 'pending', owner: null },
    ],
    workers: [
      { name: 'reader', state: 'finished', note: '6 个文件读完 · 3 条结论', progress: 100 },
      { name: 'stylist', state: 'finished', note: '24 条规则 · 已回写工作区', progress: 100 },
      { name: 'painter', state: 'running', note: '画布已挂载 · 正在同步文档视图', progress: 64 },
      { name: 'tester', state: 'waiting', note: '被 cargo test 审批阻塞 · 在对话里处理', progress: 52 },
      { name: 'archivist', state: 'running', note: '已比对 4 处差异 · 正在补记录', progress: 71 },
      { name: 'reviewer', state: 'unknown', note: '尚未分配 · 等待认领', progress: 0 },
    ],
    diagnostics: [],
  },
];

/** 上下文账 fixture：真实路由下由 /usage 覆盖。 */
const DEMO_USAGE: MorrowUsage = {
  contextTokens: 87200,
  contextWindow: 128000,
  inputTokens: 42100,
  outputTokens: 17800,
  cacheReadTokens: 18900,
  compactions: 0,
  turns: 1,
  reportedMessages: 4,
};

/** 本轮改动 fixture：只带行号范围和增删行数，不编造代码正文。 */
const DEMO_TURN_CHANGES: TurnChangeTurn[] = [
  {
    turn: 1,
    added: 148,
    removed: 39,
    files: [
      { path: 'web/src/morrow/shell/MorrowHostShell.tsx', added: 48, removed: 12, ranges: [{ from: 1200, to: 1260 }], coarse: false, cut: false, writes: 1 },
      { path: 'web/src/morrow/shell/MorrowTitlebar.tsx', added: 12, removed: 4, ranges: [{ from: 48, to: 70 }], coarse: false, cut: false, writes: 1 },
      { path: 'web/src/morrow/shell/HostConvHeader.tsx', added: 14, removed: 6, ranges: [{ from: 60, to: 92 }], coarse: false, cut: false, writes: 1 },
      { path: 'web/src/state/queue/QueueDock.tsx', added: 9, removed: 2, ranges: [{ from: 30, to: 58 }], coarse: false, cut: false, writes: 1 },
      { path: 'web/src/morrow/shell/MorrowSidebar.tsx', added: 31, removed: 9, ranges: [{ from: 610, to: 680 }], coarse: false, cut: false, writes: 1 },
      { path: 'web/src/components/goals/PlanPanel.tsx', added: 34, removed: 6, ranges: [{ from: 70, to: 130 }], coarse: false, cut: false, writes: 1 },
    ],
  },
];

/** 参考图那条完整对话：用户气泡、思考行、两个工具组、正文、5/5 计划。 */
const FULL_CONVERSATION: MorrowMessage[] = [
  { kind: 'turn', id: 't1', turn: 1 },
  {
    kind: 'user',
    id: 'm1',
    text: '按 docs/18 的 Wave 1 先把壳立起来：token、三栏、标题栏、空态。不要碰 AppFrame，也不要把 Morrow 的 store 搬进来。',
  },
  {
    kind: 'thinking',
    id: 'm2',
    text: '先读 docs/18 与 docs/17，再核对 Morrow 源码里 shell.css 的几何：标题栏 44、左栏 264、中列 800、画布 420。',
    done: true,
  },
  {
    kind: 'exec',
    id: 'm3',
    title: '读取 11 个文件',
    status: 'done',
    items: [
      { id: 'e1', label: 'docs/records/18-morrow-shell-execution.md', status: 'done' },
      { id: 'e2', label: 'docs/decisions/17-morrow-shell-port.md', status: 'done' },
      { id: 'e3', label: 'web/src/App.tsx', status: 'done' },
      { id: 'e4', label: 'Morrow/src/renderer/features/shell.css', status: 'done' },
    ],
  },
  {
    kind: 'assistant',
    id: 'm4',
    text: '壳的形状定下来了：标题栏 44px 三段网格（工作区 / 会话标题 / 状态与画布开关），左栏 240px 取截图档、可切 264px 默认档，中列最大 800px 居中，右画布 360px。\n\nMorrow 的 :root 不进来，所有令牌改挂 .morrow-root；.app / .sidebar / .titlebar 这些和 H 重名的类全部前缀化，所以新会话页和设置页一行都不受影响。',
  },
  {
    kind: 'exec',
    id: 'm5',
    title: '构建与门禁',
    status: 'running',
    items: [
      { id: 'e5', label: 'npm run typecheck', status: 'done' },
      { id: 'e6', label: 'npm test', status: 'running' },
      { id: 'e7', label: 'npm run build', status: 'error' },
    ],
  },
  {
    kind: 'assistant',
    id: 'm6',
    text: '左下角这条计划条与输入区同宽，34px 高，文案只有「计划完成 5/5」——它复述日志里已经写下的事，不在界面上现算进度。\n\n### 三个不变量\n\n1. 只有用户消息做气泡，assistant 直接落在正文上。\n2. 工具组收起 32px，状态色是 `running` 金、`done` patina、`error` rust。\n3. 金色只给关键动作与焦点，`--gold` 不做大面积背景。\n\n```css\n.morrow-root {\n  --bg: #0b0d10;\n}\n```\n\n> 这些规则在 docs/17 §4.4 里，不在组件里。',
    streaming: true,
  },
  {
    kind: 'error',
    id: 'err1',
    message: 'llm openai: transport: 连接尝试失败 (os error 10060)。这一轮没有回答，日志里留着这行。',
    retryable: true,
  },
  { kind: 'turn', id: 't2', turn: 2 },
  {
    kind: 'user',
    id: 'm7',
    text: '右画布的文档页先给个 demo 就行，PDF 和 Office 别假装能打开。',
  },
  {
    kind: 'assistant',
    id: 'm8',
    text: '收到。画布先只有 54px 的画布头与明确的空态，文档页在 Wave 5 接上；PDF 与 Office 一律写「尚未接入」。',
  },
  {
    kind: 'thinking',
    id: 'm9',
    text: '下一步：把标题栏和左栏从 MorrowShell 里拆成独立文件（Wave 2）。',
    done: false,
  },
];

export const demoSessions: NavSession[] = SPECS.map((spec) => ({
  id: spec.id,
  title: spec.title,
  group: spec.group,
  meta: spec.meta,
  ...(spec.running === true ? { running: true } : {}),
  ...(spec.attention === true ? { attention: true } : {}),
}));

/** 参考图那条会话的 id：默认打开它，尺寸验收也按它量。 */
export const DEMO_PRIMARY_ID = 'demo-morrow';

/** 预览里的完整计划：前四步完成、第五步进行中，与界面上的 4/5 一致。 */
const DEMO_PLAN = {
  seq: 1,
  items: [
    { text: '移植色板与字体', status: 'completed' },
    { text: '搭出三栏骨架与左栏会话', status: 'completed' },
    { text: '把对话流与工具组接进中列', status: 'completed' },
    { text: '接入输入区与右画布', status: 'completed' },
    { text: '跑三档宽度与浏览器验收', status: 'in_progress' },
  ],
} as const;

/**
 * 产出整个预览模型。sessionId 为空或认不出来时落在参考图那条会话上，
 * 而不是画一个空壳——预览页的第一屏必须能直接量尺寸。
 */
export function demoModel(sessionId?: string | null): MorrowShellModel {
  const spec = SPECS.find((candidate) => candidate.id === sessionId) ?? SPECS[0]!;
  const primary = spec.id === DEMO_PRIMARY_ID;
  const messages: MorrowMessage[] = primary
    ? FULL_CONVERSATION
    : [
        { kind: 'user', id: spec.id + '-u', text: spec.question },
        { kind: 'assistant', id: spec.id + '-a', text: spec.answer },
      ];
  return {
    source: 'demo',
    workspace: 'H-Agent',
    version: '1.0.1',
    sessions: demoSessions,
    activeSessionId: spec.id,
    title: spec.title,
    status: primary ? 'live' : 'ended',
    messages,
    plan: primary ? { done: 4, total: 5 } : null,
    planDetail: primary ? DEMO_PLAN : null,
    turnChanges: primary ? DEMO_TURN_CHANGES : [],
    usage: primary ? DEMO_USAGE : null,
    goal: primary
      ? { text: '把 Morrow 的壳移植进 H，保留 React/Vite/Rust', status: 'active', round: 2, maxRounds: 5 }
      : null,
    // demo 里给一块合成的工作板：真机上多数机器没跑过 team run，
    // 但预览要能看见这个面板长什么样。真实路由下这里是空数组或真实记录。
    boards: primary ? DEMO_BOARD : [],
    presents: primary ? DEMO_PRESENTS : [],
    schedules: primary ? DEMO_SCHEDULES : [],
    composer: {
      disabled: false,
      running: false,
      model: 'deepseek-v4',
      mode: '默认',
      permission: '工作区内修改',
      permissionValue: 'workspace-write',
      permissionOptions: [
        { value: 'read-only', name: 'read-only', sandbox: 'read-only', approve: 'web' },
        { value: 'workspace-write', name: 'workspace-write', sandbox: 'workspace-write', approve: 'web' },
        { value: 'danger-full-access', name: 'danger-full-access', sandbox: 'full-access', approve: 'never' },
      ],
    },
    canvas: primary
      ? {
          open: true,
          width: 360,
          title: '移植说明',
          tabs: [{ id: 'doc', label: '移植说明.md', active: true }],
          document: {
            kind: 'text',
            title: '移植说明',
            text: '画布头 54px、文档页在 360 宽时 padding 22、字号 14.5、行高 1.78。\n\n文档页本身在 Wave 5 接上；PDF 与 Office 到那时也只有「尚未接入」的空态。',
          },
        }
      : null,
  };
}

// Demo 路由的本地改名/归档/删除：只改 fixture 模型，不写日志。真实路由走
// live 的 rename/archive/remove，不经过这几个叠加函数。

/** 同时改壳标题和当前会话行标题。 */
export function withDemoTitle(model: MorrowShellModel, title: string): MorrowShellModel {
  const active = model.activeSessionId;
  return {
    ...model,
    title,
    sessions: model.sessions.map((session) =>
      session.id === active ? { ...session, title } : session,
    ),
  };
}

/** 把当前会话标成已归档；`archived` 为 false 时原样返回。 */
export function withDemoArchived(model: MorrowShellModel, archived: boolean): MorrowShellModel {
  if (!archived || model.activeSessionId === null) return model;
  const active = model.activeSessionId;
  return {
    ...model,
    sessions: model.sessions.map((session) =>
      session.id === active ? { ...session, archived: true } : session,
    ),
  };
}

/** 从侧栏模型里拿掉一行；`id` 为 null 时原样返回。 */
export function withoutDemoSession(
  model: MorrowShellModel,
  id: string | null,
): MorrowShellModel {
  if (id === null) return model;
  return {
    ...model,
    sessions: model.sessions.filter((session) => session.id !== id),
  };
}