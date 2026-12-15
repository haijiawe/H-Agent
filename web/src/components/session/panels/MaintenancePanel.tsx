// 工作树与恢复点面板。
//
// 这两类东西以前只能在模型工具或 CLI 里看到；这里把它们接到真实 HTTP 路由，
// 不画演示数据。工作树动作是 git 的四个动作；恢复点只能列、恢复、丢弃——
// 新建恢复点属于文件工具在写入前的自动行为，不该由面板凭空造一个空快照。
import { useEffect, useState } from 'react';
import type { JSX } from 'react';
import type { HaijiaweApi } from '../../../api/core/client';
import type {
  CheckpointReport,
  CheckpointRow,
  WorktreeAction,
  WorktreeReport,
  WorktreeRow,
} from '../../../api/control/maintenance';
import { t as ui } from '../../../i18n';
import './maintenance-panel.css';

type Tab = 'worktrees' | 'checkpoints';

export interface MaintenancePanelProps {
  api: HaijiaweApi;
  sessionId: string;
  onClose(): void;
}

function failureText(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

function failureSummary(text: string): string {
  if (/not a git repository|not a git repo/i.test(text)) {
    return ui('这个工作区不是 Git 仓库，工作树需要一个仓库才能用。');
  }
  if (/worktree list failed/i.test(text)) return ui('列不出工作树。');
  return text;
}

function LoadFailure({ text, onRetry }: { text: string; onRetry(): void }): JSX.Element {
  return (
    <div className="hs-maint-load-error" role="alert">
      <p className="hs-maint-error">{ui('读不出来：{v1}', { v1: failureSummary(text) })}</p>
      <details className="hs-maint-raw">
        <summary>{ui('技术细节')}</summary>
        <pre>{text}</pre>
      </details>
      <button type="button" className="hs-maint-action" onClick={onRetry}>{ui('再试一次')}</button>
    </div>
  );
}

function bytesText(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function whenText(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return ui('时间未记录');
  return new Date(ms).toLocaleString();
}

function WorktreeRowView({
  row,
  busy,
  onAction,
}: {
  row: WorktreeRow;
  busy: boolean;
  onAction(action: WorktreeAction): void;
}): JSX.Element {
  return (
    <li className="hs-maint-row" data-testid={`worktree-${row.name}`}>
      <div className="hs-maint-main">
        <div className="hs-maint-title">
          <span className="mo-mono">{row.name}</span>
          <span className="hs-maint-branch mo-mono">{row.branch}</span>
          {row.managed ? <span className="hs-maint-tag">{ui('子代理')}</span> : null}
        </div>
        <div className="hs-maint-path mo-mono" title={row.path}>{row.path}</div>
      </div>
      <div className="hs-maint-actions">
        <button type="button" className="hs-maint-action" disabled={busy} onClick={() => onAction('merge')}>
          {ui('合并')}
        </button>
        <button type="button" className="hs-maint-action" disabled={busy} onClick={() => onAction('reclaim')}>
          {ui('回收')}
        </button>
        <button type="button" className="hs-maint-action hs-maint-danger" disabled={busy} onClick={() => onAction('remove')}>
          {ui('删除')}
        </button>
      </div>
    </li>
  );
}

function CheckpointRowView({
  row,
  busy,
  onRestore,
  onDiscard,
}: {
  row: CheckpointRow;
  busy: boolean;
  onRestore(): void;
  onDiscard(): void;
}): JSX.Element {
  return (
    <li className="hs-maint-row" data-testid={`checkpoint-${row.id}`}>
      <div className="hs-maint-main">
        <div className="hs-maint-title">
          <span className="mo-mono">{row.id.slice(0, 8)}</span>
          <span className="hs-maint-branch">{row.reason || row.source || ui('写前快照')}</span>
        </div>
        <div className="hs-maint-path">
          {whenText(row.createdAt)} · {row.files} {ui('个文件')} · {bytesText(row.bytes)}
        </div>
      </div>
      <div className="hs-maint-actions">
        <button type="button" className="hs-maint-action" disabled={busy} onClick={onRestore}>
          {ui('maint.restore')}
        </button>
        <button type="button" className="hs-maint-action hs-maint-danger" disabled={busy} onClick={onDiscard}>
          {ui('丢弃')}
        </button>
      </div>
    </li>
  );
}

export function MaintenancePanel({ api, sessionId, onClose }: MaintenancePanelProps): JSX.Element {
  const [tab, setTab] = useState<Tab>('worktrees');
  const [worktrees, setWorktrees] = useState<WorktreeReport | null>(null);
  const [checkpoints, setCheckpoints] = useState<CheckpointReport | null>(null);
  const [worktreeError, setWorktreeError] = useState<string | null>(null);
  const [checkpointError, setCheckpointError] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  const [actionError, setActionError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [confirming, setConfirming] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setWorktrees(null);
    setCheckpoints(null);
    setWorktreeError(null);
    setCheckpointError(null);
    api.worktrees(sessionId).then(
      (next) => {
        if (live) setWorktrees(next);
      },
      (failure: unknown) => {
        if (live) setWorktreeError(failureText(failure));
      },
    );
    api.checkpoints(sessionId).then(
      (next) => {
        if (live) setCheckpoints(next);
      },
      (failure: unknown) => {
        if (live) setCheckpointError(failureText(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId, reloadKey]);

  async function runWorktree(action: WorktreeAction, target: string): Promise<void> {
    const key = `worktree:${action}:${target}`;
    setBusy(key);
    setActionError(null);
    setNotice(null);
    try {
      setWorktrees(await api.worktreeAction(sessionId, action, target));
      setNotice(
        action === 'create'
          ? ui('已创建工作树 {v1}', { v1: target })
          : action === 'merge'
            ? ui('已合并 {v1}', { v1: target })
            : action === 'reclaim'
              ? ui('已回收 {v1}', { v1: target })
              : ui('已删除 {v1}', { v1: target }),
      );
      setName('');
      setConfirming(null);
    } catch (failure: unknown) {
      setActionError(failureText(failure));
    } finally {
      setBusy(null);
    }
  }

  async function createWorktree(): Promise<void> {
    const target = name.trim();
    if (target === '') {
      setActionError(ui('工作树名字不能为空。'));
      return;
    }
    await runWorktree('create', target);
  }

  async function restore(id: string): Promise<void> {
    setBusy(`restore:${id}`);
    setActionError(null);
    setNotice(null);
    try {
      const reply = await api.restoreCheckpoint(sessionId, id);
      setCheckpoints(reply.checkpoints);
      setNotice(
        reply.partial
          ? ui('部分恢复：{v1}', { v1: reply.failed ?? ui('有文件没有写回') })
          : ui('已恢复 {v1} 个文件', { v1: String(reply.restored.length) }),
      );
    } catch (failure: unknown) {
      setActionError(failureText(failure));
    } finally {
      setBusy(null);
    }
  }

  async function discard(id: string): Promise<void> {
    setBusy(`discard:${id}`);
    setActionError(null);
    setNotice(null);
    try {
      setCheckpoints(await api.discardCheckpoint(sessionId, id));
      setNotice(ui('已丢弃这个恢复点'));
      setConfirming(null);
    } catch (failure: unknown) {
      setActionError(failureText(failure));
    } finally {
      setBusy(null);
    }
  }

  const retry = (): void => {
    setReloadKey((n) => n + 1);
  };

  return (
    <section className="hs-maint" aria-label={ui('工作树与恢复点')}>
      <header className="hs-maint-head">
        <span className="hs-maint-heading">{ui('工作树与恢复点')}</span>
        <div className="hs-maint-tabs" role="tablist" aria-label={ui('维护类型')}>
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'worktrees'}
            className={`hs-maint-tab${tab === 'worktrees' ? ' is-on' : ''}`}
            onClick={() => setTab('worktrees')}
          >
            {ui('工作树')}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'checkpoints'}
            className={`hs-maint-tab${tab === 'checkpoints' ? ' is-on' : ''}`}
            onClick={() => setTab('checkpoints')}
          >
            {ui('恢复点')}
          </button>
        </div>
        <button type="button" className="hs-maint-close" onClick={onClose}>{ui('收起')}</button>
      </header>

      {notice === null ? null : <p className="hs-maint-notice" role="status">{notice}</p>}
      {actionError === null ? null : <p className="hs-maint-error" role="alert">{actionError}</p>}

      {tab === 'worktrees' ? (
        <div className="hs-maint-body">
          <form
            className="hs-maint-create"
            onSubmit={(event) => {
              event.preventDefault();
              void createWorktree();
            }}
          >
            <label className="hs-maint-field">
              <span>{ui('新工作树')}</span>
              <input
                value={name}
                maxLength={64}
                onChange={(event) => setName(event.target.value)}
                placeholder={ui('例如 turn-2')}
              />
            </label>
            <button type="submit" className="hs-maint-primary" disabled={busy !== null}>
              {busy !== null && busy.startsWith('worktree:create') ? ui('创建中…') : ui('创建')}
            </button>
          </form>
          {worktreeError !== null ? (
            <LoadFailure text={worktreeError} onRetry={retry} />
          ) : worktrees === null ? (
            <p className="hs-maint-idle">{ui('读取中…')}</p>
          ) : (
            <>
              <p className="hs-maint-hint mo-mono" title={worktrees.root}>{worktrees.root}</p>
              {worktrees.diagnostics.map((line) => (
                <p className="hs-maint-note" key={line}>{line}</p>
              ))}
              {worktrees.worktrees.length === 0 ? (
                <p className="hs-maint-idle">{ui('还没有工作树。新建一个后，模型可以在里面改文件而不弄脏主工作区。')}</p>
              ) : (
                <ul className="hs-maint-list">
                  {worktrees.worktrees.map((row) => (
                    <WorktreeRowView
                      key={`${row.managed ? 'managed' : 'workspace'}:${row.name}`}
                      row={row}
                      busy={busy !== null}
                      onAction={(action) => {
                        if (action === 'remove' || action === 'reclaim') {
                          if (confirming !== `worktree:${action}:${row.name}`) {
                            setConfirming(`worktree:${action}:${row.name}`);
                            setNotice(
                              action === 'remove'
                                ? ui('再点一次“删除”会丢弃这个工作树里未提交的改动。')
                                : ui('再点一次“回收”会删除这个已经合并且干净的工作树。'),
                            );
                            return;
                          }
                        }
                        void runWorktree(action, row.name);
                      }}
                    />
                  ))}
                </ul>
              )}
            </>
          )}
        </div>
      ) : (
        <div className="hs-maint-body">
          {checkpointError !== null ? (
            <LoadFailure text={checkpointError} onRetry={retry} />
          ) : checkpoints === null ? (
            <p className="hs-maint-idle">{ui('读取中…')}</p>
          ) : (
            <>
              <p className="hs-maint-hint mo-mono" title={checkpoints.path}>{checkpoints.path}</p>
              {checkpoints.diagnostics.map((line) => (
                <p className="hs-maint-note" key={line}>{line}</p>
              ))}
              {checkpoints.checkpoints.length === 0 ? (
                <p className="hs-maint-idle">{ui('还没有恢复点。文件工具在第一次写入前会自动留一个。')}</p>
              ) : (
                <ul className="hs-maint-list">
                  {checkpoints.checkpoints.map((row) => (
                    <CheckpointRowView
                      key={row.id}
                      row={row}
                      busy={busy !== null}
                      onRestore={() => void restore(row.id)}
                      onDiscard={() => {
                        if (confirming !== `discard:${row.id}`) {
                          setConfirming(`discard:${row.id}`);
                          setNotice(ui('再点一次“丢弃”会删掉这个快照；工作区里的文件不会被改动。'));
                          return;
                        }
                        void discard(row.id);
                      }}
                    />
                  ))}
                </ul>
              )}
            </>
          )}
        </div>
      )}
    </section>
  );
}
