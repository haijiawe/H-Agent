// 构建台右/左栏的信息板：子代理名单、任务计划、上下文账、本轮改动与活动记录。
//
// 这些面板只读真实模型与会话路由，不持有第二份真相：
//   * 子代理在 fixture 里来自 boards，在真实会话里来自 /subagents；
//   * 上下文账读 /usage，未回报时明确写「未回报」而不是 0；
//   * 本轮改动只列日志记下的文件与行号，不编造 diff 正文；
//   * 子代理是语义列表（ol > li），不是一叠各自带边框的卡片。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, JSX, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { AgentClient, captureToken } from '../../api/core/client';
import { modeLabel, type SubagentBrief, type SubagentRow } from '../../api/collaboration/subagents';
import type { PendingApproval } from '../../api/core/types';
import { t as ui } from '../../i18n';
import type { HostPanelId } from './morrowHostLayout';
import type { MorrowBoard, MorrowShellModel, MorrowUsage } from '../shared/types';

export type BoardTone = 'done' | 'running' | 'waiting' | 'unknown' | 'failed';

export interface BoardTeamRow {
  name: string;
  task: string;
  note: string;
  /** The one-line conclusion from the child's receipt, when it submitted one. */
  answer?: string;
  progress?: number;
  tone: BoardTone;
  /** Live sessions keep the original child row so a click can open its transcript. */
  child?: SubagentRow;
}

function shortPath(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length === 0 ? path : parts[parts.length - 1]!;
}

function fmtTokens(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return '0';
  if (value >= 1000) return `${(value / 1000).toFixed(1)}k`;
  return String(value);
}

function percent(progress: number | undefined): string {
  if (progress === undefined || !Number.isFinite(progress)) return '—';
  return `${String(Math.max(0, Math.min(100, Math.round(progress))))}%`;
}

function clockTime(ms: number): string {
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return '';
  return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}

function toneLabel(tone: BoardTone): string {
  switch (tone) {
    case 'done': return ui('morrow.board.status.done');
    case 'running': return ui('morrow.board.status.running');
    case 'waiting': return ui('morrow.board.status.waiting');
    case 'failed': return ui('morrow.board.status.failed');
    default: return ui('morrow.board.status.unknown');
  }
}

function toneClass(tone: BoardTone): string {
  return `is-${tone}`;
}

function workerTone(state: BoardTeamRow['tone'] | MorrowBoard['workers'][number]['state']): BoardTone {
  switch (state) {
    case 'finished': return 'done';
    case 'running': return 'running';
    case 'waiting': return 'waiting';
    case 'failed': return 'failed';
    default: return 'unknown';
  }
}

/** 一块 board 的工作者 → 名单行。没有显式 progress 时只给完成态 100%，不猜运行百分比。 */
function fromBoard(board: MorrowBoard | undefined): BoardTeamRow[] {
  if (board === undefined) return [];
  return board.workers.map((worker) => {
    const task = board.tasks.find((item) => item.owner === worker.name);
    const total = board.tasks.filter((item) => item.owner === worker.name).length;
    const done = board.tasks.filter((item) => item.owner === worker.name && item.status === 'completed').length;
    const derived = total === 0 ? undefined : Math.round((done / total) * 100);
    return {
      name: worker.name,
      task: task?.subject ?? board.team,
      note: worker.note,
      ...(worker.progress === undefined
        ? (derived === undefined ? {} : { progress: derived })
        : { progress: worker.progress }),
      tone: workerTone(worker.state),
    };
  });
}

function flattenTree(rows: readonly SubagentRow[], out: SubagentRow[] = []): SubagentRow[] {
  for (const row of rows) {
    out.push(row);
    flattenTree(row.children, out);
  }
  return out;
}

function fromSubagents(rows: readonly SubagentRow[]): BoardTeamRow[] {
  return flattenTree(rows).map((row) => {
    const tone: BoardTone = row.diagnostic !== undefined
      ? 'failed'
      : row.timing?.active === true
        ? 'running'
        : row.timing !== undefined
          ? 'done'
          : 'unknown';
    const name = row.name ?? row.label ?? shortPath(row.sessionId);
    const completedAt = row.timing?.lastTurnCompleted === undefined
      ? ''
      : clockTime(row.timing.lastTurnCompleted);
    const note = row.diagnostic !== undefined
      ? `${row.diagnostic.kind}${row.diagnostic.detail === '' ? '' : ' · ' + row.diagnostic.detail}`
      : row.timing === undefined
        ? ui('morrow.board.team.noRun')
        : ui('morrow.board.team.timing', {
            v1: String(row.timing.turns),
            v2: row.timing.active ? ui('morrow.board.team.active') : ui('morrow.board.team.ended'),
          }) + (completedAt === ''
            ? ''
            : ui('morrow.board.team.lastTurn', { v1: completedAt }));
    return {
      name,
      task: row.label ?? modeLabel(row.mode),
      note,
      ...(row.receipt?.answer === undefined ? {} : { answer: row.receipt.answer }),
      ...(tone === 'done' ? { progress: 100 } : {}),
      tone,
      child: row,
    };
  });
}

