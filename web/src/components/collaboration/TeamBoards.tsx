// The team-board view: what `h-agent team run` left on this machine, as one list.
//
// Three things this pane refuses to do, because the API refuses to know them:
//
//   * It does not call an unfinished worker a failure. `ok: null` is its own
//     state ("unknown") with its own class, because a board read mid-run must not
//     make every worker look broken.
//   * It does not print a parallelism number. `parallel` is always `null` in this
//     build — nothing persists it — so the cell says unknown rather than a
//     plausible default.
//   * It does not derive a percentage, a progress bar or a "time ago" from data
//     that is not there. Counts come from the rows the server sent; nothing else
//     is computed.
//
// It is also read-only and cheap: `load` is one GET, the detail of a board is the
// data already in hand, and expanding a board starts no request.
import { Fragment, useEffect, useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { ApiError } from '../../api/core/client';
import {
  parseBoards,
  taskStatusCounts,
  workerState,
  workerStateCounts,
  type TaskStatusCount,
  type TeamBoard,
  type TeamBoardReport,
  type TeamTask,
  type TeamWorker,
  type WorkerState,
} from '../../api/collaboration/teams';
import { t as ui } from '../../i18n';
import type {
  TeamDispatchReply,
  TeamEnqueueRequest,
  TeamLog,
  TeamRoster,
  TeamStopReply,
  TeamTaskReply,
} from '../../api/control/control';


export interface TeamBoardsProps {
  /**
   * Reads `GET /api/teams` (or the unwrapped `GET /api/teams/{board}`) straight
   * from the client. The component owns the request so the failure state is
   * always the one the contract describes: the error code, plus where the CLI
   * can still answer. It may return the decoded report or the raw body —
   * `parseBoards` accepts either.
   *
   * Pass a stable function (`useCallback`) or a module-level one; a new
   * identity each render is tolerated (it is held in a ref), but the pane then
   * will not re-read when you meant it to.
   */
  load: () => Promise<unknown>;
  /**
   * Start one roster team. Optional: a read-only mount (the default) draws no
   * form, so a page that only observes boards cannot start a model by accident.
   */
  dispatch?: (team: string, maxParallel?: number) => Promise<TeamDispatchReply>;
  /** The CLI-owned roster for the dispatch form. Omitted means a plain input. */
  roster?: () => Promise<TeamRoster>;
  /** Read one board's background log; omitted means no log button. */
  log?: (board: string) => Promise<TeamLog>;
  /** Stop a board. Omitted means no button. */
  stop?: (board: string) => Promise<TeamStopReply>;
  /** Re-run the same team into this board; completed tasks are skipped. */
  retry?: (board: string, team: string) => Promise<TeamDispatchReply>;
  /** Enqueue one task on this board; omitted means no enqueue form. */
  enqueue?: (board: string, request: TeamEnqueueRequest) => Promise<TeamTaskReply>;
  /** Retry one failed task; omitted means no per-task retry button. */
  retryTask?: (board: string, id: string) => Promise<TeamTaskReply>;
  /** Reopen one in-progress task after a restart; omitted means no button. */
  reopenTask?: (board: string, id: string) => Promise<TeamTaskReply>;
}

/** The three states, with the evidence each one stands on. */
const STATE_TEXT: Record<WorkerState, { label: string; hint: string }> = {
  finished: {
    label: 'row.terminal.ok',
    hint: 'dyn.af1cfdd04f',
  },
  failed: {
    label: 'row.failed',
    hint: 'dyn.591a4d6efa',
  },
  unknown: {
    label: 'ui.d9c32a4c3d',
    hint: 'dyn.172a89e064',
  },
};

/** A class-name-safe slug for a status this build may never have seen. */
function statusClass(status: string): string {
  const slug = status.replace(/[^A-Za-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '');
  return slug === '' ? 'none' : slug.toLowerCase();
}

function statusLabel(status: string): string {
  return status === '' ? ui("dyn.3aa9c9a305") : status;
}

/** `n task(s)`, so a count of one does not read as a plural. */
function plural(count: number, one: string, many: string): string {
  return `${String(count)} ${count === 1 ? one : many}`;
}

function describeError(cause: unknown): string {
  // The envelope's code is the stable half; the message is for the operator.
  if (cause instanceof ApiError) return `${cause.code}: ${cause.message}`;
  return cause instanceof Error ? cause.message : String(cause);
}

function TaskCounts({ counts, total }: { counts: readonly TaskStatusCount[]; total: number }) {
  if (total === 0) {
    return (
      <p className="team-board-tasks team-board-tasks-empty">{ui('ui.f274bf1fbb')}<code>board.json</code>{ui('ui.d3add5adeb')}</p>
    );
  }
  return (
    <p className="team-board-tasks">{ui('ui.3172b317f9')}<span className="team-board-total">{String(total)}</span>
      <span className="muted"> — </span>
      {counts.map((entry, index) => (
        <Fragment key={`${entry.status}:${String(index)}`}>
          {index === 0 ? null : <span className="muted"> · </span>}
          <span className={`team-task-count team-task-count-${statusClass(entry.status)}`}>
            {statusLabel(entry.status)} {String(entry.count)}
          </span>
        </Fragment>
      ))}
    </p>
  );
}

function StateCounts({ workers }: { workers: readonly TeamWorker[] }) {
  const counts = workerStateCounts(workers);
  const states: readonly WorkerState[] = ['finished', 'failed', 'unknown'];
  return (
    <p className="team-board-workers">{ui('ui.40531bf0a9')}<span className="team-board-total">{String(workers.length)}</span>
      <span className="muted"> — </span>
      {states.map((state, index) => (
        <Fragment key={state}>
          {index === 0 ? null : <span className="muted"> · </span>}
          <span className={`team-worker-count team-worker-count-${state}`}>
            {ui(STATE_TEXT[state].label)} {String(counts[state])}
          </span>
        </Fragment>
      ))}
    </p>
  );
}

function TaskTable({
  tasks,
  onRetryTask,
  onReopenTask,
}: {
  tasks: readonly TeamTask[];
  onRetryTask?: (id: string) => void;
  onReopenTask?: (id: string) => void;
}) {
  if (tasks.length === 0) {
    return <p className="muted team-board-note">{ui('ui.4ae2a51314')}</p>;
  }
  return (
    <table className="team-board-table">
      <thead>
        <tr>
          <th scope="col">{ui('ui.3537d5ef90')}</th>
          <th scope="col">{ui('ui.3172b317f9')}</th>
          <th scope="col">{ui('ui.62e951a692')}</th>
          <th scope="col">{ui('ui.974d383f36')}</th>
          <th scope="col">{ui('依赖')}</th>
          <th scope="col">{ui('操作')}</th>
        </tr>
      </thead>
      <tbody>
        {tasks.map((task, index) => (
          <tr key={`${task.id}:${String(index)}`}>
            <td className="mono">{task.id === '' ? '—' : task.id}</td>
            <td>
              {task.subject === '' ? <span className="muted">{ui('ui.5ad970235a')}</span> : task.subject}
              {task.lastError !== null && (
                <div className="team-task-last-error">
                  {ui('失败原因：{v1}', { v1: task.lastError })}
                </div>
              )}
            </td>
            <td
              className={`team-task-status team-task-status-${statusClass(task.status)}`}
              title={statusLabel(task.status)}
            >
              {statusLabel(task.status)}
              {task.attempts > 0 && (
                <span className="team-task-attempts">
                  {ui('尝试 {v1} 次', { v1: String(task.attempts) })}
                </span>
              )}
            </td>
            <td className="team-task-owner">
              {task.owner === null ? (
                <span className="muted">{ui('ui.3bb92e6efc')}</span>
              ) : (
                <span className="mono">{task.owner}</span>
              )}
            </td>
            <td className="team-task-blocked">
              {task.blockedBy.length === 0 ? (
                <span className="muted">—</span>
              ) : (
                <span className="mono">{task.blockedBy.join(', ')}</span>
              )}
              {task.waitingOn.length > 0 && (
                <div className="team-task-waiting">
                  {ui('等待依赖：{v1}', { v1: task.waitingOn.join(', ') })}
                </div>
              )}
              {task.missing.length > 0 && (
                <div className="team-task-missing">
                  {ui('缺少依赖：{v1}', { v1: task.missing.join(', ') })}
                </div>
              )}
            </td>
            <td className="team-task-retry">
              {task.status === 'failed' && onRetryTask !== undefined ? (
                <button
                  type="button"
                  className="button team-task-retry-button"
                  onClick={() => onRetryTask(task.id)}
                >
                  {ui('重试该任务')}
                </button>
              ) : task.status === 'in_progress' && onReopenTask !== undefined ? (
                <button
                  type="button"
                  className="button team-task-reopen-button"
                  title={ui('清空认领并回到待办；仅在确认旧进程已退出时使用')}
                  onClick={() => onReopenTask(task.id)}
                >
                  {ui('重新打开')}
                </button>
              ) : (
                <span className="muted">—</span>
              )}
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function WorkerTable({ workers }: { workers: readonly TeamWorker[] }) {
  if (workers.length === 0) {
    return <p className="muted team-board-note">{ui('ui.5a064e38b6')}</p>;
  }
  return (
    <table className="team-board-table">
      <thead>
        <tr>
          <th scope="col">{ui('ui.40531bf0a9')}</th>
          <th scope="col">{ui('ui.62e951a692')}</th>
          <th scope="col">{ui('ui.64af0fd0ca')}</th>
          <th scope="col">{ui('ui.e0361480e3')}</th>
        </tr>
      </thead>
      <tbody>
        {workers.map((worker) => {
          const state = workerState(worker);
          return (
            <tr key={worker.name}>
              <td className="mono">{worker.name}</td>
              <td>
                {/* Three states, three classes: `unknown` is not a muted
                    failure, it is the absence of an answer, and the pill says
                    why in its title instead of guessing. */}
                <span
                  className={`pill team-worker-state team-worker-state-${state}`}
                  title={ui(STATE_TEXT[state].hint)}
                >
                  {ui(STATE_TEXT[state].label)}
                </span>
              </td>
              <td className="mono team-worker-events">
                {worker.events === null ? (
                  <span className="muted">{ui('ui.32833c73bd')}</span>
                ) : (
                  String(worker.events)
                )}
              </td>
              <td className="team-worker-note">
                {worker.note === '' ? (
                  <span className="muted">
                    {state === 'unknown' ? ui("dyn.28f655cc6b") : ui("dyn.4823293f83")}
                  </span>
                ) : (
                  worker.note
                )}
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

function BoardItem({
  board,
  open,
  onToggle,
  onStop,
  onLog,
  onRetry,
  onEnqueue,
  onRetryTask,
  onReopenTask,
}: {
  board: TeamBoard;
  open: boolean;
  onToggle: (board: string) => void;
  onStop?: (board: string) => Promise<TeamStopReply>;
  onLog?: (board: string) => Promise<TeamLog>;
  onRetry?: (board: string, team: string) => Promise<TeamDispatchReply>;
  onEnqueue?: (board: string, request: TeamEnqueueRequest) => Promise<TeamTaskReply>;
  onRetryTask?: (board: string, id: string) => Promise<TeamTaskReply>;
  onReopenTask?: (board: string, id: string) => Promise<TeamTaskReply>;
}) {
  const [stopping, setStopping] = useState(false);
  const [stopError, setStopError] = useState<string | null>(null);
  const [stopNotice, setStopNotice] = useState<string | null>(null);
  const [retrying, setRetrying] = useState(false);
  const [retryNotice, setRetryNotice] = useState<string | null>(null);
  const [retryError, setRetryError] = useState<string | null>(null);
  const [taskRetryError, setTaskRetryError] = useState<string | null>(null);
  const [taskReopenError, setTaskReopenError] = useState<string | null>(null);
  const [enqueueSubject, setEnqueueSubject] = useState('');
  const [enqueueBlocked, setEnqueueBlocked] = useState('');
  const [enqueueMax, setEnqueueMax] = useState('');
  const [enqueueBusy, setEnqueueBusy] = useState(false);
  const [enqueueError, setEnqueueError] = useState<string | null>(null);
  const [log, setLog] = useState<TeamLog | null>(null);
  const [logOpen, setLogOpen] = useState(false);
  const [logError, setLogError] = useState<string | null>(null);
  const [logBusy, setLogBusy] = useState(false);
  // The detail region needs an id `aria-controls` can name. `useId` gives one
  // that is unique per board and safe for a directory name that may contain
  // characters an id could not.
  const detailId = useId();
  const counts = taskStatusCounts(board.tasks);
  const parallel =
    board.parallel === null ? (
      <span className="team-board-parallel team-board-parallel-unknown" title={ui('ui.edaebf2ded')}>{ui('ui.d9c32a4c3d')}</span>
    ) : (
      <span className="team-board-parallel mono">{String(board.parallel)}</span>
    );

  const retryOneTask = (id: string): void => {
    if (onRetryTask === undefined) return;
    setTaskRetryError(null);
    onRetryTask(board.board, id).catch((cause: unknown) => {
      setTaskRetryError(describeError(cause));
    });
  };

  const reopenOneTask = (id: string): void => {
    if (onReopenTask === undefined) return;
    setTaskReopenError(null);
    onReopenTask(board.board, id).catch((cause: unknown) => {
      setTaskReopenError(describeError(cause));
    });
  };

  const submitEnqueue = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    if (onEnqueue === undefined) return;
    const blockedBy = enqueueBlocked
      .split(',')
      .map((entry) => entry.trim())
      .filter((entry) => entry !== '');
    const maxAttempts = Number.parseInt(enqueueMax, 10);
    const request: TeamEnqueueRequest = { subject: enqueueSubject.trim(), blockedBy };
    if (Number.isFinite(maxAttempts) && maxAttempts > 0) request.maxAttempts = maxAttempts;
    setEnqueueBusy(true);
    setEnqueueError(null);
    onEnqueue(board.board, request)
      .then(() => {
        setEnqueueSubject('');
        setEnqueueBlocked('');
        setEnqueueMax('');
      })
      .catch((cause: unknown) => setEnqueueError(describeError(cause)))
      .finally(() => setEnqueueBusy(false));
  };

  return (
    <li className="team-board">
      <div className="team-board-summary">
        <h3 className="team-board-title">
          <span className="mono team-board-team">
            {board.team === '' ? ui("dyn.b9bb29dde1") : board.team}
          </span>{' '}
          <span className="muted team-board-id">{board.board}</span>
        </h3>
        <p className="team-board-meta">{ui('ui.849bb8bd8e')}{' '}
          {board.createdAt === null ? (
            <span className="muted team-board-when">{ui('ui.6478dde454')}</span>
          ) : (
            // The server stamps UTC and says so; the raw string is shown rather
            // than a localised one, because a board's clock is the server's.
            <time className="mono team-board-when" dateTime={board.createdAt}>
              {board.createdAt}
            </time>
          )}
          <span className="muted"> · </span>{ui('ui.bc2cf92d02')}{parallel}
        </p>
        <TaskCounts counts={counts} total={board.tasks.length} />
        <StateCounts workers={board.workers} />
        {board.diagnostics.length > 0 && (
          <p className="team-board-diagnostic-badge">
            <span className="pill pill-warn" title={ui('ui.13b5d95051')}>
              {plural(board.diagnostics.length, ui("dyn.a7ab191393"), ui("dyn.a7ab191393"))}
            </span>
          </p>
        )}
        <button
          type="button"
          className="button team-board-toggle"
          aria-expanded={open}
          aria-controls={detailId}
          aria-label={ui("dyn.6ac6c52ae4", { v1: open ? ui('common.hide') : ui('common.show'), v2: board.board })}
          onClick={() => {
            onToggle(board.board);
          }}
        >
          {open ? ui("dyn.8584921b6d") : ui("dyn.a674cb6988")}
        </button>
        {onStop === undefined ? null : (
          <button
            type="button"
            className="button team-board-stop"
            disabled={stopping}
            title={ui('本进程启动的团队会收到取消请求并在宽限后终止；别的进程启动的板只写取消文件')}
            onClick={() => {
              setStopping(true);
              setStopError(null);
              setStopNotice(null);
              onStop(board.board)
                .then((reply) => {
                  setStopNotice(
                    reply.stopped
                      ? ui('已停止：{v1}', { v1: board.board })
                      : ui('已请求停止：{v1}；该进程由别处启动，将在 worker 边界退出', { v1: board.board }),
                  );
                })
                .catch((cause: unknown) => {
                  setStopError(describeError(cause));
                })
                .finally(() => {
                  setStopping(false);
                });
            }}
          >
            {stopping ? ui('停止中…') : ui('停止')}
          </button>
        )}
        {onRetry === undefined || !board.tasks.some((task) => task.status !== 'completed') ? null : (
          <button
            type="button"
            className="button team-board-retry"
            disabled={retrying}
            title={ui('在同一块板上重跑这支队伍；已完成任务跳过，待办任务重新认领')}
            onClick={() => {
              setRetrying(true);
              setRetryError(null);
              setRetryNotice(null);
              onRetry(board.board, board.team)
                .then((reply) => {
                  setRetryNotice(ui('已重试：{v1}（pid {v2}）', { v1: reply.board, v2: String(reply.pid) }));
                })
                .catch((cause: unknown) => {
                  setRetryError(describeError(cause));
                })
                .finally(() => {
                  setRetrying(false);
                });
            }}
          >
            {retrying ? ui('重试中…') : ui('重试待办')}
          </button>
        )}
        {onLog === undefined ? null : (
          <button
            type="button"
            className="button team-board-log-toggle"
            aria-expanded={logOpen}
            disabled={logBusy}
            onClick={() => {
              if (logOpen) {
                setLogOpen(false);
                return;
              }
              setLogOpen(true);
              setLogBusy(true);
              setLogError(null);
              onLog(board.board)
                .then((value) => {
                  setLog(value);
                })
                .catch((cause: unknown) => {
                  setLogError(describeError(cause));
                })
                .finally(() => {
                  setLogBusy(false);
                });
            }}
          >
            {logBusy ? ui('读取日志…') : logOpen ? ui('收起日志') : ui('日志')}
          </button>
        )}
        {stopError === null ? null : (
          <p className="banner banner-error team-board-stop-error" role="alert">
            {ui('停止失败：{v1}', { v1: stopError })}
          </p>
        )}
        {stopNotice === null ? null : (
          <p className="banner team-board-stop-notice" role="status">
            {stopNotice}
          </p>
        )}
        {retryError === null ? null : (
          <p className="banner banner-error team-board-retry-error" role="alert">
            {ui('重试失败：{v1}', { v1: retryError })}
          </p>
        )}
        {retryNotice === null ? null : (
          <p className="banner team-board-retry-notice" role="status">
            {retryNotice}
          </p>
        )}
        {logOpen ? (
          <div className="team-board-log">
            {logError !== null ? (
              <p className="banner banner-error" role="alert">
                {ui('日志读取失败：{v1}', { v1: logError })}
              </p>
            ) : null}
            {log === null ? (
              logBusy ? <p className="muted">{ui('读取中…')}</p> : null
            ) : (
              <>
                {log.truncated ? (
                  <p className="muted">{ui('日志超过 1 MiB，以下只显示前 1 MiB；完整内容请在本机打开。')}</p>
                ) : null}
                <pre className="mono team-board-log-text">{log.log === '' ? ui('（日志为空）') : log.log}</pre>
              </>
            )}
          </div>
        ) : null}
      </div>
      {open && (
        <div className="team-board-detail" id={detailId}>
          {board.diagnostics.length > 0 && (
            <>
              <h4 className="team-board-detail-head">{ui('ui.e0b4789417')}</h4>
              <ul className="team-board-diagnostics">
                {board.diagnostics.map((line, index) => (
                  <li key={`${String(index)}:${line}`}>{line}</li>
                ))}
              </ul>
            </>
          )}
          <h4 className="team-board-detail-head">{ui('ui.3172b317f9')}</h4>
          {taskRetryError === null ? null : (
            <p className="banner banner-error team-task-retry-error" role="alert">
              {ui('重试失败：{v1}', { v1: taskRetryError })}
            </p>
          )}
          {taskReopenError === null ? null : (
            <p className="banner banner-error team-task-reopen-error" role="alert">
              {ui('重新打开失败：{v1}', { v1: taskReopenError })}
            </p>
          )}
          <TaskTable
            tasks={board.tasks}
            onRetryTask={onRetryTask === undefined ? undefined : retryOneTask}
            onReopenTask={onReopenTask === undefined ? undefined : reopenOneTask}
          />
          {onEnqueue !== undefined && (
            <form className="teams-enqueue" onSubmit={submitEnqueue}>
              <label className="teams-enqueue-label">
                {ui('任务内容')}
                <input
                  className="input teams-enqueue-subject"
                  value={enqueueSubject}
                  onChange={(event) => setEnqueueSubject(event.target.value)}
                  placeholder={ui('这个任务要做什么')}
                  aria-label={ui('任务内容')}
                  autoComplete="off"
                />
              </label>
              <label className="teams-enqueue-label">
                {ui('依赖（逗号分隔）')}
                <input
                  className="input teams-enqueue-blocked"
                  value={enqueueBlocked}
                  onChange={(event) => setEnqueueBlocked(event.target.value)}
                  placeholder={ui('如 t1, t2')}
                  aria-label={ui('依赖（逗号分隔）')}
                  autoComplete="off"
                />
              </label>
              <label className="teams-enqueue-label">
                {ui('尝试次数上限')}
                <input
                  className="input teams-enqueue-max"
                  type="number"
                  min={1}
                  value={enqueueMax}
                  onChange={(event) => setEnqueueMax(event.target.value)}
                  placeholder={ui('默认')}
                  aria-label={ui('尝试次数上限')}
                />
              </label>
              <button
                type="submit"
                className="button button-primary teams-enqueue-submit"
                disabled={enqueueBusy || enqueueSubject.trim() === ''}
              >
                {enqueueBusy ? ui('入队中…') : ui('入队')}
              </button>
            </form>
          )}
          {enqueueError === null ? null : (
            <p className="banner banner-error teams-enqueue-error" role="alert">
              {ui('入队失败：{v1}', { v1: enqueueError })}
            </p>
          )}
          <h4 className="team-board-detail-head">{ui('ui.40531bf0a9')}</h4>
          <WorkerTable workers={board.workers} />
        </div>
      )}
    </li>
  );
}

export function TeamBoards({
  load,
  dispatch,
  roster,
  log,
  stop,
  retry,
  enqueue,
  retryTask,
  reopenTask,
}: TeamBoardsProps) {
  const [report, setReport] = useState<TeamBoardReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reading, setReading] = useState(true);
  const [rosterReport, setRosterReport] = useState<TeamRoster | null>(null);
  const [rosterError, setRosterError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [expanded, setExpanded] = useState<readonly string[]>([]);
  const [team, setTeam] = useState('');
  const [parallel, setParallel] = useState('');
  const [sending, setSending] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [dispatchError, setDispatchError] = useState<string | null>(null);
  const rosterId = useId();

  // The loader is kept in a ref so a parent that passes a fresh arrow each
  // render does not turn into a fetch loop; the effect below re-runs only on an
  // explicit retry, which is the one time a second GET is intended.
  const loadRef = useRef(load);
  useEffect(() => {
    loadRef.current = load;
  }, [load]);

  useEffect(() => {
    let live = true;
    setReading(true);
    setError(null);
    loadRef
      .current()
      .then((value: unknown) => {
        if (!live) return;
        setReport(parseBoards(value));
      })
      .catch((cause: unknown) => {
        if (!live) return;
        // The report is cleared: half a page of stale boards beside an error
        // would read as "these are current and that one failed".
        setReport(null);
        setError(describeError(cause));
      })
      .finally(() => {
        if (live) setReading(false);
      });
    return () => {
      live = false;
    };
  }, [attempt]);

  const rosterRef = useRef(roster);
  useEffect(() => {
    rosterRef.current = roster;
  }, [roster]);

  useEffect(() => {
    const read = rosterRef.current;
    if (read === undefined) return;
    let live = true;
    setRosterError(null);
    read()
      .then((value) => {
        if (live) setRosterReport(value);
      })
      .catch((cause: unknown) => {
        if (!live) return;
        setRosterReport(null);
        setRosterError(describeError(cause));
      });
    return () => {
      live = false;
    };
  }, [attempt]);

  const toggle = (board: string): void => {
    setExpanded((previous) =>
      previous.includes(board)
        ? previous.filter((name) => name !== board)
        : [...previous, board],
    );
  };

  const boards = report?.boards ?? [];
  const maxParallel = Number.parseInt(parallel, 10);

  const submit = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    if (dispatch === undefined || team.trim() === '' || sending) return;
    setSending(true);
    setDispatchError(null);
    setNotice(null);
    dispatch(
      team.trim(),
      Number.isFinite(maxParallel) && maxParallel > 0 ? maxParallel : undefined,
    )
      .then((reply) => {
        setNotice(ui('已派工：{v1}（pid {v2}）', { v1: reply.board, v2: String(reply.pid) }));
        setTeam('');
        setAttempt((previous) => previous + 1);
      })
      .catch((cause: unknown) => {
        setDispatchError(describeError(cause));
      })
      .finally(() => {
        setSending(false);
      });
  };

  const stopBoard = (board: string): Promise<TeamStopReply> => {
    if (stop === undefined) {
      return Promise.reject(new Error(ui('这个挂载没有停止入口')));
    }
    return stop(board).then((reply) => {
      setNotice(
        reply.stopped
          ? ui('已停止：{v1}', { v1: board })
          : ui('已请求停止：{v1}（另一个进程持有）', { v1: board }),
      );
      setAttempt((previous) => previous + 1);
      return reply;
    });
  };

  const retryBoard = (board: string, team: string): Promise<TeamDispatchReply> => {
    if (retry === undefined) {
      return Promise.reject(new Error(ui('这个挂载没有重试入口')));
    }
    return retry(board, team).then((reply) => {
      setNotice(ui('已重试：{v1}（pid {v2}）', { v1: reply.board, v2: String(reply.pid) }));
      setAttempt((previous) => previous + 1);
      return reply;
    });
  };

  const enqueueTaskOnBoard = (
    board: string,
    request: TeamEnqueueRequest,
  ): Promise<TeamTaskReply> => {
    if (enqueue === undefined) {
      return Promise.reject(new Error(ui('这个挂载没有入队入口')));
    }
    return enqueue(board, request).then((reply) => {
      setAttempt((previous) => previous + 1);
      return reply;
    });
  };

  const retryTaskOnBoard = (board: string, id: string): Promise<TeamTaskReply> => {
    if (retryTask === undefined) {
      return Promise.reject(new Error(ui('这个挂载没有重试入口')));
    }
    return retryTask(board, id).then((reply) => {
      setAttempt((previous) => previous + 1);
      return reply;
    });
  };

  const reopenTaskOnBoard = (board: string, id: string): Promise<TeamTaskReply> => {
    if (reopenTask === undefined) {
      return Promise.reject(new Error(ui('这个挂载没有重新打开入口')));
    }
    return reopenTask(board, id).then((reply) => {
      setAttempt((previous) => previous + 1);
      return reply;
    });
  };

  return (
    <section className="teams" aria-label={ui('ui.3d9e5b1255')}>
      <div className="teams-head">
        <h2 className="teams-title">{ui('ui.3d9e5b1255')}</h2>
        <button
          type="button"
          className="button teams-retry"
          onClick={() => {
            setAttempt((previous) => previous + 1);
          }}
          disabled={reading}
        >
          {reading && report === null ? ui("dyn.fcabadb2a7") : ui("dyn.7784972fc8")}
        </button>
      </div>
      <p className="muted teams-note">{ui('ui.f31bae8ea0')}<code>h-agent team run</code>{ui('ui.dcd4550f8e')}</p>
      {rosterError === null ? null : (
        <p className="banner banner-error" role="alert">{ui('名册读取失败：{v1}（仍可手填 slug）', { v1: rosterError })}</p>
      )}

      {dispatch === undefined ? null : (
        <form className="teams-dispatch" onSubmit={submit}>
          <label className="teams-dispatch-label">
            {ui('队伍')}
            <input
              className="input teams-dispatch-team"
              value={team}
              onChange={(event) => {
                setTeam(event.target.value);
              }}
              list={rosterId}
              placeholder={ui('队名 slug')}
              aria-label={ui('队伍 slug')}
              autoComplete="off"
            />
            <datalist id={rosterId}>
              {(rosterReport?.teams ?? []).map((entry) => (
                <option key={entry.slug} value={entry.slug}>
                  {entry.name === entry.slug ? entry.slug : `${entry.name} (${entry.slug})`}
                </option>
              ))}
            </datalist>
          </label>
          <label className="teams-dispatch-label">
            {ui('并行')}
            <input
              className="input teams-dispatch-parallel"
              type="number"
              min={1}
              value={parallel}
              onChange={(event) => {
                setParallel(event.target.value);
              }}
              placeholder={ui('默认')}
              aria-label={ui('最大并行数')}
            />
          </label>
          <button
            type="submit"
            className="button button-primary teams-dispatch-submit"
            disabled={sending || team.trim() === ''}
          >
            {sending ? ui('派工中…') : ui('派工')}
          </button>
        </form>
      )}
      {notice === null ? null : (
        <p className="teams-notice" role="status">{notice}</p>
      )}
      {dispatchError === null ? null : (
        <p className="banner banner-error" role="alert">{ui('派工失败：{v1}', { v1: dispatchError })}</p>
      )}

      {reading && <p className="muted teams-note team-reading">{ui('ui.bb18bc1af4')}</p>}

      {error !== null && (
        <p className="banner banner-error" role="alert">{ui('ui.52b5931e9a')}<code>{error}</code>{ui('ui.f4a0f9b982')}{' '}
          <code>h-agent team list</code>。
        </p>
      )}

      {!reading && error === null && boards.length === 0 && (
        <p className="empty teams-empty">{ui('ui.9ee3bf127f')}<code>h-agent team list</code>{' '}{ui('ui.e9ea260e34')}</p>
      )}

      {boards.length > 0 && (
        <ul className="teams-list">
          {boards.map((board) => (
            <BoardItem
              key={board.board}
              board={board}
              open={expanded.includes(board.board)}
              onToggle={toggle}
              onStop={stop === undefined ? undefined : stopBoard}
              onLog={log}
              onRetry={retry === undefined ? undefined : retryBoard}
              onEnqueue={enqueue === undefined ? undefined : enqueueTaskOnBoard}
              onRetryTask={retryTask === undefined ? undefined : retryTaskOnBoard}
              onReopenTask={reopenTask === undefined ? undefined : reopenTaskOnBoard}
            />
          ))}
        </ul>
      )}
    </section>
  );
}