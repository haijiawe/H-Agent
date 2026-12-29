// The children a session delegated to, with how long each one took.
//
// Everything shown here comes from the log: the rows are the parent's
// `subagent/catalog` entries and the timings are folds of each child's own
// turns. The panel adds no state of its own beyond the last read, because the
// answer is cheap (two file reads) and stale numbers are worse than a short
// wait.
//
// Three silences on purpose:
// - no children, no panel: a session that never delegated should not carry an
//   empty box saying so;
// - a failed read prints one quiet line pointing at the CLI, because the
//   sessions still works and the operator still has `h-agent subagent tree`;
// - a child whose log is unreadable keeps its row with the diagnostic, since
//   hiding it would make it look like a child that never existed.
import { describeState, flatten, formatSettled, modeLabel, type SubagentRow, type SubagentTree } from '../../api/collaboration/subagents';
import { t as ui } from '../../i18n';
import { useState } from 'react';


export interface SubagentPanelProps {
  tree: SubagentTree | null;
  error?: string | null;
  /**
   * Append a turn to a continuable child. Omitted means the panel stays
   * read-only, so a page that only observes a tree cannot start a model.
   */
  onPrompt?: (child: string, text: string) => Promise<void>;
  /** Write the cancel marker. Omitted means no stop button. */
  onInterrupt?: (child: string) => Promise<void>;
  /** Create a new one-shot child. Omitted means no create button. */
  onSpawn?: (prompt: string) => Promise<void>;
  /**
   * Re-run a settled child as a fresh child with the same prompt, label, mode
   * and tools. Omitted means no retry button.
   */
  onRetry?: (child: string) => Promise<void>;
  /**
   * Open this child's own transcript in the right-hand window. Omitted means
   * the panel stays a directory: a page that cannot read child logs must not
   * pretend a row is clickable.
   */
  onOpen?: (row: SubagentRow) => void;
}

function title(row: SubagentRow): string {
  const parts = [row.path, modeLabel(row.mode)];
  if (row.label !== undefined) parts.push(row.label);
  return parts.join(' · ');
}