export interface BoardTeamProps {
  model: MorrowShellModel;
  onOpenPanel: (id: HostPanelId) => void;
  /** Switch the centre chat to this child's own transcript. */
  onOpenSubagent?: (row: SubagentRow) => void;
}

type SpawnTools = 'read-only' | 'none' | 'all';

/** Split comma/newline separated list fields of the handoff sheet. */
function briefItems(text: string): string[] {
  return text
    .split(/[\n,，]/)
    .map((item) => item.trim())
    .filter((item) => item !== '');
}

export function BoardTeam({ model, onOpenPanel, onOpenSubagent }: BoardTeamProps): JSX.Element {
  const live = model.source === 'h' && model.activeSessionId !== null;
  const api = useMemo(() => new AgentClient({ token: captureToken() }), []);
  const [liveRows, setLiveRows] = useState<BoardTeamRow[] | null>(null);
  const [liveError, setLiveError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [spawning, setSpawning] = useState(false);
  const [prompt, setPrompt] = useState('');
  const [spawnError, setSpawnError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [tools, setTools] = useState<SpawnTools>('read-only');
  const [briefOpen, setBriefOpen] = useState(false);
  const [goal, setGoal] = useState('');
  const [context, setContext] = useState('');
  const [files, setFiles] = useState('');
  const [constraints, setConstraints] = useState('');
  const [avoid, setAvoid] = useState('');
  const [done, setDone] = useState('');

  useEffect(() => {
    if (!live || model.activeSessionId === null) {
      setLiveRows(null);
      setLiveError(null);
      return undefined;
    }
    let alive = true;
    setLiveError(null);
    api.subagents(model.activeSessionId).then(
      (tree) => {
        if (alive) setLiveRows(fromSubagents(tree.subagents));
      },
      (failure: unknown) => {
        if (!alive) return;
        setLiveRows(null);
        setLiveError(failure instanceof Error ? failure.message : String(failure));
      },
    );
    return () => {
      alive = false;
    };
  }, [api, live, model.activeSessionId, attempt]);

  // 子代理是当前回合跑出来的：回合进行中每 3 秒重读一次 /subagents，让名单
  // 在子代理出现、推进和结束时跟着变；回合结束再补一次收口，不等用户手点刷新。
  // 不能直接依赖整个 model，流式 delta 会让 model 每几十毫秒换一个对象。
  useEffect(() => {
    if (!live || !model.composer.running) return undefined;
    const timer = window.setInterval(() => setAttempt((value) => value + 1), 3000);
    return () => window.clearInterval(timer);
  }, [live, model.activeSessionId, model.composer.running]);

  const wasRunning = useRef({ session: model.activeSessionId, running: model.composer.running });
  useEffect(() => {
    const previous = wasRunning.current;
    wasRunning.current = { session: model.activeSessionId, running: model.composer.running };
    if (
      live &&
      previous.session === model.activeSessionId &&
      previous.running &&
      !model.composer.running
    ) {
      setAttempt((value) => value + 1);
    }
  }, [live, model.activeSessionId, model.composer.running]);

  const board = model.boards.length > 0 ? model.boards[model.boards.length - 1] : undefined;
  const rows = live ? (liveRows ?? []) : fromBoard(board);
  const counts = useMemo(() => {
    const out: Record<BoardTone, number> = { done: 0, running: 0, waiting: 0, unknown: 0, failed: 0 };
    for (const row of rows) out[row.tone] += 1;
    return out;
  }, [rows]);

  const spawn = useCallback(async (): Promise<void> => {
    if (!live || model.activeSessionId === null) return;
    const text = prompt.trim();
    if (text === '') return;
    const sheet: SubagentBrief = {};
    if (goal.trim() !== '') sheet.goal = goal.trim();
    if (context.trim() !== '') sheet.context = context.trim();
    const fileList = briefItems(files);
    if (fileList.length > 0) sheet.files = fileList;
    const ruleList = briefItems(constraints);
    if (ruleList.length > 0) sheet.constraints = ruleList;
    const deadEnds = briefItems(avoid);
    if (deadEnds.length > 0) sheet.avoid = deadEnds;
    if (done.trim() !== '') sheet.done = done.trim();
    const hasBrief = Object.keys(sheet).length > 0;
    setBusy(true);
    setSpawnError(null);
    try {
      await api.spawnSubagent(model.activeSessionId, {
        prompt: text,
        mode: 'continuable',
        tools: [tools],
        ...(hasBrief ? { brief: sheet } : {}),
      });
      setPrompt('');
      setGoal('');
      setContext('');
      setFiles('');
      setConstraints('');
      setAvoid('');
      setDone('');
      setBriefOpen(false);
      setSpawning(false);
      setAttempt((value) => value + 1);
    } catch (failure) {
      setSpawnError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }, [api, live, model.activeSessionId, prompt, tools, goal, context, files, constraints, avoid, done]);

  const summary = [
    counts.done > 0 ? ui('morrow.board.team.sum.done', { v1: String(counts.done) }) : '',
    counts.running > 0 ? ui('morrow.board.team.sum.running', { v1: String(counts.running) }) : '',
    counts.waiting > 0 ? ui('morrow.board.team.sum.waiting', { v1: String(counts.waiting) }) : '',
    counts.unknown > 0 ? ui('morrow.board.team.sum.unknown', { v1: String(counts.unknown) }) : '',
    counts.failed > 0 ? ui('morrow.board.team.sum.failed', { v1: String(counts.failed) }) : '',
  ].filter(Boolean).join(' ');

  const refresh = useCallback((): void => {
    if (live) setAttempt((value) => value + 1);
  }, [live]);

  return (
    <section className={`bd-panel bd-team${spawning ? ' is-spawning' : ''}${spawning && briefOpen ? ' is-sheet-open' : ''}`} aria-label={ui('morrow.board.team')}>
      <header className="bd-panel-head">
        <h2>{ui('morrow.board.team')}</h2>
        {live ? (
          <button type="button" className="bd-link" onClick={refresh} title={ui('morrow.board.team.refresh')}>
            {ui('morrow.board.team.refresh')}
          </button>
        ) : null}
        <span className="bd-panel-meta">{ui('morrow.board.team.count', { v1: String(rows.length) })}</span>
      </header>
      <div className="bd-team-cols" aria-hidden="true">
        <span>{ui('morrow.board.team.col.index')}</span>
        <span>{ui('morrow.board.team.col.agent')}</span>
        <span>{ui('morrow.board.team.col.task')}</span>
        <span>{ui('morrow.board.team.col.progress')}</span>
        <span>{ui('morrow.board.team.col.state')}</span>
      </div>
      <div className="bd-team-body">
        {liveError !== null ? (
          <p className="bd-empty">{ui('morrow.board.team.loadError', { v1: liveError })}</p>
        ) : rows.length === 0 ? (
          <p className="bd-empty">{ui('morrow.board.team.empty')}</p>
        ) : (
          <ol className="bd-team-list">
            {rows.map((row, index) => {
              const open = row.child !== undefined && onOpenSubagent !== undefined;
              return (
                <li
                  key={`${row.name}-${String(index)}`}
                  className={`bd-team-row ${toneClass(row.tone)}${open ? ' is-clickable' : ''}`}
                  {...(open
                    ? {
                        role: 'button',
                        tabIndex: 0,
                        title: ui('查看 {v1} 的对话', { v1: row.name }),
                        'aria-label': ui('查看 {v1} 的对话', { v1: row.name }),
                        onClick: () => onOpenSubagent(row.child!),
                        onKeyDown: (event: ReactKeyboardEvent<HTMLLIElement>) => {
                          if (event.key !== 'Enter' && event.key !== ' ') return;
                          event.preventDefault();
                          onOpenSubagent(row.child!);
                        },
                      }
                    : {})}
                >
                  <span className="bd-team-index">{String(index + 1).padStart(2, '0')}</span>
                  <span className="bd-team-name">{row.name}</span>
                  <span className="bd-team-copy">
                    <b>{row.task}</b>
                    <small>{row.note}</small>
                    {row.answer === undefined ? null : (
                      <em className="bd-team-answer" title={row.answer}>{row.answer}</em>
                    )}
                  </span>
                  <span className="bd-team-progress">
                    <span className="bd-bar">
                      <span
                        className="bd-bar-fill"
                        style={{ '--bd-progress': `${String(row.progress ?? 0)}%` } as CSSProperties}
                      />
                    </span>
                    <span className="bd-team-percent">{percent(row.progress)}</span>
                  </span>
                  <span className="bd-team-state">{toneLabel(row.tone)}</span>
                </li>
              );
            })}
          </ol>
        )}
      </div>
      {spawning ? (
        <form
          className="bd-spawn"
          onSubmit={(event) => {
            event.preventDefault();
            void spawn();
          }}
        >
          <input
            className="bd-spawn-input"
            value={prompt}
            onChange={(event) => setPrompt(event.target.value)}
            placeholder={ui('morrow.board.team.placeholder')}
            aria-label={ui('morrow.board.team.promptAria')}
            disabled={busy}
            autoFocus
          />
          <button type="submit" className="bd-btn is-primary" disabled={busy || prompt.trim() === ''}>
            {busy ? ui('morrow.board.team.spawning') : ui('morrow.board.team.spawn')}
          </button>
          <button type="button" className="bd-btn" onClick={() => { setSpawning(false); setSpawnError(null); }} disabled={busy}>
            {ui('morrow.board.team.cancel')}
          </button>
          <div className="bd-spawn-opts">
            <label className="bd-spawn-tool">
              <span>{ui('morrow.board.team.tools')}</span>
              <select
                className="bd-spawn-select"
                value={tools}
                onChange={(event) => setTools(event.target.value as SpawnTools)}
                disabled={busy}
              >
                <option value="read-only" title={ui('morrow.board.team.tools.readOnlyHint')}>
                  {ui('morrow.board.team.tools.readOnly')}
                </option>
                <option value="none" title={ui('morrow.board.team.tools.noneHint')}>
                  {ui('morrow.board.team.tools.none')}
                </option>
                <option value="all" title={ui('morrow.board.team.tools.allHint')}>
                  {ui('morrow.board.team.tools.all')}
                </option>
              </select>
            </label>
            <button
              type="button"
              className="bd-btn bd-spawn-brief-toggle"
              aria-expanded={briefOpen}
              title={ui('morrow.board.team.briefHint')}
              onClick={() => setBriefOpen((value) => !value)}
              disabled={busy}
            >
              {briefOpen ? ui('morrow.board.team.briefClose') : ui('morrow.board.team.brief')}
            </button>
          </div>
          {briefOpen ? (
            <div className="bd-spawn-brief">
              <label className="bd-spawn-field is-wide">
                <span>{ui('morrow.board.team.brief.goal')}</span>
                <input
                  value={goal}
                  onChange={(event) => setGoal(event.target.value)}
                  placeholder={ui('morrow.board.team.brief.goalHint')}
                  disabled={busy}
                />
              </label>
              <label className="bd-spawn-field is-wide">
                <span>{ui('morrow.board.team.brief.context')}</span>
                <textarea
                  rows={2}
                  value={context}
                  onChange={(event) => setContext(event.target.value)}
                  placeholder={ui('morrow.board.team.brief.contextHint')}
                  disabled={busy}
                />
              </label>
              <label className="bd-spawn-field">
                <span>{ui('morrow.board.team.brief.files')}</span>
                <input
                  value={files}
                  onChange={(event) => setFiles(event.target.value)}
                  placeholder={ui('morrow.board.team.brief.filesHint')}
                  disabled={busy}
                />
              </label>
              <label className="bd-spawn-field">
                <span>{ui('morrow.board.team.brief.constraints')}</span>
                <input
                  value={constraints}
                  onChange={(event) => setConstraints(event.target.value)}
                  placeholder={ui('morrow.board.team.brief.constraintsHint')}
                  disabled={busy}
                />
              </label>
              <label className="bd-spawn-field">
                <span>{ui('morrow.board.team.brief.avoid')}</span>
                <input
                  value={avoid}
                  onChange={(event) => setAvoid(event.target.value)}
                  placeholder={ui('morrow.board.team.brief.avoidHint')}
                  disabled={busy}
                />
              </label>
              <label className="bd-spawn-field">
                <span>{ui('morrow.board.team.brief.done')}</span>
                <input
                  value={done}
                  onChange={(event) => setDone(event.target.value)}
                  placeholder={ui('morrow.board.team.brief.doneHint')}
                  disabled={busy}
                />
              </label>
            </div>
          ) : null}
          {spawnError === null ? null : <span className="bd-spawn-error" role="alert">{spawnError}</span>}
        </form>
      ) : null}
      <footer className="bd-team-foot">
        <span className="bd-team-sum">{summary === '' ? ui('morrow.board.team.none') : summary}</span>
        {board === undefined ? null : <code className="bd-board-id">{board.board}</code>}
        <span className="bd-spacer" />
        <button type="button" className="bd-btn" onClick={() => onOpenPanel('run')}>{ui('morrow.board.team.board')}</button>
        <button
          type="button"
          className="bd-btn is-primary"
          disabled={!live}
          title={live ? ui('morrow.board.team.newHint') : ui('morrow.board.team.demoHint')}
          onClick={() => setSpawning((value) => !value)}
        >
          {ui('morrow.board.team.new')}
        </button>
      </footer>
    </section>
  );
}

export interface BoardPlanProps {
  model: MorrowShellModel;
  onOpenPanel: (id: HostPanelId) => void;
}

function planStatus(status: string): string {
  if (status === 'completed') return ui('morrow.board.plan.complete');
  if (status === 'in_progress') return ui('morrow.board.plan.inProgress');
  return ui('morrow.board.plan.pending');
}

export function BoardPlan({ model, onOpenPanel }: BoardPlanProps): JSX.Element {
  const plan = model.planDetail ?? null;
  const items = plan?.items ?? [];
  const done = items.filter((item) => item.status === 'completed').length;
  const activeIndex = items.findIndex((item) => item.status === 'in_progress');
  const active = activeIndex >= 0 ? activeIndex + 1 : done < items.length ? done + 1 : items.length;
  const exec = [...model.messages].reverse().find((message) => message.kind === 'exec');

  return (
    <section className="bd-panel bd-plan" aria-label={ui('morrow.board.plan')}>
      <header className="bd-panel-head">
        <h2>{ui('morrow.board.plan')}</h2>
        <button type="button" className="bd-link" onClick={() => onOpenPanel('plan')}>{ui('morrow.board.plan.open')}</button>
      </header>
      {items.length === 0 ? (
        <p className="bd-empty">{ui('morrow.board.plan.empty')}</p>
      ) : (
        <>
          <div className="bd-plan-summary">
            <strong>{done}/{items.length}</strong>
            <span>{done === items.length ? ui('morrow.board.plan.allDone') : ui('morrow.board.plan.stepActive', { v1: String(active) })}</span>
          </div>
          <ol className="bd-plan-list">
            {items.map((item, index) => (
              <li key={`${String(index)}-${item.text}`} className={`bd-plan-row is-${item.status}`}>
                <span className="bd-plan-index">{String(index + 1).padStart(2, '0')}</span>
                <span className="bd-plan-text">{item.text}</span>
                <span className="bd-plan-state">{planStatus(item.status)}</span>
              </li>
            ))}
          </ol>
        </>
      )}
      {exec !== undefined && exec.kind === 'exec' ? (
        <footer className="bd-plan-checks">
          <span className="bd-mini-label">{ui('morrow.board.plan.verify')}</span>
          {exec.items.slice(0, 3).map((item) => (
            <span key={item.id} className={`bd-check is-${item.status}`}>
              {shortPath(item.label)} {item.status === 'done'
                ? ui('morrow.board.plan.pass')
                : item.status === 'running'
                  ? ui('morrow.board.plan.running')
                  : ui('morrow.board.plan.failed')}
            </span>
          ))}
        </footer>
      ) : null}
    </section>
  );
}

function usageFromModel(model: MorrowShellModel): MorrowUsage | null {
  if (model.usage !== undefined && model.usage !== null) return model.usage;
  return null;
}

export interface BoardContextProps {
  model: MorrowShellModel;
  onCompact?: () => Promise<void>;
}

export function BoardContext({ model, onCompact }: BoardContextProps): JSX.Element {
  const live = model.source === 'h' && model.activeSessionId !== null;
  const api = useMemo(() => new AgentClient({ token: captureToken() }), []);
  const [fetched, setFetched] = useState<MorrowUsage | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!live || model.activeSessionId === null) {
      setFetched(null);
      setError(null);
      setBusy(false);
      return undefined;
    }
    let alive = true;
    setBusy(true);
    setError(null);
    setFetched(null);
    api.usage(model.activeSessionId).then(
      (report) => {
        if (!alive) return;
        setFetched({
          contextTokens: report.contextTokens,
          inputTokens: report.inputTokens,
          outputTokens: report.outputTokens,
          cacheReadTokens: report.cacheReadTokens,
          compactions: report.compactions,
          turns: report.turns,
          reportedMessages: report.reportedMessages,
        });
      },
      (failure: unknown) => {
        if (!alive) return;
        setFetched(null);
        setError(failure instanceof Error ? failure.message : String(failure));
      },
    ).finally(() => {
      if (alive) setBusy(false);
    });
    return () => {
      alive = false;
    };
  }, [api, live, model.activeSessionId, attempt]);

  const usage = usageFromModel(model) ?? fetched;
  const turns = usage?.turns ?? model.messages.filter((message) => message.kind === 'turn').length;
  const windowTokens = usage?.contextWindow ?? null;
  const pct = usage !== null && windowTokens !== null && windowTokens > 0
    ? Math.min(100, Math.round((usage.contextTokens / windowTokens) * 100))
    : null;
  const remaining = usage !== null && windowTokens !== null
    ? Math.max(0, windowTokens - usage.contextTokens)
    : null;

  const compact = async (): Promise<void> => {
    if (onCompact === undefined) return;
    setCompacting(true);
    try {
      await onCompact();
      setAttempt((value) => value + 1);
    } finally {
      setCompacting(false);
    }
  };

  return (
    <section className="bd-panel bd-context" aria-label={ui('morrow.board.context')}>
      <header className="bd-panel-head">
        <h2>{ui('morrow.board.context')}</h2>
        <span className="bd-panel-meta">{ui('morrow.board.context.turn', { v1: String(Math.max(1, turns)) })}</span>
      </header>
      {usage === null ? (
        <p className="bd-empty">
          {busy
            ? ui('morrow.board.context.loading')
            : error !== null
              ? ui('morrow.board.context.loadError', { v1: error })
              : ui('morrow.board.context.noUsage')}
        </p>
      ) : usage.reportedMessages === 0 ? (
        <p className="bd-empty">{ui('morrow.board.context.unreported')}</p>
      ) : (
        <>
          <div className="bd-context-ledger">
            <strong>{fmtTokens(usage.contextTokens)}</strong>
            <span>/ {windowTokens === null ? ui('morrow.board.context.noLimit') : fmtTokens(windowTokens)}</span>
            <b>{pct === null ? '—' : `${String(pct)}%`}</b>
          </div>
          <span className="bd-bar bd-context-bar" aria-hidden="true">
            <span className="bd-bar-fill" style={{ '--bd-progress': `${String(pct ?? 0)}%` } as CSSProperties} />
          </span>
          <dl className="bd-context-grid">
            <div><dt>{ui('morrow.board.context.input')}</dt><dd>{fmtTokens(usage.inputTokens)}</dd></div>
            <div><dt>{ui('morrow.board.context.output')}</dt><dd>{fmtTokens(usage.outputTokens)}</dd></div>
            <div><dt>{ui('morrow.board.context.cacheRead')}</dt><dd>{fmtTokens(usage.cacheReadTokens)}</dd></div>
            <div><dt>{ui('morrow.board.context.compactions')}</dt><dd>{ui('morrow.board.context.compactionCount', { v1: String(usage.compactions) })}</dd></div>
          </dl>
          <footer className="bd-context-foot">
            <span>{remaining === null ? ui('morrow.board.context.noLimit') : ui('morrow.board.context.remaining', { v1: fmtTokens(remaining) })}</span>
            {live ? (
              <button
                type="button"
                className="bd-btn"
                disabled={busy}
                title={ui('morrow.board.context.refresh')}
                onClick={() => setAttempt((value) => value + 1)}
              >
                {ui('morrow.board.team.refresh')}
              </button>
            ) : null}
            {onCompact === undefined ? null : (
              <button type="button" className="bd-btn" disabled={compacting} onClick={() => void compact()}>
                {compacting ? ui('morrow.board.context.compacting') : ui('morrow.board.context.compact')}
              </button>
            )}
          </footer>
        </>
      )}
    </section>
  );
}

