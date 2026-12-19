// One transcript row. These components are memoized on the row object: the row
// projection keeps the object identity of every row that did not change, so a
// streaming append re-renders exactly one row (the one with new text) and the
// virtualizer keeps the height of everything else untouched.
import { memo, useState } from 'react';
import type {
  ApprovalRow,
  AssistantRow,
  CompactionTxnRow,
  CompressedRow,
  CommandRunRow,
  ErrorRow,
  EventRow,
  RequestContextRow,
  ProgressRow,
  Row,
  SummaryRow,
  TerminalRow,
  ToolRow,
  TurnRow,
  UserRow,
} from '../../state/transcript/rows';
import type { ProcessDetail } from '../../state/preferences/preferences';
import { ToolCard } from './ToolCard';
// DSH 聊天切片（MIT，vendor/chat/LICENSE）：呈现组件逐字搬，框架缝由 h 的 seats 接。
import { MessageIconActions } from '../../vendor/chat/chat/MessageIconActions';
import { CompactionItem } from '../../vendor/chat/chat/CompactionItem';
import { GenericCommandCard } from '../../vendor/chat/chat/GenericCommandCard';
import { CompactionCommandCard } from '../../vendor/chat/chat/CompactionCommandCard';
import { commandOf } from '../../vendor/chat/chat/ApprovalCommand';
import { ContextInjectionRow } from '../../vendor/chat/chat/ContextInjectionRow';
import { SystemPromptRow } from '../../vendor/chat/chat/SystemPromptRow';
import type { CommandNode } from '../../vendor/chat/contract/conversation';
import { ChatAssistantMessage } from './ChatAssistantMessage';
import { t } from './chatSeats';
import { ChatUserMessage } from './ChatUserMessage';
import { t as tx } from '../../i18n';


