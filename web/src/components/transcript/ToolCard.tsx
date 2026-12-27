// A tool call and its result as one card.
//
// Two rules from the docs drive this component:
//   * Tool output is capped by the server at 64 KiB (AGENTS.md anti-pattern 3),
//     and the result event says so with `truncated: true`. The card must show
//     that marker: silent truncation is a correctness bug the user cannot see.
//   * Long output is collapsed to the first and last 20 lines
//     (docs/02-architecture.md §10.1.5), so one `cat` of a large file cannot
//     push everything else out of the transcript.
//
// The card opens closed, as one line: a tool call is an action, and a transcript
// with forty of them is a log to scan, not forty forms to read. Clicking the line
// opens the body. A failure opens itself — an error nobody clicks is an error
// nobody sees, and that is the one case where the compact form would actively
// hide something.
import { memo, useMemo, useState } from 'react';
import type { ToolRow } from '../../state/transcript/rows';
import type { ProcessDetail } from '../../state/preferences/preferences';
import { t as ui } from '../../i18n';
import { PluginSlot, usePluginContributions } from '../../plugins/runtime';


export const COLLAPSED_LINES = 20;

/**
 * 工具名的人话标签。
 *
 * 卡片首先回答「它刚才做了什么」，不是「它调用了哪个符号」。`fs_write` 是
 * 注册表里的名字，不是用户的词汇；同一条信息用「写入文件」说出来，读者才不必
 * 先学一套内部命名。未知工具（插件、团队桥）保留原名——给它编一个中文名，
 * 等于替它宣称了一种它未必有的行为。
 */
const TOOL_LABELS: Readonly<Record<string, string>> = Object.freeze({
  read: 'tool.fs_read',
  read_file: 'tool.fs_read',
  write: 'tool.fs_write',
  write_file: 'tool.fs_write',
  edit: 'tool.fs_edit',
  edit_file: 'tool.fs_edit',
  apply_patch: 'tool.fs_apply_patch',
  glob: 'tool.fs_glob',
  grep: 'tool.fs_grep',
  bash: 'tool.shell',
  run_command: 'tool.shell',
  fs_read: 'tool.fs_read',
  fs_write: 'tool.fs_write',
  fs_edit: 'tool.fs_edit',
  fs_apply_patch: 'tool.fs_apply_patch',
  fs_glob: 'tool.fs_glob',
  fs_grep: 'tool.fs_grep',
  read_image: 'tool.read_image',
  shell: 'tool.shell',
  job: 'tool.job',
  checkpoint: 'tool.checkpoint',
  repo_map: 'tool.repo_map',
  lsp: 'tool.lsp',
  pty: 'tool.pty',
  browser_check: 'tool.browser_check',
  browser_session: 'tool.browser_session',
  todo_write: 'tool.todo_write',
  present: 'tool.present',
  worktree: 'tool.worktree',
  ask_user: 'tool.ask_user',
  ask_user_question: 'tool.ask_user_question',
  goal_end: 'tool.goal_end',
  session_trace: 'tool.session_trace',
  web_fetch: 'tool.web_fetch',
  web_search: 'tool.web_search',
  research: 'tool.research',
  tool_search: 'tool.tool_search',
  batch: 'tool.batch',
  environment: 'tool.environment',
  structured_output: 'tool.structured_output',
  subagent: 'tool.subagent',
  team: 'tool.team',
});

/** 一个工具名在界面上应该怎么称呼。未知工具原样返回。 */
export function toolLabel(tool: string): string {
  return TOOL_LABELS[tool] !== undefined ? ui(TOOL_LABELS[tool]) : tool;
}

/**
 * 工具类别的单字路标。它不替代文字标签：同一个「读取文件」在长长一行里
 * 先靠字形被认出来，再靠文字被确认。未知工具用一个通用方框，不猜类别。
 */
