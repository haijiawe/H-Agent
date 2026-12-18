// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 团队工作板（搬自 Morrow 的 features/superagent.tsx 与 activity.tsx 里的板面一节）。
// 数据来自 GET /api/teams，是 h-agent team run 留在磁盘上的记录：
// board.json 的任务与 workers/{name}.jsonl 的结束行。
//
// 三条规矩（与 web/src/api/teams 的注释一致）：
//   1. 没跑过团队不是错误，是一块空板。
//   2. worker 的三态（finished / failed / unknown）不许压成布尔：
//      unknown 表示转录里没有 worker/end 行，既不是成功也不是失败。
//   3. diagnostics 是人话，只显示不解析。
import type { JSX } from 'react';
import type { MorrowBoard } from '../shared/types';
import { t as ui } from '../../i18n';

export interface MorrowBoardsProps {
  boards: readonly MorrowBoard[];
  onClose: () => void;
}

const WORKER_LABEL: Record<MorrowBoard['workers'][number]['state'], string> = {
  finished: 'morrow.boards.worker.finished',
  failed: 'morrow.boards.worker.failed',
  unknown: 'morrow.boards.worker.unknown',
  running: 'morrow.boards.worker.running',
  waiting: 'morrow.boards.worker.waiting',
};

const TASK_LABEL: Record<string, string> = {
  pending: 'morrow.boards.task.pending',
  in_progress: 'morrow.boards.task.in_progress',
  completed: 'morrow.boards.task.completed',
};

export function MorrowBoards({ boards, onClose }: MorrowBoardsProps): JSX.Element {
  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.boards.aria')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.boards.title')}</span>
        <span className="mo-spacer" />
        <button
          type="button"
          className="mo-canvas-close"
          onClick={onClose}
          title={ui('morrow.boards.collapse')}
        >
          {ui('morrow.boards.collapse')}
        </button>
      </header>
      <div className="mo-canvas-body">
        {boards.length === 0 ? (
          <div className="mo-canvas-empty">
            <p className="mo-canvas-empty-title">{ui('morrow.boards.emptyTitle')}</p>
            <p className="mo-canvas-empty-hint">{ui('morrow.boards.emptyHint')}</p>
          </div>
        ) : (
          boards.map((board) => (
            <article key={board.board} className="mo-board">
              <h3 className="mo-board-title mo-truncate">{board.team === '' ? board.board : board.team}</h3>
              <p className="mo-board-meta mo-mono">
                {board.createdAt === null ? ui('morrow.boards.noTimestamp') : board.createdAt}
              </p>

              {board.diagnostics.length === 0 ? null : (
                <ul className="mo-board-diagnostics">
                  {board.diagnostics.map((line) => (
                    <li key={line}>{line}</li>
                  ))}
                </ul>
              )}

              <h4 className="mo-board-sub">{ui('morrow.boards.tasks')}</h4>
              <ul className="mo-board-tasks">
                {board.tasks.map((task) => (
                  <li key={task.id} className={'mo-board-task is-' + task.status}>
                    <span className="mo-board-task-status mo-mono">
                      {ui(TASK_LABEL[task.status] ?? task.status)}
                    </span>
                    <span className="mo-board-task-subject mo-truncate">{task.subject}</span>
                    <span className="mo-board-task-owner mo-mono">
                      {task.owner ?? ui('morrow.boards.unassigned')}
                    </span>
                  </li>
                ))}
              </ul>

              <h4 className="mo-board-sub">{ui('morrow.boards.workers')}</h4>
              <ul className="mo-board-workers">
                {board.workers.map((worker) => (
                  <li key={worker.name} className={'mo-board-worker is-' + worker.state}>
                    <span className="mo-board-worker-name mo-mono">{worker.name}</span>
                    <span className="mo-board-worker-state">{ui(WORKER_LABEL[worker.state])}</span>
                    {worker.note === '' ? null : <span className="mo-board-worker-note mo-truncate">{worker.note}</span>}
                  </li>
                ))}
              </ul>
            </article>
          ))
        )}
      </div>
    </section>
  );
}
