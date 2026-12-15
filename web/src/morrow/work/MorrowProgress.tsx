// 进展浮窗：把这一会话已有的四条只读数据折成「一句话 + 三块统计」。
//
// 信息结构照 Morrow-src 的 ProgressDock，但 H 没有 Electron 的 island/studio/
// sideChat/openExternal/revealArtifact，所以这里不画任何外跳按钮。唯一能点的是胶囊、
// 三块统计和收起按钮：要么切展开态，要么展开明细，不改变世界。
//
// 四态严格分开：加载中 / 读失败（原文照贴） / 全部为空（一句陈述） / 有数据。
// 数据来自 client.ts 已有的四个方法，不另造进度事件，也不改后端。
import { useEffect, useState } from 'react';
import type { JSX } from 'react';
import {
  captureToken,
  HaijiaweClient,
  type Activity,
  type ActivityCall,
  type Plan,
} from '../../api/core/client';
import type { Goal } from '../../api/delivery/goal';
import type { SubagentTree } from '../../api/collaboration/subagents';
import { t as ui } from '../../i18n';
import './morrow-progress.css';

/** 面板只碰四个 GET；测试用这个窄接口，不必伪造整张 HaijiaweApi。 */
export interface ProgressApi {
  todos(id: string): Promise<Plan>;
  activity(id: string, limit?: number): Promise<Activity>;
  subagents(id: string): Promise<SubagentTree>;
  getGoal(id: string): Promise<Goal | null>;
}

export interface MorrowProgressProps {
  sessionId: string | null;
  source?: ProgressApi;
  onClose: () => void;
}

/** 缺省数据源：沿用其它 Morrow 面板，用页面 token 建一次客户端。 */
let sharedClient: HaijiaweClient | null = null;
function defaultSource(): ProgressApi {
  sharedClient ??= new HaijiaweClient({ token: captureToken() });
  return sharedClient;
}

/** 失败原文照贴；后端的话比这里的兜底有用，空消息才用兜底。 */
export function progressFailure(failure: unknown, fallback: string): string {
  if (failure instanceof Error && failure.message !== '') return failure.message;
  return fallback;
}

/** 一次请求的结局。`failed` 保存原文，画出来让读者自己判断是哪条路由坏了。 */
type Outcome<T> =
  | { kind: 'loading' }
  | { kind: 'failed'; message: string }
  | { kind: 'ready'; value: T };

interface Snapshot {
  todos: Outcome<Plan>;
  activity: Outcome<Activity>;
  subagents: Outcome<SubagentTree>;
  goal: Outcome<Goal | null>;
}

const LOADING: Snapshot = {
  todos: { kind: 'loading' },
  activity: { kind: 'loading' },
  subagents: { kind: 'loading' },
  goal: { kind: 'loading' },
};

/** 四块各自计数的原因：一条失败不能把另一条已经读到的事实擦掉。 */
function settledCount(snapshot: Snapshot): number {
  return [snapshot.todos, snapshot.activity, snapshot.subagents, snapshot.goal]
    .filter((entry) => entry.kind !== 'loading').length;
}

function load<T>(
  request: Promise<T>,
  fallback: string,
  set: (outcome: Outcome<T>) => void,
  live: () => boolean,
): void {
  request.then(
    (value) => {
      if (!live()) return;
      set({ kind: 'ready', value });
    },
    (failure: unknown) => {
      if (!live()) return;
      set({ kind: 'failed', message: progressFailure(failure, fallback) });
    },
  );
}