export function toolGlyph(tool: string): string {
  switch (tool) {
    case 'read':
    case 'read_file':
    case 'fs_read':
    case 'read_image':
      return '◧';
    case 'write':
    case 'write_file':
    case 'fs_write':
      return '✎';
    case 'edit':
    case 'edit_file':
    case 'fs_edit':
      return '⌁';
    case 'apply_patch':
    case 'fs_apply_patch':
      return '±';
    case 'glob':
    case 'fs_glob':
      return '✳';
    case 'grep':
    case 'fs_grep':
    case 'tool_search':
    case 'web_search':
      return '⌕';
    case 'bash':
    case 'run_command':
    case 'shell':
      return '❯';
    case 'job':
      return '◷';
    case 'checkpoint':
      return '⚑';
    case 'repo_map':
      return '⌗';
    case 'lsp':
      return 'λ';
    case 'pty':
    case 'terminal':
      return '▤';
    case 'browser_check':
    case 'browser_session':
      return '◫';
    case 'todo_write':
      return '☑';
    case 'present':
      return '◈';
    case 'worktree':
      return '⑂';
    case 'ask_user':
    case 'ask_user_question':
      return '?';
    case 'goal_end':
      return '◎';
    case 'session_trace':
      return '≋';
    case 'web_fetch':
      return '↧';
    case 'research':
      return '⌕';
    case 'batch':
      return '≡';
    case 'environment':
      return '⌂';
    case 'structured_output':
      return '{}';
    case 'subagent':
    case 'team':
      return '⋔';
    default:
      return '▢';
  }
}

export interface CollapsedText {
  text: string;
  collapsed: boolean;
  lines: number;
  omitted: number;
}

/** First and last `COLLAPSED_LINES` lines of a long output. */
export function collapseOutput(output: string, head = COLLAPSED_LINES, tail = COLLAPSED_LINES): CollapsedText {
  const lines = output.split('\n');
  if (lines.length <= head + tail + 1) {
    return { text: output, collapsed: false, lines: lines.length, omitted: 0 };
  }
  const omitted = lines.length - head - tail;
  const first = lines.slice(0, head);
  const last = lines.slice(lines.length - tail);
  return {
    text: `${first.join('\n')}\n${ui('tool.hiddenLines', { count: omitted })}\n${last.join('\n')}`,
    collapsed: true,
    lines: lines.length,
    omitted,
  };
}

function formatArgs(args: unknown): string {
  if (args === undefined) return '';
  try {
    return JSON.stringify(args, null, 2);
  } catch {
    return String(args);
  }
}