export interface BoardDiffProps {
  model: MorrowShellModel;
  onOpenPanel: (id: HostPanelId) => void;
  onOpenFile: (path: string, line?: number) => void;
}

export function BoardDiff({ model, onOpenPanel, onOpenFile }: BoardDiffProps): JSX.Element {
  const turns = model.turnChanges ?? [];
  const latest = turns.length > 0 ? turns[turns.length - 1] : undefined;
  const files = latest?.files ?? [];
  const preview = files.slice(0, 6);

  return (
    <section className="bd-panel bd-diff" aria-label={ui('morrow.board.diff')}>
      <header className="bd-panel-head">
        <h2>{ui('morrow.board.diff')}</h2>
        <span className="bd-panel-meta">
          {latest === undefined
            ? ui('morrow.board.diff.none')
            : ui('morrow.board.diff.meta', { v1: String(latest.turn), v2: String(files.length) })}
        </span>
        {latest === undefined ? null : (
          <span className="bd-diff-stat">
            <b>+{String(latest.added)}</b>
            <i>−{String(latest.removed)}</i>
          </span>
        )}
      </header>
      {files.length === 0 ? (
        <p className="bd-empty">{ui('morrow.board.diff.empty')}</p>
      ) : (
        <div className="bd-diff-body">
          <div className="bd-diff-files">
            {preview.map((file) => (
              <button
                key={file.path}
                type="button"
                className="bd-diff-file"
                title={file.path}
                onClick={() => onOpenFile(file.path)}
              >
                <span className="bd-diff-name">{shortPath(file.path)}</span>
                <span className="bd-diff-count"><b>+{String(file.added)}</b> <i>−{String(file.removed)}</i></span>
              </button>
            ))}
          </div>
          <div className="bd-diff-lines">
            <div className="bd-diff-lines-head">
              <span>{ui('morrow.board.diff.lines')}</span>
              <button type="button" className="bd-link" onClick={() => onOpenPanel('files')}>{ui('morrow.board.diff.open')}</button>
            </div>
            {preview.slice(0, 3).map((file) => {
              const range = file.ranges[0];
              return (
                <button
                  key={file.path}
                  type="button"
                  className="bd-diff-line"
                  onClick={() => onOpenFile(file.path, range?.from)}
                >
                  <code>{shortPath(file.path)}</code>
                  <span>{range === undefined ? ui('morrow.board.diff.noRange') : `L${String(range.from)}–L${String(range.to)}`}</span>
                  <b>+{String(file.added)}</b>
                  <i>−{String(file.removed)}</i>
                </button>
              );
            })}
            {files.length > preview.length ? (
              <p className="bd-diff-more">{ui('morrow.board.diff.more', { v1: String(files.length - preview.length) })}</p>
            ) : null}
          </div>
        </div>
      )}
      {latest === undefined ? (
        <footer className="bd-diff-foot">
          <span>{ui('morrow.board.diff.footEmpty')}</span>
          <button type="button" className="bd-btn" onClick={() => onOpenPanel('files')}>{ui('morrow.board.diff.openFiles')}</button>
        </footer>
      ) : null}
    </section>
  );
}

