// Morrow 预览壳里的多智能体协作面板：两条 GET 的只读投影。
//
// 数据来自 crates/server 的 /api/sessions/{id}/subagents 与 /api/teams。前者 fold
// 父会话的 subagent/catalog，后者读磁盘上的 board.json。两条路由都只读，所以这里
// 一个写按钮也不画：参考实现里的 stop / retry / reactivate / 插话 / 验收操作的是
// Electron 主进程，H 的运行由 CLI 的 haijiawe team 管理，画一个点了没用的按钮
// 比少画一个按钮更糟。
//
// 四态严格分开：加载中 / 读失败（原文） / 没有成员也没有看板（一句陈述） / 有数据。
// 两条请求分开管理：一条失败不能把另一条已经读到的事实擦掉。
import { useEffect, useState } from 'react';
import type { JSX } from 'react';
import { captureToken, HaijiaweClient } from '../../api/core/client';
import type { TeamBoardReport, TeamTask } from '../../api/collaboration/teams';
import { flatten, type SubagentRow, type SubagentTree } from '../../api/collaboration/subagents';
import { t as ui } from '../../i18n';
import './morrow-superagent.css';

/** 面板只碰两个 GET，收窄接口而不是收整个 HaijiaweApi，测试只需伪造这两个。 */
export interface SuperAgentApi {
  subagents(id: string): Promise<SubagentTree>;
  teams(): Promise<TeamBoardReport>;
}

export interface MorrowSuperAgentProps {
  /** 当前会话 id；null（预览里没有活动会话）时不发子代理请求。 */
  sessionId: string | null;
  source?: SuperAgentApi;
  onClose: () => void;
}

/** 缺省数据源：沿用其它 Morrow 面板的做法，用页面 token 建一次客户端。 */
let sharedClient: HaijiaweClient | null = null;
function defaultSource(): SuperAgentApi {
  sharedClient ??= new HaijiaweClient({ token: captureToken() });
  return sharedClient;
}

function reason(failure: unknown): string {
  // 原文照贴：失败说的什么就是什么，不在界面上替服务端猜一个更体面的说法。
  return failure instanceof Error ? failure.message : String(failure);
}

/** TaskView 的三种状态在 wire 上是 pending / in_progress / completed。 */
const STATUS_LABEL: Record<string, string> = {
  pending: 'morrow.sa.status.pending',
  in_progress: 'morrow.sa.status.inProgress',
  completed: 'morrow.sa.status.completed',
};

function statusLabel(status: string): string {
  const key = STATUS_LABEL[status];
  return key === undefined ? status : ui(key);
}

/** 状态前缀色用类名标出，而不是靠图标：看板是只读的，颜色只负责区分。 */
function statusClass(status: string): string {
  if (status === 'pending') return 'mo-sa-status is-ready';
  if (status === 'in_progress') return 'mo-sa-status is-running';
  if (status === 'completed') return 'mo-sa-status is-done';
  return 'mo-sa-status is-blocked';
}

function memberLabel(row: SubagentRow): string {
  return row.name ?? row.label ?? row.sessionId;
}

function memberMeta(row: SubagentRow): string {
  const parts = [row.mode];
  if (row.name !== undefined && row.label !== undefined && row.label !== row.name) {
    parts.push(row.label);
  }
  return parts.join(' · ');
}

function TaskRow({ task }: { task: TeamTask }): JSX.Element {
  const [open, setOpen] = useState(false);
  const detailsId = 'mo-sa-task-' + task.id.replace(/[^a-zA-Z0-9_-]/g, '-');
  return (
    <li className="mo-sa-task">
      <button
        type="button"
        className="mo-sa-row"
        aria-expanded={open}
        aria-controls={detailsId}
        onClick={() => setOpen((value) => !value)}
      >
        <span className={statusClass(task.status)}>{statusLabel(task.status)}</span>
        <span className="mo-sa-task-subject mo-truncate">{task.subject || task.id}</span>
      </button>
      {open ? (
        <div id={detailsId} className="mo-sa-detail">
          <p className="mo-sa-detail-line">
            {ui('morrow.sa.taskId', { v1: task.id || ui('morrow.sa.noId') })}
          </p>
          <p className="mo-sa-detail-line">{ui('morrow.sa.statusLine', { v1: statusLabel(task.status) })}</p>
          <p className="mo-sa-detail-line">
            {ui('morrow.sa.owner', { v1: task.owner ?? ui('morrow.sa.unassigned') })}
          </p>
        </div>
      ) : null}
    </li>
  );
}