/** A duration is evidence from the log; keep it short and tabular. */
function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '';
  if (ms < 1000) return `${String(Math.round(ms))}ms`;
  return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)}s`;
}

/**
 * 一行说清这次调用在动什么。
 *
 * 只写工具名（`shell`、`fs_write`）等于没写：四十个 `shell` 排在一起，读者还是
 * 得逐个展开才知道哪个是 `cargo test`。所以取参数里第一个字符串值当前缀，它几乎
 * 总是那条命令或那个路径。取不到就返回空串，卡片照样能认（工具名 + 状态仍在）。
 */
export function argHint(args: unknown): string {
  if (args === null || typeof args !== 'object') return '';
  const first = Object.values(args as Record<string, unknown>).find(
    (value): value is string => typeof value === 'string' && value !== '',
  );
  if (first === undefined) return '';
  const flat = first.replace(/\s+/g, ' ').trim();
  return flat.length > 60 ? `${flat.slice(0, 60)}…` : flat;
}

export const ToolCard = memo(function ToolCard({
  row,
  detail = 'verbose',
}: {
  row: ToolRow;
  /** 详细档才露出内部工具名与调用 id；标准/精简让卡片说人话。 */
  detail?: ProcessDetail;
}) {
  // null 表示「还没被读者动过」：默认状态跟着失败走（失败自己展开），但读者点过
  // 一次之后就以读者的选择为准——包括把一个失败的卡片收起来。
  const [chosen, setChosen] = useState<boolean | null>(null);
  const [expanded, setExpanded] = useState(false);
  const toolViews = usePluginContributions('tool.call.toolview');
  const customView = useMemo(() => {
    const local = row.tool.includes('.') ? row.tool.slice(row.tool.lastIndexOf('.') + 1) : row.tool;
    const localSep = row.tool.includes('__') ? row.tool.slice(row.tool.lastIndexOf('__') + 2) : local;
    return toolViews.find((item) => item.tool === row.tool)
      ?? toolViews.find((item) => item.tool === local || item.tool === localSep);
  }, [toolViews, row.tool]);
  const verbose = detail === 'verbose';
  const args = useMemo(() => formatArgs(row.args), [row.args]);
  const hint = useMemo(() => argHint(row.args), [row.args]);
  const output = useMemo(() => (row.output === undefined ? null : collapseOutput(row.output)), [row.output]);
  const failed = row.ok === false || row.errorCode !== undefined;
  const open = chosen ?? failed;
  const label = toolLabel(row.tool);

  return (
    <article className={`card tool-card${failed ? ' tool-card-failed' : ''}${open ? ' tool-card-open' : ''}`}>
      <header className="tool-card-head">
        <button
          type="button"
          className="tool-card-toggle"
          aria-expanded={open}
          title={open ? ui("dyn.39542bf140") : ui("dyn.92a79e08d6")}
          onClick={() => {
            setChosen(!open);
          }}
        >
          <span className="tool-caret" aria-hidden="true">{open ? '▾' : '▸'}</span>
          <span className="tool-glyph" aria-hidden="true">{toolGlyph(row.tool)}</span>
          <span className="tool-label">{label}</span>
          {verbose && label !== row.tool && (
            <span className="tool-name" title={ui("dyn.f7f5b80f43", { v1: row.tool })}>
              {row.tool}
            </span>
          )}
          {hint !== '' && <span className="tool-hint" title={hint}>{hint}</span>}
          {row.durationMs !== undefined && row.durationMs > 0 && (
            <span className="tool-duration" title={ui('耗时')}>
              {formatDuration(row.durationMs)}
            </span>
          )}
          {verbose && (
            <span className="tool-call-id" title={row.callId}>
              {row.callId === '' ? ui("dyn.b1fb011bbf") : row.callId}
            </span>
          )}
          <span className={`pill ${row.done ? (failed ? 'pill-bad' : 'pill-good') : 'pill-muted'}`}>
            {row.done ? (failed ? ui("row.failed") : ui("dyn.51991a5d11")) : ui("status.running")}
          </span>
          {row.errorCode !== undefined && (
            <span className="error-code" title={ui('ui.d5bfc418f0')}>
              {row.errorCode}
            </span>
          )}
          {row.truncated && (
            <span className="truncated-marker" title={ui('ui.7842e96a2a')}>{ui('ui.56f39eb92b')}</span>
          )}
        </button>
      </header>

      {open && (
        <div className="tool-card-body">
          {customView !== undefined ? (
            <PluginSlot
              name="tool.call.toolview"
              only={{ plugin: customView.plugin, id: customView.id }}
              props={{
                tool: row.tool,
                arguments: row.args,
                args: row.args,
                output: row.output ?? '',
                errorCode: row.errorCode,
                done: row.done,
                failed,
                status: row.done ? (failed ? 'failed' : 'done') : 'running',
                meta: row.meta,
                row,
              }}
            />
          ) : (
            <>
          {args !== '' && (
            <details className="tool-section">
              <summary>{ui('ui.749d765242')}</summary>
              <pre className="mono tool-args">{args}</pre>
            </details>
          )}

          {output !== null && (
            <div className="tool-section">
              <div className="tool-output-head">
                <span>{ui('ui.ded698ae1e')}</span>
                {output.collapsed && (
                  <button type="button" className="link-button" onClick={() => setExpanded((v) => !v)}>
                    {expanded ? ui("ui.5d5815647c") : ui("dyn.517d5817e2", { v1: String(output.lines) })}
                  </button>
                )}
              </div>
              <pre className="mono tool-output">
                {output.collapsed && expanded ? (row.output ?? '') : output.text}
              </pre>
            </div>
          )}

          {row.meta !== undefined && (
            <details className="tool-section">
              <summary>{ui('ui.ee1790db12')}</summary>
              <pre className="mono tool-args">{formatArgs(row.meta)}</pre>
            </details>
          )}
            </>
          )}
        </div>
      )}
    </article>
  );
});