export interface BoardActivityProps {
  model: MorrowShellModel;
  pendingApproval: PendingApproval | null;
  onDownloadLog?: () => void;
}

interface ActivityRow {
  id: string;
  kind: string;
  text: string;
  status: 'done' | 'running' | 'waiting' | 'error';
}

function snippet(text: string, limit = 34): string {
  const flat = text.replace(/\s+/g, ' ').trim();
  return flat.length > limit ? `${flat.slice(0, limit)}…` : flat;
}

function buildActivity(model: MorrowShellModel, pendingApproval: PendingApproval | null): ActivityRow[] {
  const rows: ActivityRow[] = [];
  const recent = model.messages.slice(-36);
  for (const message of recent) {
    if (message.kind === 'user') {
      rows.push({
        id: `user-${message.id}`,
        kind: ui('morrow.board.activity.kind.session'),
        text: ui('morrow.board.activity.you', { v1: snippet(message.text) }),
        status: 'done',
      });
    } else if (message.kind === 'assistant') {
      rows.push({
        id: `assistant-${message.id}`,
        kind: 'H-Agent',
        text: message.streaming
          ? ui('morrow.board.activity.streaming', { v1: snippet(message.text) })
          : snippet(message.text),
        status: message.streaming ? 'running' : 'done',
      });
    } else if (message.kind === 'exec') {
      for (const item of message.items) {
        rows.push({
          id: `exec-${message.id}-${item.id}`,
          kind: ui('morrow.board.activity.kind.tool'),
          text: item.status === 'done'
            ? ui('morrow.board.activity.toolDone', { v1: item.label })
            : item.status === 'running'
              ? ui('morrow.board.activity.toolRunning', { v1: item.label })
              : ui('morrow.board.activity.toolFailed', { v1: item.label }),
          status: item.status === 'done' ? 'done' : item.status === 'running' ? 'running' : 'error',
        });
      }
    } else if (message.kind === 'plan') {
      rows.push({
        id: `plan-${message.id}`,
        kind: ui('morrow.board.activity.kind.plan'),
        text: ui('morrow.board.activity.planLoaded', { v1: String(message.done), v2: String(message.total) }),
        status: 'done',
      });
    } else if (message.kind === 'error') {
      rows.push({
        id: `error-${message.id}`,
        kind: ui('morrow.board.activity.kind.error'),
        text: snippet(message.message),
        status: 'error',
      });
    }
  }
  if (model.planDetail !== undefined && model.planDetail !== null) {
    const done = model.planDetail.items.filter((item) => item.status === 'completed').length;
    rows.push({
      id: `plan-current-${String(model.planDetail.seq)}`,
      kind: ui('morrow.board.activity.kind.plan'),
      text: ui('morrow.board.activity.planCurrent', {
        v1: String(done),
        v2: String(model.planDetail.items.length),
        v3: model.planDetail.items.find((item) => item.status === 'in_progress')?.text
          ?? ui('morrow.board.activity.waitingNext'),
      }),
      status: 'done',
    });
  }
  const board = model.boards.length > 0 ? model.boards[model.boards.length - 1] : undefined;
  if (board !== undefined) {
    rows.push({
      id: `board-${board.board}`,
      kind: 'subagent',
      text: ui('morrow.board.activity.subagentBoard', { v1: String(board.workers.length) }),
      status: 'done',
    });
  }
  if (pendingApproval !== null) {
    rows.push({
      id: `approval-${pendingApproval.approvalId}`,
      kind: 'approval',
      text: ui('morrow.board.activity.approval', { v1: pendingApproval.tool }),
      status: 'waiting',
    });
  }
  for (const present of model.presents ?? []) {
    rows.push({
      id: `present-${String(present.ts)}-${present.path}`,
      kind: 'present',
      text: ui('morrow.board.activity.presented', { v1: shortPath(present.path) }),
      status: 'done',
    });
  }
  const turns = model.turnChanges ?? [];
  const latest = turns.length > 0 ? turns[turns.length - 1] : undefined;
  if (latest !== undefined && latest.files.length > 0) {
    rows.push({
      id: `changes-${String(latest.turn)}`,
      kind: 'fs_apply_patch',
      text: ui('morrow.board.activity.changed', {
        v1: shortPath(latest.files[0]!.path),
        v2: String(latest.files.length),
        v3: String(latest.added),
        v4: String(latest.removed),
      }),
      status: 'done',
    });
  }
  return rows.slice(-8);
}