/** 统计卡默认折叠；展开按钮带 aria-expanded，不是点了没反应的装饰。 */
function StatCard({
  label,
  summary,
  detailLabel,
  rows,
}: {
  label: string;
  summary: string;
  detailLabel: string;
  rows: string[];
}): JSX.Element {
  const [open, setOpen] = useState(false);
  const detailsId = 'mo-progress-' + label.replace(/[^a-zA-Z0-9_-]/g, '-');
  return (
    <div className="mo-progress-stat">
      <button
        type="button"
        className="mo-progress-stat-button"
        aria-expanded={open}
        aria-controls={detailsId}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="mo-progress-stat-label">{label}</span>
        <strong className="mo-progress-stat-summary">{summary}</strong>
      </button>
      {open ? (
        <div id={detailsId} className="mo-progress-stat-detail">
          <p className="mo-progress-detail-label">{detailLabel}</p>
          {rows.length === 0 ? (
            <p className="mo-progress-detail-empty">{ui('morrow.progress.detailEmpty')}</p>
          ) : (
            <ul className="mo-progress-detail-list">
              {rows.map((row, index) => (
                <li key={row + ':' + String(index)} className="mo-progress-detail-row">
                  {row}
                </li>
              ))}
            </ul>
          )}
        </div>
      ) : null}
    </div>
  );
}

/** 读失败逐条列出；原文照贴，且不会被空态盖掉。 */
function Errors({ entries }: { entries: Array<{ route: string; message: string }> }): JSX.Element | null {
  if (entries.length === 0) return null;
  return (
    <div className="mo-progress-errors" role="status">
      {entries.map((entry) => (
        <p key={entry.route} className="mo-progress-error">
          <span className="mo-progress-error-route">{entry.route}</span>
          <span className="mo-progress-error-message">{entry.message}</span>
        </p>
      ))}
    </div>
  );
}

/** 目标那一句：没有目标时是陈述，不是错误。 */
function objective(snapshot: Snapshot): string {
  if (snapshot.goal.kind === 'loading') return ui('morrow.progress.objectiveLoading');
  if (snapshot.goal.kind === 'failed') return ui('morrow.progress.objectiveFailed');
  const goal = snapshot.goal.value;
  if (goal === null || goal.text.trim() === '') return ui('morrow.progress.objectiveNone');
  return goal.text;
}

/** 运行中的调用单独标出：统计数字不会被它吞掉，明细里也有它自己的位置。 */
function runningCalls(calls: readonly ActivityCall[]): ActivityCall[] {
  return calls.filter((call) => call.state === 'running');
}