function MemberRow({ row }: { row: SubagentRow }): JSX.Element {
  const [open, setOpen] = useState(false);
  const detailsId = 'mo-sa-member-' + row.sessionId.replace(/[^a-zA-Z0-9_-]/g, '-');
  // 子代理自己的日志给出的状态：运行中 / 已结束 / 不可读。
  const state = row.diagnostic !== undefined
    ? row.diagnostic.kind
    : row.timing === undefined
      ? ui('morrow.sa.state.unknown')
      : row.timing.active
        ? ui('morrow.sa.state.running')
        : ui('morrow.sa.state.finished');
  return (
    <li className="mo-sa-member">
      <button
        type="button"
        className="mo-sa-row"
        aria-expanded={open}
        aria-controls={detailsId}
        onClick={() => setOpen((value) => !value)}
      >
        <strong className="mo-sa-member-name mo-truncate">{memberLabel(row)}</strong>
        <span className="mo-sa-member-meta mo-truncate">{memberMeta(row)}</span>
        <span className="mo-sa-state">{state}</span>
      </button>
      {open ? (
        <div id={detailsId} className="mo-sa-detail">
          <p className="mo-sa-detail-line">{ui('morrow.sa.session', { v1: row.sessionId })}</p>
          <p className="mo-sa-detail-line">{ui('morrow.sa.path', { v1: row.path })}</p>
          {row.diagnostic === undefined ? null : (
            <p className="mo-sa-detail-line">{row.diagnostic.kind}：{row.diagnostic.detail}</p>
          )}
        </div>
      ) : null}
    </li>
  );
}

export function MorrowSuperAgent({ sessionId, source, onClose }: MorrowSuperAgentProps): JSX.Element {
  const [tree, setTree] = useState<SubagentTree | null>(null);
  const [treeError, setTreeError] = useState<string | null>(null);
  const [boards, setBoards] = useState<TeamBoardReport | null>(null);
  const [boardsError, setBoardsError] = useState<string | null>(null);

  useEffect(() => {
    if (sessionId === null || sessionId === '') return;
    let live = true;
    const api = source ?? defaultSource();
    setTree(null);
    setTreeError(null);
    api.subagents(sessionId).then(
      (next) => {
        if (!live) return;
        setTree(next);
        setTreeError(null);
      },
      (failure: unknown) => {
        if (!live) return;
        setTree(null);
        setTreeError(reason(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [sessionId, source]);

  useEffect(() => {
    let live = true;
    const api = source ?? defaultSource();
    setBoards(null);
    setBoardsError(null);
    api.teams().then(
      (next) => {
        if (!live) return;
        setBoards(next);
        setBoardsError(null);
      },
      (failure: unknown) => {
        if (!live) return;
        setBoards(null);
        setBoardsError(reason(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [source]);

  // 两个数据源都没回来时才是加载中；只要有一边有结论，就画结论。
  const loading = tree === null && treeError === null && boards === null && boardsError === null;
  const members = tree === null ? [] : flatten(tree.subagents);
  const allTasks = boards === null ? [] : boards.boards.flatMap((board) => board.tasks);
  const doneTasks = allTasks.filter((task) => task.status === 'completed').length;
  const noData = !loading && treeError === null && boardsError === null
    && members.length === 0 && allTasks.length === 0;
  const hasData = members.length > 0 || allTasks.length > 0;

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.sa.title')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.sa.title')}</span>
        <span className="mo-spacer" />
        <button
          type="button"
          className="mo-canvas-close"
          onClick={onClose}
          title={ui('morrow.canvas.collapseTitle')}
        >
          {ui('morrow.canvas.collapse')}
        </button>
      </header>
      <div className="mo-canvas-body">
        <p className="mo-sa-note">
          {ui('morrow.sa.notePrefix')}
          <code>haijiawe team</code>
          {ui('morrow.sa.noteSuffix')}
        </p>

        {loading ? (
          <p className="mo-sa-loading">{ui('morrow.sa.loading')}</p>
        ) : (
          <>
            {treeError === null ? null : (
              <div className="mo-sa-error" role="status">
                <p className="mo-sa-error-title">{ui('morrow.sa.treeError')}</p>
                <p className="mo-sa-error-body">{treeError}</p>
              </div>
            )}
            {boardsError === null ? null : (
              <div className="mo-sa-error" role="status">
                <p className="mo-sa-error-title">{ui('morrow.sa.boardError')}</p>
                <p className="mo-sa-error-body">{boardsError}</p>
              </div>
            )}

            {noData ? <p className="mo-sa-empty">{ui('morrow.sa.empty')}</p> : null}

            {hasData ? (
              <>
                <p className="mo-sa-summary">
                  {ui('morrow.sa.summary', {
                    v1: members.length,
                    v2: allTasks.length,
                    v3: doneTasks,
                  })}
                </p>

                {members.length === 0 ? null : (
                  <div className="mo-sa-group">
                    <h3 className="mo-sa-group-title">{ui('morrow.sa.members')}</h3>
                    <ul className="mo-sa-list">
                      {members.map((row) => (
                        <MemberRow key={row.sessionId} row={row} />
                      ))}
                    </ul>
                  </div>
                )}

                {allTasks.length === 0 ? null : (
                  <div className="mo-sa-group">
                    <h3 className="mo-sa-group-title">{ui('morrow.sa.tasks')}</h3>
                    <ul className="mo-sa-list">
                      {allTasks.map((task, index) => (
                        <TaskRow key={task.id + ':' + String(index)} task={task} />
                      ))}
                    </ul>
                  </div>
                )}
              </>
            ) : null}
          </>
        )}
      </div>
    </section>
  );
}