export function BoardActivity({ model, pendingApproval, onDownloadLog }: BoardActivityProps): JSX.Element {
  const rows = useMemo(() => buildActivity(model, pendingApproval), [model, pendingApproval]);
  return (
    <section className="bd-panel bd-activity" aria-label={ui('morrow.board.activity')}>
      <header className="bd-panel-head">
        <h2>{ui('morrow.board.activity')}</h2>
        <span className="bd-panel-meta">{ui('morrow.board.activity.count', { v1: String(rows.length) })}</span>
      </header>
      {rows.length === 0 ? (
        <p className="bd-empty">{ui('morrow.board.activity.empty')}</p>
      ) : (
        <ol className="bd-activity-list">
          {rows.map((row, index) => (
            <li key={row.id} className={`bd-activity-row is-${row.status}`}>
              <span className="bd-activity-index">{String(index + 1).padStart(2, '0')}</span>
              <span className="bd-activity-kind">{row.kind}</span>
              <span className="bd-activity-text" title={row.text}>{row.text}</span>
            </li>
          ))}
        </ol>
      )}
      <footer className="bd-activity-foot">
        <span>{ui('morrow.board.activity.total', { v1: String(rows.length) })}</span>
        <span className="bd-spacer" />
        {onDownloadLog === undefined ? null : (
          <button type="button" className="bd-btn" onClick={onDownloadLog}>{ui('morrow.board.activity.export')}</button>
        )}
      </footer>
    </section>
  );
}