export function SubagentPanel({ tree, error, onPrompt, onInterrupt, onSpawn, onRetry, onOpen }: SubagentPanelProps) {
  const [target, setTarget] = useState<string | null>(null);
  const [text, setText] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [spawnText, setSpawnText] = useState('');
  const [spawnOpen, setSpawnOpen] = useState(false);

  const run = (key: string, action: () => Promise<void>, done: string): void => {
    setBusy(key);
    setActionError(null);
    setNotice(null);
    action()
      .then(() => {
        setNotice(done);
        setTarget(null);
        setText('');
      })
      .catch((cause: unknown) => {
        setActionError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        setBusy(null);
      });
  };

  if (error !== undefined && error !== null) {
    return (
      <section className="subagents" aria-label={ui('ui.232d2c850c')}>
        <p className="subagents-empty">{ui('ui.f00bacdc9f')}<code>{error}</code>{ui('ui.c781cb5122')}<code>h-agent subagent tree</code>
        </p>
      </section>
    );
  }
  const spawnButton =
    onSpawn === undefined ? null : (
      <button
        type="button"
        className="button subagents-new"
        onClick={() => {
          setSpawnOpen(!spawnOpen);
          setActionError(null);
        }}
      >
        {spawnOpen ? ui('收起') : ui('新建子代理')}
      </button>
    );
  const spawnForm =
    onSpawn === undefined || !spawnOpen ? null : (
      <form
        className="subagent-prompt subagents-spawn-form"
        onSubmit={(event) => {
          event.preventDefault();
          const trimmed = spawnText.trim();
          if (trimmed === '' || busy !== null) return;
          setBusy('spawn');
          setActionError(null);
          setNotice(null);
          onSpawn(trimmed)
            .then(() => {
              setSpawnText('');
              setSpawnOpen(false);
              setNotice(ui('已创建子代理；它写入自己的日志，完成后出现在列表里'));
            })
            .catch((cause: unknown) => {
              setActionError(cause instanceof Error ? cause.message : String(cause));
            })
            .finally(() => setBusy(null));
        }}
      >
        <p className="muted subagent-spawn-note">
          {ui('新建一个纯对话子代理（不装配工具）。它有自己的会话日志，父会话只记录目录行。')}
        </p>
        <textarea
          className="input subagent-prompt-text"
          value={spawnText}
          rows={3}
          placeholder={ui('这个子代理要做什么')}
          aria-label={ui('新子代理的指令')}
          onChange={(event) => setSpawnText(event.target.value)}
        />
        <div className="subagents-form-actions">
          <button
            type="submit"
            className="button button-primary"
            disabled={busy !== null || spawnText.trim() === ''}
          >
            {busy === 'spawn' ? ui('创建中…') : ui('创建')}
          </button>
        </div>
      </form>
    );
  if (tree === null) return null;
  const rows = flatten(tree.subagents);
  const timed = rows.filter((row) => row.timing !== undefined);
  return (
    <section className="subagents" aria-label={ui('ui.232d2c850c')}>
      <div className="subagents-head">
        <h3 className="subagents-title">{ui('ui.2ab95ca68a')}{String(tree.count)}{ui('ui.640606938e')}</h3>
        {spawnButton}
      </div>
      {spawnForm}
      {rows.length === 0 ? null : (
        <p className="subagents-worktime muted">
          {timed.length === 0
            ? ui('工时：暂无计时')
            : ui('工时：累计 {v1} · {v2} 轮 · {v3} 进行中', {
                v1: formatSettled(
                  timed.reduce((sum, row) => sum + (row.timing?.settledMs ?? 0), 0),
                ),
                v2: String(timed.reduce((sum, row) => sum + (row.timing?.turns ?? 0), 0)),
                v3: String(timed.filter((row) => row.timing?.active === true).length),
              })}
        </p>
      )}
      {notice === null ? null : <p className="subagents-notice" role="status">{notice}</p>}
      {actionError === null ? null : (
        <p className="banner banner-error" role="alert">{ui('子代理操作失败：{v1}', { v1: actionError })}</p>
      )}
      {rows.length === 0 ? (
        onSpawn === undefined ? (
          <p className="subagents-empty">{ui('没有子代理。')}</p>
        ) : null
      ) : (
      <ul className="subagent-list">
        {rows.map((row) => (
          <li
            key={row.sessionId}
            className="subagent-row"
            style={{ marginLeft: `${String((row.depth - 1) * 12)}px` }}
            title={title(row)}
          >
            <span className="mono subagent-name">{row.name ?? ui("dyn.3670405e6d")}</span>
            <span className="mono subagent-mode">{modeLabel(row.mode)}</span>
            <span
              className={
                row.diagnostic !== undefined
                  ? 'subagent-state subagent-state-bad'
                  : row.timing?.active === true
                    ? 'subagent-state subagent-state-live'
                    : 'subagent-state'
              }
            >
              {describeState(row)}
            </span>
            {onOpen === undefined ? null : (
              <button
                type="button"
                className="button subagent-action subagent-open"
                aria-label={ui('查看 {v1} 的对话', { v1: row.name ?? row.sessionId })}
                onClick={() => onOpen(row)}
              >
                {ui('对话')}
              </button>
            )}
            {onPrompt !== undefined && row.mode === 'continuable' ? (
              <button
                type="button"
                className="button subagent-action"
                disabled={busy !== null}
                onClick={() => {
                  setTarget(target === row.sessionId ? null : row.sessionId);
                  setActionError(null);
                }}
              >
                {ui('派工')}
              </button>
            ) : null}
            {onInterrupt !== undefined && row.timing?.active === true ? (
              <button
                type="button"
                className="button subagent-action subagent-stop"
                disabled={busy !== null}
                onClick={() => {
                  run(`stop:${row.sessionId}`, () => onInterrupt(row.sessionId), ui('已请求停止 {v1}', { v1: row.name ?? row.sessionId }));
                }}
              >
                {busy === `stop:${row.sessionId}` ? ui('停止中…') : ui('停止')}
              </button>
            ) : null}
            {onRetry !== undefined &&
            row.timing !== undefined &&
            row.timing.active !== true &&
            row.diagnostic === undefined ? (
              <button
                type="button"
                className="button subagent-action subagent-retry"
                disabled={busy !== null}
                aria-label={ui('重试 {v1}', { v1: row.name ?? row.sessionId })}
                onClick={() => {
                  run(
                    `retry:${row.sessionId}`,
                    () => onRetry(row.sessionId),
                    ui('已用原指令重试，进度看新子代理日志'),
                  );
                }}
              >
                {busy === `retry:${row.sessionId}` ? ui('重试中…') : ui('重试')}
              </button>
            ) : null}
            {target === row.sessionId && onPrompt !== undefined ? (
              <form
                className="subagent-prompt"
                onSubmit={(event) => {
                  event.preventDefault();
                  const trimmed = text.trim();
                  if (trimmed === '' || busy !== null) return;
                  run(
                    `prompt:${row.sessionId}`,
                    () => onPrompt(row.sessionId, trimmed),
                    ui('已派工给 {v1}；进度看子代理日志', { v1: row.name ?? row.sessionId }),
                  );
                }}
              >
                <textarea
                  className="input subagent-prompt-text"
                  value={text}
                  rows={2}
                  placeholder={ui('追加一轮的指令')}
                  aria-label={ui('给 {v1} 的指令', { v1: row.name ?? row.sessionId })}
                  onChange={(event) => {
                    setText(event.target.value);
                  }}
                />
                <button
                  type="submit"
                  className="button button-primary"
                  disabled={busy !== null || text.trim() === ''}
                >
                  {busy === `prompt:${row.sessionId}` ? ui('派工中…') : ui('发送')}
                </button>
                <button
                  type="button"
                  className="button"
                  onClick={() => {
                    setTarget(null);
                    setText('');
                  }}
                >
                  {ui('取消')}
                </button>
              </form>
            ) : null}
          </li>
        ))}
      </ul>
      )}
    </section>
  );
}