function formatTime(ts: number): string {
  if (ts <= 0) return '';
  const date = new Date(ts);
  const pad = (value: number): string => String(value).padStart(2, '0');
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function formatJson(value: unknown): string {
  if (value === undefined) return '';
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

export const UserRowView = memo(function UserRowView({
  row,
  detail = 'verbose',
}: {
  row: UserRow;
  detail?: ProcessDetail;
}) {
  // 「你 · 12:03:44」是调试用的元信息。DSH 的用户消息只有一个右对齐气泡，
  // 所以只在「详细」档画这一行；附件名是内容不是元信息，任何档位都留着。
  const verbose = detail === 'verbose';
  // 气泡、右对齐与复制动作都由 DSH 的 UserMessageNodeView 画（见 ChatUserMessage）；
  // 「你 + 时间」这一行是调试元信息，只有详细档留，非详细档不重复时间。
  return (
    <div className="row row-user" data-actions-reveal="hover">
      {verbose && (
        <div className="row-meta">
          <span>{t('ui.5630b886f9')}</span>
          <span>{formatTime(row.ts)}</span>
          {row.attachments > 0 && (
            <span title={row.attachmentLabels.join('\n')}>
              {row.attachmentLabels.join(', ')}
            </span>
          )}
        </div>
      )}
      <ChatUserMessage row={row} />
    </div>
  );
});

export const AssistantRowView = memo(function AssistantRowView({
  row,
  detail = 'verbose',
  branchSeq,
  onForkAt,
}: {
  row: AssistantRow;
  detail?: ProcessDetail;
  /** 本轮最后一个完整回合的 seq；有它才画「从这里分支」。 */
  branchSeq?: number;
  onForkAt?: (seq: number) => void;
}) {
  // 同上：「助手 · 时间」只在详细档；停止原因与「部分」是例外——它们说明这条
  // 回答为什么不完整，任何档位都必须说，只是换了容器（不再裹在时间戳那一行）。
  const verbose = detail === 'verbose';
  const notes = (
    <>
      {row.stopReason !== undefined && row.stopReason !== 'end_turn' && (
        <span className="row-reason">{row.stopReason}</span>
      )}
      {row.partial === true && <span className="row-reason">{t('ui.cf9942df10')}</span>}
      {row.interrupted === true && row.partial !== true && (
        <span className="row-reason">{t('ui.44e681a374')}</span>
      )}
    </>
  );
  const hasNotes =
    (row.stopReason !== undefined && row.stopReason !== 'end_turn') ||
    row.partial === true ||
    row.interrupted === true;
  return (
    <div className={`row row-assistant${row.streaming ? ' row-streaming' : ''}`} data-actions-reveal="hover">
      {verbose ? (
        <div className="row-meta">
          <span>{t('ui.9b0519a157')}</span>
          <span>{formatTime(row.ts)}</span>
          {notes}
        </div>
      ) : (
        hasNotes ? <div className="row-meta row-meta-notes">{notes}</div> : null
      )}
      <ChatAssistantMessage row={row} />
      {row.streaming && <span className="caret" aria-label={t('ui.2e6683a33e')} />}
      <MessageIconActions
        text={row.text}
        clock="end"
        className="row-actions-assistant"
        t={t}
        {...(row.streaming || branchSeq === undefined || onForkAt === undefined
          ? {}
          : { onBranch: () => { onForkAt(branchSeq); } })}
      />
    </div>
  );
});

/** A terminal command is an action a person took; it stays visible in standard. */
export const TerminalRowView = memo(function TerminalRowView({ row }: { row: TerminalRow }) {
  const duration =
    row.durationMs === undefined ? undefined : row.durationMs >= 1000
      ? `${(row.durationMs / 1000).toFixed(1)}s`
      : `${String(row.durationMs)}ms`;
  const outcome =
    !row.done
      ? null
      : row.cancelled === true
        ? { kind: 'error' as const, text: t('row.terminal.cancelled') }
        : row.exitCode === 0
          ? { kind: 'ok' as const, text: t('row.terminal.ok') }
          : {
              kind: 'error' as const,
              text: row.message ?? (row.exitCode === undefined
                ? t('row.terminal.failed')
                : `${t('row.terminal.exit')} ${String(row.exitCode)}${duration === undefined ? '' : ` · ${duration}`}`),
            };
  const output = [row.stdoutTail, row.stderrTail]
    .filter((part): part is string => part !== undefined && part.trim() !== '')
    .join('\n');
  const body = [
    row.cwd === undefined ? undefined : `${t('row.terminal.cwd')} ${row.cwd}`,
    duration === undefined || row.done !== true ? undefined : `${t('row.terminal.duration')} ${duration}`,
    output === '' ? undefined : output,
  ]
    .filter((part): part is string => part !== undefined)
    .join('\n');
  const node: CommandNode = {
    kind: 'command',
    seq: row.seq,
    time: row.ts,
    commandId: `terminal:${String(row.seq)}`,
    name: row.command === '' ? t('row.terminal.unnamed') : row.command,
    args: row.cwd === undefined ? {} : { cwd: row.cwd },
    outcome,
  };
  return (
    <div className="row row-command row-terminal">
      <GenericCommandCard
        node={node}
        t={t}
        runningSummary={t('row.terminal.running')}
      />
      {body !== '' && <pre className="row-terminal-tail">{body}</pre>}
    </div>
  );
});

/**
 * Request context plus the one real system prompt row the log carries.
 *
 * `request/context` names what a request carried but deliberately does not copy
 * the prompt; `session/start.system` is the row that does. The projector joins
 * them here, so the disclosure shows the actual model-visible text instead of a
 * synthetic “missing body” sentence. When the prompt was clipped at the 8 KiB
 * cap, the row says so rather than pretending the visible body is complete.
 */
export const RequestContextRowView = memo(function RequestContextRowView({
  row,
}: {
  row: RequestContextRow;
}) {
  const summary = [
    row.model === undefined ? undefined : `${t('row.context.model')} ${row.model}`,
    row.messages === undefined ? undefined : `${String(row.messages)} ${t('row.context.messages')}`,
    row.tools === undefined
      ? undefined
      : row.toolsBytes === undefined
        ? `${String(row.tools)} ${t('row.context.tools')}`
        : t('row.context.toolsWithBytes', { count: String(row.tools), bytes: String(row.toolsBytes) }),
    row.systemBytes === undefined ? undefined : `${String(row.systemBytes)} ${t('row.context.bytes')}`,
  ]
    .filter((part): part is string => part !== undefined)
    .join(' · ');
  const text = [
    row.provider === undefined ? undefined : `${t('row.context.provider')} ${row.provider}`,
    summary,
    row.systemFingerprint === undefined ? undefined : `${t('row.context.fingerprint')} ${row.systemFingerprint}`,
  ]
    .filter((part): part is string => part !== undefined)
    .join('\n');
  const fallback = [
    t('row.context.systemMissing'),
    row.systemBytes === undefined ? undefined : `${t('row.context.bytes')} ${String(row.systemBytes)}`,
    row.systemFingerprint === undefined ? undefined : `${t('row.context.fingerprint')} ${row.systemFingerprint}`,
  ]
    .filter((part): part is string => part !== undefined)
    .join(' · ');
  const actualSystem = row.systemText ?? '';
  const hasSystem = actualSystem !== '';
  return (
    <div className="row row-context">
      <ContextInjectionRow
        content={[{ type: 'text', text }]}
        source={null}
        producer={{ role: 'context', label: t('row.context.injection') }}
        form={null}
        t={t}
      />
      <SystemPromptRow text={hasSystem ? actualSystem : fallback} t={t} />
      {row.systemTruncated === true && (
        <p className="row-context-note">{t('row.context.systemTruncated')}</p>
      )}
    </div>
  );
});

/** A slash command is a command node, not a fabricated message row. */
export const CommandRunRowView = memo(function CommandRunRowView({
  row,
}: {
  row: CommandRunRow;
}) {
  const node: CommandNode = {
    kind: 'command',
    seq: row.seq,
    time: row.ts,
    commandId: `command:${String(row.seq)}`,
    name: row.command,
    args: { name: row.name },
    outcome: {
      kind: row.outcome === 'handled' ? 'ok' : 'error',
      text: t(row.outcome === 'handled' ? 'command.done' : 'command.failed'),
    },
  };
  return (
    <div className="row row-command">
      <GenericCommandCard node={node} t={t} />
    </div>
  );
});

/** A long task's own line. A note in the reading column, never a message bubble. */
export const ProgressRowView = memo(function ProgressRowView({
  row,
}: {
  row: ProgressRow;
}) {
  return (
    <div className="row row-progress" data-progress>
      <span className="row-progress-label">{tx('progress.label')}</span>
      {row.percent !== undefined && (
        <span className="row-progress-percent">{row.percent}%</span>
      )}
      <span className="row-progress-text">{row.text}</span>
    </div>
  );
});

/** A compaction bracket: running, failed, or succeeded. Successful pairs yield to the summary row. */
export const CompactionTxnRowView = memo(function CompactionTxnRowView({
  row,
}: {
  row: CompactionTxnRow;
}) {
  const text = [
    row.reason === undefined ? undefined : `${t('row.compaction.reason')} ${row.reason}`,
    row.message,
  ]
    .filter((part): part is string => part !== undefined)
    .join('\n');
  const node: CommandNode = {
    kind: 'command',
    seq: row.seq,
    time: row.ts,
    commandId: `compaction:${String(row.seq)}`,
    name: t('row.compaction.name'),
    args: row.from === undefined || row.to === undefined ? {} : { from: row.from, to: row.to },
    outcome: row.compactionPhase === 'start'
      ? null
      : {
          kind: row.ok === true ? 'ok' : 'error',
          ...(text === '' ? {} : { text }),
        },
  };
  return (
    <div className="row row-command row-compaction">
      <CompactionCommandCard
        node={node}
        t={t}
      />
    </div>
  );
});

export const ApprovalRowView = memo(function ApprovalRowView({
  row,
  detail = 'verbose',
}: {
  row: ApprovalRow;
  detail?: ProcessDetail;
}) {
  const decided = row.decision !== undefined;
  return (
    <div className={`row row-approval${decided ? '' : ' row-approval-pending'}`}>
      <div className="row-meta">
        <span>{t('ui.5ce60cb75d')}</span>
        {/* 调用 id 是调试地址，只在详细档画；精简/标准留审批事实本身。 */}
        {detail === 'verbose' && <span className="mono">{row.callId}</span>}
        <span className={`pill ${row.decision === 'deny' ? 'pill-bad' : decided ? 'pill-good' : 'pill-muted'}`}>
          {row.decision ?? tx("dyn.59a9eb4e65")}
        </span>
        {row.note !== undefined && <span>{t('ui.9852b06629')}{row.note}</span>}
      </div>
      <p>
        <span className="mono">{row.tool}</span>
        {row.reason !== undefined && <span className="muted"> — {row.reason}</span>}
      </p>
      {(() => {
        const command = commandOf({
          callId: row.callId,
          name: row.tool,
          ...(row.args === undefined ? {} : { argsRaw: JSON.stringify(row.args) }),
        });
        return command === undefined ? null : (
          <pre className="mono approval-command" data-approval-command>{command}</pre>
        );
      })()}
      {row.args !== undefined && <pre className="mono tool-args">{formatJson(row.args)}</pre>}
    </div>
  );
});

export const SummaryRowView = memo(function SummaryRowView({ row }: { row: SummaryRow }) {
  const records =
    row.from !== undefined && row.to !== undefined && row.to >= row.from
      ? row.to - row.from + 1
      : null;
  return (
    <div className="row row-summary">
      <div className="row-meta">
        <span>{t('ui.ed4240ed1f')}</span>
        {row.from !== undefined && row.to !== undefined && (
          <span className="mono">{t('ui.855241c285')}{String(row.from)}–{String(row.to)}
          </span>
        )}
      </div>
      <CompactionItem
        node={{ summary: row.text === '' ? null : row.text, shadowedItemCount: records, shadowedTokenCount: null }}
        title={t('ui.c8798fb1a1')}
        t={t}
      />
    </div>
  );
});

/**
 * A `context/compressed` block. This is a note about the transcript, not a turn:
 * it names the seq range the model stopped being sent and what it reads instead.
 * The rows in that range are still on screen, marked folded, because the point of
 * the note is to make the hidden stretch visible, not to make the transcript
 * look shorter than it is.
 *
 * A payload the log could not describe completely renders here too, with the
 * `incomplete` pill and the problem spelled out: a block that hides rows must
 * never disappear quietly.
 */
export const CompressedRowView = memo(function CompressedRowView({
  row,
  detail = 'verbose',
}: {
  row: CompressedRow;
  detail?: ProcessDetail;
}) {
  const verbose = detail === 'verbose';
  const range =
    row.from !== undefined && row.to !== undefined
      ? tx("dyn.48e6b2419e", { v1: String(row.from), v2: String(row.to) })
      : row.from !== undefined
        ? tx("dyn.b6d0085654", { v1: String(row.from) })
        : row.to !== undefined
          ? tx("dyn.b622d67802", { v1: String(row.to) })
          : tx("dyn.5099a36d58");
  // The writer's own count when it said one, otherwise the count the range
  // implies — the range is the address, the count is only a diagnostic (§4.0.3).
  const records =
    row.messages !== undefined && row.messages > 0
      ? row.messages
      : row.from !== undefined && row.to !== undefined && row.to >= row.from
        ? row.to - row.from + 1
        : undefined;
  const count = records === undefined ? '' : tx("dyn.89093141e4", { v1: String(records) });
  // One string, not adjacent JSX expressions: JSX drops the whitespace between
  // expressions on different lines, which would glue `40` to `(29 records)`.
  // 详细档保留序号范围（调试地址）；精简/标准只说事实与条数，不画序号。
  const head = row.summary === '' ? tx("dyn.a2c59b00a5") : tx("dyn.accb634106");
  const note = verbose ? `${head} ${range}${count}` : `${head}${count}`;
  return (
    <div className={`row row-compressed${row.incomplete ? ' row-compressed-incomplete' : ''}`}>
      <div className="row-meta">
        <span>{t('ui.4b8163f527')}</span>
        {row.incomplete && <span className="pill pill-warn">{t('ui.9d9833a6f6')}</span>}
        {verbose && row.blockId !== '' && (
          <span className="mono muted" title={row.blockId}>
            {row.blockId.slice(0, 8)}
          </span>
        )}
        <span>{formatTime(row.ts)}</span>
      </div>
      <p className="mono compressed-note">{note}</p>
      {row.problem !== undefined && <p className="compressed-problem">{t('ui.411e243a24')}{row.problem}</p>}
      {row.summary !== '' && (
        /* DSH 的压缩标记披露：标题保留 h 的措辞；token 计数投影里没有，恒 null。 */
        <CompactionItem
          node={{ summary: row.summary, shadowedItemCount: records ?? null, shadowedTokenCount: null }}
          title={t('ui.c194532943')}
          t={t}
        />
      )}
    </div>
  );
});

export const ErrorRowView = memo(function ErrorRowView({ row }: { row: ErrorRow }) {
  return (
    <div className="row row-error">
      <div className="row-meta">
        <span>{t('ui.b859c7be75')}</span>
        {row.code !== undefined && <span className="error-code">{row.code}</span>}
        {row.retryable === true && <span className="row-reason">{t('ui.5ffe0b99be')}</span>}
        <span>{formatTime(row.ts)}</span>
      </div>
      <p className="mono">{row.message}</p>
    </div>
  );
});

export const TurnRowView = memo(function TurnRowView({ row }: { row: TurnRow }) {
  return (
    <div className="row row-turn">
      <span className="turn-rule" />
      <span className="turn-label">
        {t('row.turn.number', { turn: row.turn })}
        {row.phase === 'end' ? tx("dyn.00f3f5a293") : tx("dyn.3d9d522d54")}
        {row.reason !== undefined ? t('row.turn.reason', { reason: row.reason }) : ''}
      </span>
      <span className="turn-rule" />
    </div>
  );
});

/**
 * The generic renderer for any event type the transcript has no view for.
 * events-v1.md §6: an old reader must survive a new log, so `future/thing`
 * renders as a titled payload dump instead of disappearing.
 */
export const EventRowView = memo(function EventRowView({ row }: { row: EventRow }) {
  const [open, setOpen] = useState(false);
  const payload = formatJson(row.payload);
  if (row.folded) {
    return (
      <div className="row row-event row-event-folded">
        <button type="button" className="link-button" onClick={() => setOpen((v) => !v)}>
          {open ? '▾' : '▸'} {row.type}
        </button>
        <span className="mono muted">{t('ui.6cd7c92cbd')}{String(row.seq)}</span>
        {open && payload !== '' && <pre className="mono tool-args">{payload}</pre>}
      </div>
    );
  }
  return (
    <div className="row row-event">
      <div className="row-meta">
        <span className="mono event-type">{row.type}</span>
        <span className="mono muted">{t('ui.6cd7c92cbd')}{String(row.seq)}</span>
        <span>{formatTime(row.ts)}</span>
      </div>
      {payload !== '' && <pre className="mono tool-args">{payload}</pre>}
    </div>
  );
});

export const ToolRowView = memo(function ToolRowView({
  row,
  detail,
}: {
  row: ToolRow;
  detail?: ProcessDetail;
}) {
  return (
    <div className="row row-tool">
      <ToolCard row={row} detail={detail} />
    </div>
  );
});

/**
 * Dispatch on `kind`; the row object identity is the memo key.
 * detail 可选，默认 verbose：rows.test.tsx 直接渲染单行不传档位，仍要看到全部
 * 调试标记；Transcript 把它当前生效的档位传进来，精简/标准据此收起标记。
 * event 行本就只在 verbose 出现（rowsForDetail 过滤），无需再门控。
 */
export const TranscriptRow = memo(function TranscriptRow({
  row,
  detail = 'verbose',
  branchSeq,
  onForkAt,
}: {
  row: Row;
  detail?: ProcessDetail;
  /** 助手气泡可用的分叉切点；只对 assistant 行有意义。 */
  branchSeq?: number;
  onForkAt?: (seq: number) => void;
}) {
  switch (row.kind) {
    case 'user':
      return <UserRowView row={row} detail={detail} />;
    case 'assistant':
      return (
        <AssistantRowView
          row={row}
          detail={detail}
          {...(branchSeq === undefined ? {} : { branchSeq })}
          {...(onForkAt === undefined ? {} : { onForkAt })}
        />
      );
    case 'tool':
      return <ToolRowView row={row} detail={detail} />;
    case 'terminal':
      return <TerminalRowView row={row} />;
    case 'context':
      return <RequestContextRowView row={row} />;
    case 'command':
      return <CommandRunRowView row={row} />;
    case 'progress':
      return <ProgressRowView row={row} />;
    case 'approval':
      return <ApprovalRowView row={row} detail={detail} />;
    case 'summary':
      return <SummaryRowView row={row} />;
    case 'compaction':
      return <CompactionTxnRowView row={row} />;
    case 'compressed':
      return <CompressedRowView row={row} detail={detail} />;
    case 'error':
      return <ErrorRowView row={row} />;
    case 'turn':
      return <TurnRowView row={row} />;
    case 'event':
      return <EventRowView row={row} />;
  }
});