export function MorrowProgress({ sessionId, source, onClose }: MorrowProgressProps): JSX.Element {
  const [expanded, setExpanded] = useState(true);
  const [snapshot, setSnapshot] = useState<Snapshot>(LOADING);

  useEffect(() => {
    if (sessionId === null || sessionId === '') {
      setSnapshot(LOADING);
      return undefined;
    }
    let live = true;
    const api = source ?? defaultSource();
    setSnapshot(LOADING);
    const patch = (part: Partial<Snapshot>): void => {
      if (live) setSnapshot((prev) => ({ ...prev, ...part }));
    };
    load(api.todos(sessionId), ui('morrow.progress.readTodosFailed'), (v) => patch({ todos: v }), () => live);
    load(api.activity(sessionId, 100), ui('morrow.progress.readActivityFailed'), (v) => patch({ activity: v }), () => live);
    load(api.subagents(sessionId), ui('morrow.progress.readSubagentsFailed'), (v) => patch({ subagents: v }), () => live);
    load(api.getGoal(sessionId), ui('morrow.progress.readGoalFailed'), (v) => patch({ goal: v }), () => live);
    return () => {
      live = false;
    };
  }, [sessionId, source]);

  const todos = snapshot.todos.kind === 'ready' ? snapshot.todos.value : null;
  const activity = snapshot.activity.kind === 'ready' ? snapshot.activity.value : null;
  const tree = snapshot.subagents.kind === 'ready' ? snapshot.subagents.value : null;
  const total = todos?.todos.length ?? 0;
  const completed = todos?.todos.filter((item) => item.status === 'completed').length ?? 0;
  const calls = activity?.calls ?? [];
  const running = runningCalls(calls);
  const members = tree?.count ?? 0;
  const errors = [
    snapshot.todos.kind === 'failed' ? { route: ui('morrow.progress.route.todos'), message: snapshot.todos.message } : null,
    snapshot.activity.kind === 'failed' ? { route: ui('morrow.progress.route.activity'), message: snapshot.activity.message } : null,
    snapshot.subagents.kind === 'failed' ? { route: ui('morrow.progress.route.subagents'), message: snapshot.subagents.message } : null,
    snapshot.goal.kind === 'failed' ? { route: ui('morrow.progress.route.goal'), message: snapshot.goal.message } : null,
  ].filter((entry): entry is { route: string; message: string } => entry !== null);

  const loading = settledCount(snapshot) === 0;
  const noData = !loading && errors.length === 0 && total === 0 && calls.length === 0 && members === 0
    && (snapshot.goal.kind === 'ready' && snapshot.goal.value === null);
  const hasData = total > 0 || calls.length > 0 || members > 0
    || (snapshot.goal.kind === 'ready' && snapshot.goal.value !== null);

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.progress.title')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.progress.title')}</span>
        <button
          type="button"
          className="mo-progress-pill"
          aria-expanded={expanded}
          aria-controls="mo-progress-float"
          onClick={() => setExpanded((value) => !value)}
        >
          {expanded
            ? ui('morrow.progress.collapsePill')
            : running.length > 0
              ? ui('morrow.progress.expandPillRunning', { v1: running.length })
              : ui('morrow.progress.expandPill')}
        </button>
        <button
          type="button"
          className="mo-canvas-close"
          onClick={onClose}
          title={ui('morrow.canvas.collapseTitle')}
        >
          {ui('morrow.canvas.collapse')}
        </button>
      </header>
      <div className="mo-canvas-body mo-progress-body">
        <div className="mo-progress-float" id="mo-progress-float" hidden={!expanded}>
          <p className="mo-progress-objective">{objective(snapshot)}</p>

          {loading ? (
            <p className="mo-progress-loading">{ui('morrow.progress.loading')}</p>
          ) : null}
          <Errors entries={errors} />
          {noData ? <p className="mo-progress-empty">{ui('morrow.progress.empty')}</p> : null}

          {hasData ? (
            <div className="mo-progress-stats">
              <StatCard
                label={ui('morrow.progress.planLabel')}
                summary={ui('morrow.progress.planSummary', { v1: total, v2: completed })}
                detailLabel={ui('morrow.progress.planDetail')}
                rows={
                  todos?.todos.map((item, index) =>
                    String(index + 1) + '. ' + item.text + ' — ' + item.status,
                  ) ?? []
                }
              />
              <StatCard
                label={ui('morrow.progress.toolsLabel')}
                summary={
                  running.length > 0
                    ? ui('morrow.progress.toolsSummaryRunning', {
                        v1: calls.length,
                        v2: running.length,
                      })
                    : ui('morrow.progress.toolsSummary', { v1: calls.length })
                }
                detailLabel={
                  running.length > 0
                    ? ui('morrow.progress.toolsDetailRunning')
                    : ui('morrow.progress.toolsDetail')
                }
                rows={
                  running.length > 0
                    ? [
                        ui('morrow.progress.runningRow', {
                          v1: running.map((call) => call.tool + '#' + call.callId).join(', '),
                        }),
                      ]
                    : calls.map((call) => call.tool + ' — ' + call.state)
                }
              />
              <StatCard
                label={ui('morrow.progress.subagentsLabel')}
                summary={ui('morrow.progress.subagentsSummary', { v1: members })}
                detailLabel={ui('morrow.progress.subagentsDetail')}
                rows={
                  tree === null
                    ? []
                    : tree.subagents.flatMap((row) => [
                        row.name ?? row.label ?? row.sessionId,
                        ...row.children.map((child) => '  ' + (child.name ?? child.label ?? child.sessionId)),
                      ])
                }
              />
            </div>
          ) : null}
        </div>
        {!expanded ? (
          <p className="mo-progress-collapsed">{ui('morrow.progress.collapsed')}</p>
        ) : null}
      </div>
    </section>
  );
}
