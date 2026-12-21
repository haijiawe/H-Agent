// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 输入区外壳（Wave 4）：受控组件，只收 value/onChange/onSend/onStop。
// Morrow 的 composer 有 53 处 store、4 处 IPC，照搬会把发送逻辑写两遍，所以这里
// 只做视觉外壳：状态与发送规则来自 state/composer/composerDraft.ts 的同一个 hook，
// H 的 Composer 用的是它，这里不再抄一遍（Enter 发送、Shift+Enter 换行，
// 重入闸、只受理才清空，都是那份实现的一部分）。
//
// 布局按 DSH 的 InputBar 重排：28px 卡片圆角、输入区在上、工具条在下；
// 左侧只有 +、权限和「计划中」状态（未开计划时不放常驻「计划/默认」chip），
// 右侧是模型+推理等级与一枚 34px 圆形主按钮。空草稿运行中主按钮是 Stop；
// 有草稿时 Enter 进入本机队列，回合结束后逐条发出。
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type {
  ChangeEvent,
  ClipboardEvent,
  DragEvent,
  JSX,
  KeyboardEvent,
} from 'react';
import type { AgentApi, OutgoingAttachment } from '../../api/core/client';
import type { PathHit, PathSearchResult } from '../../api/workspace/workbench';
import { formatBytes, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENTS } from '../../state/composer/attachments';
import type { DraftAttachment } from '../../state/composer/attachments';
import { isSubmitKey, useComposerDraft } from '../../state/composer/composerDraft';
import { useInboxController } from '../../state/session/useInboxController';
import { externalCommandDraft, externalSlashCommands, type ExternalSlashCommand } from '../../state/composer/slash';
import { pluginCatalog } from '../../api/workspace/workbenches';
import { t as ui } from '../../i18n';
import { MorrowModelPicker } from './MorrowModelPicker';
import { VoiceButton } from '../../components/session/VoiceButton';
import { permissionDescription, permissionLabel, needsRiskConfirmation, FULL_ACCESS_PRESET } from '../shared/approval';
import type { PermissionPreset } from '../../api/core/protocol';
import type { ProviderCatalog } from '../../api/providers/models';
import type { ModelSwitchReply, ProviderEffortReply } from '../../api/providers/providers';

export interface MorrowComposerProps {
  value: string;
  onChange: (next: string) => void;
  /** 只送文本；宿主之外的预览仍走这条。 */
  onSend: (text: string) => Promise<boolean>;
  /**
   * 宿主输入区的完整发送路径。给了它，附件与计划位才跟着这条消息走；
   * 没给时附件入口不渲染，避免出现「选了文件却没送出去」的假按钮。
   */
  onSendRich?: (
    text: string,
    attachments: readonly OutgoingAttachment[],
    plan: boolean,
  ) => Promise<boolean>;
  /** Host only: append text to the running turn (Ctrl/Cmd+Enter). */
  onSteer?: (text: string) => Promise<boolean>;
  /** Live host only: durable next-turn queue write (`mode=queue`). */
  onQueueMessage?: (
    text: string,
    attachments: readonly OutgoingAttachment[],
    plan: boolean,
  ) => Promise<boolean>;
  /**
   * Live host only: durable inbox client + session identity. When present the
   * dock is backed by `GET /inbox`, not composer-local state, so rows survive a
   * reload and can be edited, withdrawn, reordered or steered from the log.
   */
  inboxApi?: AgentApi;
  inboxSessionId?: string;
  inboxSeq?: number;
  /** 运行中才有停止；没有回调就不画停止按钮。 */
  onStop?: () => Promise<boolean>;
  /** Host only: live catalogue for the model picker. Omitted in preview. */
  onLoadModels?: () => Promise<ProviderCatalog>;
  /** Host only: switch the running process's model without a restart. */
  onSelectModel?: (model: string) => Promise<ModelSwitchReply>;
  /** Reasoning level in force; empty means the provider's own default. */
  effort?: string;
  /** Whether the running line's wire carries the field at all. */
  effortSupported?: boolean;
  /** Host only: change the level for the next turn. */
  onSelectEffort?: (level: string) => Promise<ProviderEffortReply>;
  disabled: boolean;
  running: boolean;
  model: string;
  /** 运行模式（模型给，不读 store）；未开计划时 DSH 不显示这个 chip。 */
  mode: string;
  /** 权限预设（模型给，不读 store）。 */
  permission: string;
  /** 当前预设 id；菜单据此打勾。 */
  permissionValue?: string;
  /** 进程提供的预设表；空数组时菜单只解释当前值。 */
  permissionOptions?: readonly PermissionPreset[];
  /** Host only: switch to a preset. `confirm` is the risk gate's answer. */
  onSelectPermission?: (preset: string, confirm?: boolean) => Promise<boolean>;
  /**
   * Host only: path search behind the `@` menu. Without it the composer does
   * not advertise a mention it cannot resolve; with it, a selected row becomes
   * a real `@[label](file:path)` token, not a decorative string.
   */
  onSearchPaths?: (query: string) => Promise<PathSearchResult>;
  /** 当前可见的会话；`@` 菜单在路径之后列出它们，选中写成 `session:` 引用。 */
  mentionSessions?: readonly MentionSession[];
  /** `/download-log`：真实下载该会话的 JSONL 日志。 */
  onDownloadLog?: () => Promise<void>;
  /** `/compact`：请求当前会话压缩历史；只有服务端能做时才挂。 */
  onCompact?: () => Promise<void>;
}

interface QueuedMessage {
  id: number;
  text: string;
  attachments: readonly OutgoingAttachment[];
  plan: boolean;
}

interface QueueViewRow {
  key: string;
  id: number | string;
  text: string;
  queueKind: 'nextTurn' | 'nextStep';
  attachments: readonly OutgoingAttachment[];
}

interface CommandRow {
  name: string;
  label: string;
  description: string;
  external?: ExternalSlashCommand;
}

function PlusIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="M8 2.25v11.5M2.25 8h11.5" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
    </svg>
  );
}

function ChevronDown(): JSX.Element {
  return (
    <svg className="mo-chevron" viewBox="0 0 14 14" width="12" height="12" aria-hidden focusable="false">
      <path d="m3.5 5.25 3.5 3.5 3.5-3.5" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function ShieldIcon(): JSX.Element {  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="M8 1.75 3.25 3.5v4.1c0 2.9 1.9 5.3 4.75 6.65 2.85-1.35 4.75-3.75 4.75-6.65V3.5L8 1.75Z" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" />
      <path d="m5.7 7.8 1.55 1.55 3.05-3.1" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/** DSH draws one permission glyph per preset; ours follows the preset value. */
function PermissionGlyph({ value }: { value: string }): JSX.Element {
  if (value === 'read-only') {
    return (
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
        <path d="M1.8 8s2.3-4 6.2-4 6.2 4 6.2 4-2.3 4-6.2 4-6.2-4Z" fill="none" stroke="currentColor" strokeWidth="1.2" />
        <circle cx="8" cy="8" r="1.9" fill="none" stroke="currentColor" strokeWidth="1.2" />
      </svg>
    );
  }
  if (value === FULL_ACCESS_PRESET || value === 'full-access') {
    return (
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
        <path d="M8 1.75 3.25 3.5v4.1c0 2.9 1.9 5.3 4.75 6.65 2.85-1.35 4.75-3.75 4.75-6.65V3.5L8 1.75Z" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" />
        <path d="M5.6 8.2V6.7a2.4 2.4 0 0 1 4.8 0" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" />
        <rect x="5.3" y="8" width="5.4" height="3.9" rx=".7" fill="none" stroke="currentColor" strokeWidth="1.2" />
      </svg>
    );
  }
  if (value === 'custom' || value === 'auto') {
    return (
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
        <circle cx="8" cy="8" r="5.8" fill="none" stroke="currentColor" strokeWidth="1.2" />
        <path d="M8 4.4v3.6l2.4 1.5" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" />
      </svg>
    );
  }
  // workspace-write — pencil inside the shield.
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="M8 1.75 3.25 3.5v4.1c0 2.9 1.9 5.3 4.75 6.65 2.85-1.35 4.75-3.75 4.75-6.65V3.5L8 1.75Z" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" />
      <path d="m5.4 9.4.35-1.5 2.9-2.9a.75.75 0 0 1 1.05 0l.65.65a.75.75 0 0 1 0 1.05l-2.9 2.9-1.5.35Z" fill="none" stroke="currentColor" strokeWidth="1.1" strokeLinejoin="round" />
    </svg>
  );
}

function PlanIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <rect x="2.75" y="2.25" width="10.5" height="11.5" rx="2" fill="none" stroke="currentColor" strokeWidth="1.2" />
      <path d="M5.5 5.5h5M5.5 8h5M5.5 10.5h3" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" />
    </svg>
  );
}

function PaperclipIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="m10.9 4.9-4.6 4.6a1.7 1.7 0 0 0 2.4 2.4l4.1-4.1a3.2 3.2 0 0 0-4.5-4.5L3.7 7.9a4.7 4.7 0 0 0 6.6 6.6l4-4" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" />
    </svg>
  );
}

function SendIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden focusable="false">
      <path
        d="M8.31.98c.36.07.67.22.95.45.23.18.47.43.72.68l4.73 4.73-1.42 1.41L9 3.96v11.08H7V3.96L2.71 8.25 1.29 6.83l4.73-4.73c.25-.25.49-.49.72-.68.24-.19.55-.39.95-.45.21-.03.42-.02.63.01Z"
        fill="currentColor"
      />
    </svg>
  );
}

function StopIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden focusable="false">
      <rect x="3" y="3" width="10" height="10" rx="3" fill="currentColor" />
    </svg>
  );
}

function SpinnerIcon(): JSX.Element {
  return (
    <svg className="mo-composer-spinner" viewBox="0 0 16 16" width="16" height="16" aria-hidden focusable="false">
      <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeOpacity="0.35" strokeWidth="2" />
      <path d="M8 2a6 6 0 0 1 6 6" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
    </svg>
  );
}

function QueueIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="M3 4.25h10M3 8h10M3 11.75h6.5" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
    </svg>
  );
}

function ChevronUp(): JSX.Element {
  return (
    <svg viewBox="0 0 14 14" width="14" height="14" aria-hidden focusable="false">
      <path d="m3.5 8.75 3.5-3.5 3.5 3.5" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function EditIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="m9.9 3.1 3 3M3.5 12.5l.6-3.1 6.1-6.1a1.4 1.4 0 0 1 2 0l.9.9a1.4 1.4 0 0 1 0 2L7 12.3l-3.5.2Z" fill="none" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function TrashIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="M3.5 4.75h9M6.25 4.75V3.5h3.5v1.25M4.75 4.75l.5 8h5.5l.5-8M6.75 6.75v4M9.25 6.75v4" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function SendNowIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="M13.2 2.8 2.9 6.6l3.4 1.2 1.2 3.4 5.7-8.4ZM6.3 7.8l3.1 3.1" fill="none" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function CheckIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="m3 8.5 3.2 3.2L13 4.9" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function CloseIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="m4 4 8 8M12 4l-8 8" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
    </svg>
  );
}

function ModelIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="M8 2.25 9.4 6.6 13.75 8 9.4 9.4 8 13.75 6.6 9.4 2.25 8 6.6 6.6 8 2.25Z" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" />
    </svg>
  );
}

function imagePreview(attachment: DraftAttachment): string {
  return `data:${attachment.mediaType};base64,${attachment.data}`;
}

/**
 * The `@` token under the caret, when the caret is at the end of the draft.
 *
 * A mention is only offered at a word boundary: `name@example.com` is an
 * address, not a file picker. Keeping this to the tail also means the menu
 * never guesses at which of three `@`s the person meant.
 */
export function atToken(text: string): { start: number; query: string } | null {
  const match = /(?:^|[\s([{])@([^\s@{}[\]]*)$/.exec(text);
  if (match === null) return null;
  const query = match[1] ?? '';
  return { start: text.length - query.length - 1, query };
}

/** The logged form of a mention. The path after `file:` is workspace-relative. */
export function pathMention(hit: PathHit): string {
  return `@[${hit.name}](${hit.kind === 'dir' ? 'folder' : 'file'}:${hit.path})`;
}

export interface MentionSession {
  id: string;
  title: string;
}

/** A past conversation mentioned by title; `session:` is resolved by the server. */
export function sessionMention(session: MentionSession): string {
  return `@[${session.title}](session:${session.id})`;
}

interface MentionRow {
  key: string;
  label: string;
  detail: string;
  mention: string;
}

export function MorrowComposer({
  value,
  onChange,
  onSend,
  onSendRich,
  onSteer,
  onQueueMessage,
  inboxApi,
  inboxSessionId,
  inboxSeq = 0,
  onStop,
  onLoadModels,
  onSelectModel,
  effort = '',
  effortSupported = false,
  onSelectEffort,
  disabled,
  running,
  model,
  permission,
  permissionValue = '',
  permissionOptions = [],
  onSelectPermission,
  onSearchPaths,
  mentionSessions = [],
  onDownloadLog,
  onCompact,
}: MorrowComposerProps): JSX.Element {
  const fileInput = useRef<HTMLInputElement | null>(null);
  const area = useRef<HTMLTextAreaElement | null>(null);
  const plusWrap = useRef<HTMLDivElement | null>(null);
  const commandMenu = useRef<HTMLDivElement | null>(null);
  const permissionWrap = useRef<HTMLDivElement | null>(null);
  const permissionRef = useRef<HTMLButtonElement | null>(null);
  const riskRef = useRef<HTMLDivElement | null>(null);
  const riskTitleId = useId();
  const queueSeq = useRef(0);
  const queueFlushing = useRef(false);
  const [queue, setQueue] = useState<readonly QueuedMessage[]>([]);
  const [queueError, setQueueError] = useState('');
  const [queueCollapsed, setQueueCollapsed] = useState(true);
  const [editingQueue, setEditingQueue] = useState<{ id: number | string; text: string } | null>(null);
  const [queueBusy, setQueueBusy] = useState<number | null>(null);
  const durable =
    inboxApi !== undefined && inboxSessionId !== undefined && onQueueMessage !== undefined;
  const inbox = useInboxController(
    inboxApi ?? null,
    durable ? inboxSessionId : null,
    inboxSeq,
  );
  const [menuOpen, setMenuOpen] = useState(false);
  const [permissionOpen, setPermissionOpen] = useState(false);
  const [permissionPending, setPermissionPending] = useState(false);
  const [riskPreset, setRiskPreset] = useState<string | null>(null);
  const [riskAcknowledged, setRiskAcknowledged] = useState(false);
  const [modelMenuSignal, setModelMenuSignal] = useState(0);
  const [slashDismissed, setSlashDismissed] = useState(false);
  const [slashIndex, setSlashIndex] = useState(0);
  const [atDismissed, setAtDismissed] = useState(false);
  const [atHits, setAtHits] = useState<readonly PathHit[]>([]);
  const [atIndex, setAtIndex] = useState(0);
  const [atLoading, setAtLoading] = useState(false);
  const [atError, setAtError] = useState('');
  const [atTruncated, setAtTruncated] = useState(false);
  const [dragging, setDragging] = useState(false);
  const queueListId = useId();
  const mentionListId = useId();

  const pickerHint = ui('dyn.765a2fe3dc', {
    v1: formatBytes(MAX_ATTACHMENT_BYTES),
    v2: String(MAX_ATTACHMENTS),
  });
  const canAttach = onSendRich !== undefined;

  // Live host: the durable queue is the log. POST mode=queue, then re-read the
  // folded inbox so the dock reflects the stored row (not a local splice).
  // Demo/preview keeps its local queue because it has no session to write to.
  const queueSend = useCallback(
    async (text: string, files: readonly OutgoingAttachment[], planMode: boolean): Promise<boolean> => {
      if (durable && onQueueMessage !== undefined) {
        const accepted = await onQueueMessage(text, files, planMode);
        if (accepted) await inbox.load();
        return accepted;
      }
      queueSeq.current += 1;
      const item: QueuedMessage = {
        id: queueSeq.current,
        text,
        attachments: files,
        plan: planMode,
      };
      setQueue((current) => [...current, item]);
      setQueueError('');
      return true;
    },
    [durable, inbox, onQueueMessage],
  );

  const {
    draft,
    changeDraft,
    attachments,
    remove,
    refusals,
    dismissRefusals,
    reading,
    addPicked,
    plan,
    togglePlan,
    sending,
    stopping,
    blocked,
    notice,
    submit,
    stop,
  } = useComposerDraft({
    disabled,
    running,
    value,
    onValueChange: onChange,
    // 宿主给了完整签名时，附件和计划位跟着消息走；预览只送一句话，保持旧行为。
    onSend: (text, files, planMode) =>
      onSendRich === undefined ? onSend(text) : onSendRich(text, files, planMode),
    onQueue: queueSend,
    onSteer,
    onStop,
  });

  const empty = draft.trim() === '';

  // Auto-grow to the content, capped at 14 lines (same rule as DSH and the
  // classic composer). The cap comes from the live line-height so all three
  // font-size preferences keep fourteen lines.
  const resize = useCallback((): void => {
    const box = area.current;
    if (box === null) return;
    box.style.height = 'auto';
    const style = window.getComputedStyle(box);
    const lineHeight = Number.parseFloat(style.lineHeight) || 21;
    const padding =
      (Number.parseFloat(style.paddingTop) || 0) + (Number.parseFloat(style.paddingBottom) || 0);
    const max = lineHeight * 14 + padding;
    const next = Math.min(box.scrollHeight, max);
    box.style.height = `${String(Math.max(next, 0))}px`;
    box.style.overflowY = box.scrollHeight > max ? 'auto' : 'hidden';
  }, []);

  useLayoutEffect(() => {
    resize();
  }, [draft, resize]);

  // Compute the visible rows from one source: the durable log fold on a live
  // host, or the local queue in the demo preview.
  const rows: readonly QueueViewRow[] = durable
    ? [
        ...(inbox.report?.nextTurn ?? []).map((item) => ({
          key: `turn:${item.id}`,
          id: item.id,
          text: item.text,
          queueKind: 'nextTurn' as const,
          attachments: [],
        })),
        ...(inbox.report?.nextStep ?? []).map((item) => ({
          key: `step:${item.id}`,
          id: item.id,
          text: item.text,
          queueKind: 'nextStep' as const,
          attachments: [],
        })),
      ]
    : queue.map((item) => ({
        key: `local:${String(item.id)}`,
        id: item.id,
        text: item.text,
        queueKind: 'nextTurn' as const,
        attachments: item.attachments,
      }));
  const queueCount = rows.length;
  const queueErrorText = durable
    ? (inbox.actionError ?? inbox.loadError ?? '')
    : queueError;
  const queuePaused = durable && inbox.report?.paused === true;
  const busyKey = (item: QueueViewRow): boolean =>
    durable ? inbox.busyId === String(item.id) : queueBusy === item.id;

  // A queue that emptied leaves no dock behind, and an edit that lost its row
  // (sent by the flush below) must not keep an orphan editor open.
  useEffect(() => {
    if (queueCount === 0) {
      setQueueCollapsed(true);
      setEditingQueue(null);
      setQueueError('');
      return;
    }
    if (
      editingQueue !== null &&
      !rows.some((item) => item.id === editingQueue.id)
    ) {
      setEditingQueue(null);
    }
  }, [queueCount, rows, editingQueue]);

  // Flush the local queue when the turn ends. One item at a time; a failed
  // send leaves the item in place and offers a retry instead of dropping it.
  // The live host never reaches this: its queue is claimed by the server loop.
  useEffect(() => {
    if (durable || running || queue.length === 0 || queueFlushing.current || editingQueue !== null || queueBusy !== null) return;
    const head = queue[0];
    if (head === undefined) return;
    queueFlushing.current = true;
    setQueueError('');
    const send = onSendRich === undefined
      ? onSend(head.text)
      : onSendRich(head.text, head.attachments, head.plan);
    send.then(
      (accepted) => {
        if (accepted) {
          setQueue((current) => current.filter((item) => item.id !== head.id));
        } else {
          setQueueError(ui('composer.queueFailed'));
        }
      },
      () => {
        setQueueError(ui('composer.queueFailed'));
      },
    ).finally(() => {
      queueFlushing.current = false;
    });
  }, [running, queue, editingQueue, queueBusy, onSend, onSendRich]);

  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (event: PointerEvent): void => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (plusWrap.current?.contains(target) === true) return;
      if (commandMenu.current?.contains(target) === true) return;
      setMenuOpen(false);
    };
    const onKeyDown = (event: globalThis.KeyboardEvent): void => {
      if (event.key === 'Escape') setMenuOpen(false);
    };
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [menuOpen]);

  useEffect(() => {
    if (!permissionOpen) return undefined;
    const onPointerDown = (event: PointerEvent): void => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (permissionWrap.current?.contains(target) === true) return;
      setPermissionOpen(false);
    };
    const onKeyDown = (event: globalThis.KeyboardEvent): void => {
      if (event.key === 'Escape') setPermissionOpen(false);
    };
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [permissionOpen]);

  useEffect(() => {
    if (blocked) {
      setMenuOpen(false);
      setPermissionOpen(false);
    }
  }, [blocked]);

  const [externalCommands, setExternalCommands] = useState<readonly ExternalSlashCommand[]>([]);
  useEffect(() => {
    let alive = true;
    void pluginCatalog()
      .then((catalog) => {
        if (alive) setExternalCommands(externalSlashCommands(catalog.plugins));
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, []);
  const commands: readonly CommandRow[] = [
    { name: 'model', label: '/model', description: ui('composer.slash.model') },
    { name: 'permission', label: '/permission', description: ui('composer.slash.permission') },
    ...(onCompact === undefined
      ? []
      : [{ name: 'compact' as const, label: '/compact', description: ui('composer.slash.compact') }]),
    ...(onDownloadLog === undefined
      ? []
      : [{ name: 'download-log' as const, label: '/download-log', description: ui('composer.slash.downloadLog') }]),
    { name: 'plan', label: '/plan', description: ui('composer.slash.plan') },
    { name: 'help', label: '/help', description: ui('composer.slash.help') },
    ...externalCommands.map((command) => ({
      name: command.name,
      label: `/${command.name}`,
      description: command.description,
      external: command,
    })),
  ];
  const slashToken =
    draft.startsWith('/') && !/\s/.test(draft) ? draft.slice(1).toLowerCase() : null;
  const slashMatches =
    slashToken === null ? [] : commands.filter((row) => row.name.startsWith(slashToken));
  const slashOpen = slashToken !== null && !slashDismissed && !blocked && slashMatches.length > 0;
  const activeIndex = Math.min(slashIndex, Math.max(slashMatches.length - 1, 0));
  const activeCommand = slashMatches[activeIndex];

  const mention = onSearchPaths === undefined || blocked || slashOpen ? null : atToken(draft);
  const sessionHitRows: MentionRow[] =
    mention === null || mention.query === ''
      ? []
      : mentionSessions
          .filter((session) => {
            const needle = mention.query.toLowerCase();
            return (
              session.title.toLowerCase().includes(needle) ||
              session.id.toLowerCase().includes(needle)
            );
          })
          .slice(0, 6)
          .map((session) => ({
            key: `session:${session.id}`,
            label: session.title,
            detail: ui('composer.mention.session'),
            mention: sessionMention(session),
          }));
  const pathHitRows: MentionRow[] =
    mention === null
      ? []
      : atHits.map((hit) => ({
          key: `${hit.kind}:${hit.path}`,
          label: hit.name,
          detail: hit.path,
          mention: pathMention(hit),
        }));
  const mentionRows: MentionRow[] = [...sessionHitRows, ...pathHitRows];
  const mentionOpen =
    mention !== null &&
    !atDismissed &&
    (atLoading || atError !== '' || mentionRows.length > 0 || mention.query !== '');
  const activeMention = Math.min(atIndex, Math.max(mentionRows.length - 1, 0));

  useEffect(() => {
    if (mention === null || atDismissed || onSearchPaths === undefined) return undefined;
    let live = true;
    setAtError('');
    const timer = window.setTimeout(() => {
      setAtLoading(true);
      onSearchPaths(mention.query).then(
        (found) => {
          if (!live) return;
          setAtHits(found.entries);
          setAtTruncated(found.truncated);
          setAtIndex(0);
        },
        () => {
          if (!live) return;
          setAtHits([]);
          setAtTruncated(false);
          setAtError(ui('composer.mentionFailed'));
        },
      ).finally(() => {
        if (live) setAtLoading(false);
      });
    }, mention.query === '' ? 0 : 140);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [mention?.query, mention === null, atDismissed, onSearchPaths]);

  useEffect(() => {
    setSlashIndex(0);
  }, [draft]);

  const runSurfaceCommand = (text: string): boolean => {
    const word = text.trim().toLowerCase();
    if (word === '/compact' && onCompact !== undefined) {
      setSlashDismissed(true);
      setMenuOpen(false);
      changeDraft('');
      void onCompact();
      return true;
    }
    if (word === '/download-log' && onDownloadLog !== undefined) {
      setSlashDismissed(true);
      setMenuOpen(false);
      changeDraft('');
      void onDownloadLog();
      return true;
    }
    if (word !== '/model' && word !== '/permission') return false;
    setSlashDismissed(true);
    setMenuOpen(false);
    changeDraft('');
    if (word === '/model') {
      setModelMenuSignal((value) => value + 1);
    } else {
      setPermissionOpen(true);
    }
    return true;
  };

  const chooseSlash = (row: CommandRow | undefined): void => {
    if (row === undefined) return;
    setSlashDismissed(true);
    if (row.external !== undefined) {
      onChange(externalCommandDraft(row.external));
      return;
    }
    if (runSurfaceCommand(`/${row.name}`)) return;
    void submit(`/${row.name}`);
  };

  const chooseMention = (hit: MentionRow | undefined): void => {
    if (hit === undefined || mention === null) return;
    const next = `${draft.slice(0, mention.start)}${hit.mention} `;
    setAtDismissed(true);
    changeDraft(next);
    requestAnimationFrame(() => {
      const box = area.current;
      if (box === null) return;
      box.focus();
      box.setSelectionRange(next.length, next.length);
    });
  };

  const onInputKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>): void => {
    if (mentionOpen) {
      if (event.key === 'Escape') {
        event.preventDefault();
        setAtDismissed(true);
        return;
      }
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        const delta = event.key === 'ArrowDown' ? 1 : -1;
        setAtIndex((current) => {
          const count = mentionRows.length;
          return count === 0 ? 0 : (Math.min(current, count - 1) + delta + count) % count;
        });
        return;
      }
      if ((event.key === 'Enter' && !event.shiftKey) || event.key === 'Tab') {
        event.preventDefault();
        chooseMention(mentionRows[activeMention]);
        return;
      }
    }
    if (slashOpen) {
      if (event.key === 'Escape') {
        event.preventDefault();
        setSlashDismissed(true);
        return;
      }
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        const delta = event.key === 'ArrowDown' ? 1 : -1;
        setSlashIndex((current) => {
          const count = slashMatches.length;
          return count === 0 ? 0 : (Math.min(current, count - 1) + delta + count) % count;
        });
        return;
      }
      if ((event.key === 'Enter' && !event.shiftKey) || event.key === 'Tab') {
        event.preventDefault();
        chooseSlash(activeCommand);
        return;
      }
    }
    if (isSubmitKey(event)) {
      event.preventDefault();
      if (runSurfaceCommand(draft)) return;
      // DSH's exact chord: Ctrl/Cmd+Enter chooses the complementary delivery
      // mode (steer while plain Enter queues) instead of being ignored.
      void submit(undefined, event.ctrlKey || event.metaKey ? 'accelerated' : 'enter');
    }
  };

  const pick = async (event: ChangeEvent<HTMLInputElement>): Promise<void> => {
    const input = event.currentTarget;
    const picked = Array.from(input.files ?? []);
    // 清空 value 才能再次选同一个文件；文件 input 只在新值不同时触发 change。
    input.value = '';
    await addPicked(picked);
  };

  const acceptsDrop = canAttach && !blocked && !reading;
  const onDrop = (event: DragEvent<HTMLFormElement>): void => {
    if (!acceptsDrop) return;
    event.preventDefault();
    setDragging(false);
    const picked = Array.from(event.dataTransfer.files ?? []);
    if (picked.length > 0) void addPicked(picked);
  };
  const onPaste = (event: ClipboardEvent<HTMLFormElement>): void => {
    if (!acceptsDrop) return;
    const picked = Array.from(event.clipboardData.files ?? []);
    if (picked.length === 0) return;
    event.preventDefault();
    void addPicked(picked);
  };

  const inputLabel = disabled
    ? ui('morrow.composer.waiting')
    : plan
      ? ui('morrow.composer.planMessage')
      : ui('morrow.composer.message');
  const keyboardHint = running ? ui('composer.queueHint') : ui('dyn.0e9125bbfb');
  const permissionText = permission;
  const currentPreset = permissionOptions.find((option) => option.value === permissionValue);

  // DSH applies a permission preset to the session at once. A widening preset
  // goes through the risk gate first; everything else writes both knobs and the
  // chip repaints from the server's fold. Clicking the current row just closes.
  const submitPermission = async (preset: string, confirm: boolean): Promise<void> => {
    if (onSelectPermission === undefined || permissionPending) return;
    setPermissionPending(true);
    const changed = await onSelectPermission(preset, confirm);
    setPermissionPending(false);
    if (changed) {
      setPermissionOpen(false);
      setRiskPreset(null);
      setRiskAcknowledged(false);
    }
  };

  const choosePermission = (preset: string): void => {
    if (preset === permissionValue) {
      setPermissionOpen(false);
      return;
    }
    setPermissionOpen(false);
    if (needsRiskConfirmation(permissionOptions, permissionValue, preset)) {
      setRiskAcknowledged(false);
      setRiskPreset(preset);
      return;
    }
    void submitPermission(preset, false);
  };

  const closeRisk = (): void => {
    setRiskPreset(null);
    setRiskAcknowledged(false);
    requestAnimationFrame(() => { permissionRef.current?.focus(); });
  };

  // The risk card is a modal: Escape closes it, and focus starts inside it so a
  // keyboard user does not have to tab in from the composer. Tab stays inside.
  useEffect(() => {
    if (riskPreset === null) return;
    const restore = (): void => { permissionRef.current?.focus(); };
    const onKey = (event: globalThis.KeyboardEvent): void => {
      if (event.key !== 'Escape' || permissionPending) return;
      event.preventDefault();
      setRiskPreset(null);
      setRiskAcknowledged(false);
      requestAnimationFrame(restore);
    };
    document.addEventListener('keydown', onKey);
    const timer = requestAnimationFrame(() => {
      riskRef.current?.querySelector<HTMLInputElement>('.mo-risk-ack input')?.focus();
    });
    return () => {
      document.removeEventListener('keydown', onKey);
      cancelAnimationFrame(timer);
    };
  }, [riskPreset, permissionPending]);

  const trapRiskFocus = (event: KeyboardEvent<HTMLDivElement>): void => {
    if (event.key !== 'Tab') return;
    const nodes = Array.from(
      riskRef.current?.querySelectorAll<HTMLElement>(
        'input, button:not([disabled]), [href], select, textarea, [tabindex]:not([tabindex="-1"])',
      ) ?? [],
    );
    if (nodes.length === 0) return;
    const first = nodes[0];
    const last = nodes[nodes.length - 1];
    if (first === undefined || last === undefined) return;
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };
  const primaryStops = running && empty && onStop !== undefined && !sending;
  const primaryLabel = primaryStops
    ? stopping
      ? ui('composer.stopping')
      : ui('composer.stop')
    : sending
      ? ui('composer.sending')
      : running
        ? ui('composer.queueAction')
        : ui('composer.send');
  const primaryDisabled = primaryStops ? stopping : blocked || reading || empty;
  const onPrimary = (): void => {
    if (primaryStops) {
      void stop();
      return;
    }
    if (primaryDisabled) return;
    void submit();
  };

  const openPlan = (): void => {
    setMenuOpen(false);
    togglePlan();
  };

  const removeQueued = (item: QueueViewRow): void => {
    if (durable) {
      if (inbox.busyId !== null || inbox.movingId !== null) return;
      void inbox.cancel(String(item.id));
      return;
    }
    if (queueBusy !== null || typeof item.id !== 'number') return;
    setQueueError('');
    setQueue((current) => current.filter((row) => row.id !== item.id));
  };

  const saveQueued = (): void => {
    if (editingQueue === null || editingQueue.text.trim() === '') return;
    if (durable) {
      if (inbox.busyId !== null) return;
      void inbox.edit(String(editingQueue.id), editingQueue.text.trim()).then((ok) => {
        if (ok) setEditingQueue(null);
      });
      return;
    }
    if (queueBusy !== null) return;
    setQueue((current) => current.map((item) => (
      item.id === editingQueue.id ? { ...item, text: editingQueue.text } : item
    )));
    setEditingQueue(null);
    setQueueError('');
  };

  const steerQueued = (item: QueueViewRow): void => {
    if (!running) return;
    if (durable) {
      if (item.queueKind !== 'nextTurn' || inbox.busyId !== null) return;
      void inbox.steer(String(item.id));
      return;
    }
    if (onSteer === undefined || queueBusy !== null || typeof item.id !== 'number') return;
    if (item.attachments.length > 0) {
      setQueueError(ui('composer.queueSteerAttachment'));
      return;
    }
    setQueueBusy(item.id);
    setQueueError('');
    onSteer(item.text)
      .then(
        (accepted) => {
          if (accepted) setQueue((current) => current.filter((row) => row.id !== item.id));
          else setQueueError(ui('composer.queueSteerFailed'));
        },
        () => setQueueError(ui('composer.queueSteerFailed')),
      )
      .finally(() => setQueueBusy(null));
  };

  return (
    <div className="mo-composer-stack">
      <form
        className={`composer-shell mo-composer${dragging ? ' is-dragging' : ''}${queueCount > 0 ? ' mo-composer--queued' : ''}`}
        data-testid="morrow-composer"
        onSubmit={(event) => {
          event.preventDefault();
          if (!runSurfaceCommand(draft)) void submit();
        }}
        onDragOver={(event) => {
          if (!acceptsDrop) return;
          if (!Array.from(event.dataTransfer.types).includes('Files')) return;
          event.preventDefault();
          event.dataTransfer.dropEffect = 'copy';
          setDragging(true);
        }}
        onDragLeave={(event) => {
          const next = event.relatedTarget;
          if (next instanceof Node && event.currentTarget.contains(next)) return;
          setDragging(false);
        }}
        onDrop={onDrop}
        onPaste={onPaste}
      >
      {refusals.length > 0 ? (
        <div className="mo-composer-strip mo-composer-refusals" role="alert">
          <ul>
            {refusals.map((refusal, index) => (
              <li key={`${refusal.name ?? 'selection'}-${String(index)}`}>{refusal.reason}</li>
            ))}
          </ul>
          <button type="button" className="mo-composer-strip-close" onClick={dismissRefusals}>
            {ui('ui.6c14bd7f6f')}
          </button>
        </div>
      ) : null}

      {attachments.length > 0 ? (
        <div className="mo-attachment-rail" aria-label={pickerHint}>
          {attachments.map((attachment) => (
            attachment.kind === 'image' ? (
              <div key={attachment.id} className="mo-attachment-image">
                <img
                  src={imagePreview(attachment)}
                  alt={attachment.name}
                  draggable={false}
                />
                <button
                  type="button"
                  className="mo-attachment-remove"
                  aria-label={ui('dyn.8123d266bf', { v1: attachment.name })}
                  disabled={blocked}
                  onClick={() => remove(attachment.id)}
                >
                  <CloseIcon />
                </button>
              </div>
            ) : (
              <div key={attachment.id} className="mo-attachment-file">
                <span className="mo-mono mo-truncate" title={attachment.name}>{attachment.name}</span>
                <span className="mo-composer-file-meta">
                  {attachment.kind} · {formatBytes(attachment.bytes)}
                </span>
                <button
                  type="button"
                  className="mo-composer-file-remove"
                  aria-label={ui('dyn.8123d266bf', { v1: attachment.name })}
                  disabled={blocked}
                  onClick={() => remove(attachment.id)}
                >
                  ×
                </button>
              </div>
            )
          ))}
        </div>
      ) : null}

      {mentionOpen ? (
        <div
          className="mo-composer-popover mo-composer-mention"
          id={mentionListId}
          role="listbox"
          aria-label={ui('composer.mention.label')}
        >
          <div className="mo-composer-mention-head">
            <span>{ui('composer.mention.all')}</span>
            {atTruncated ? <span className="mo-composer-mention-cap">{ui('composer.mention.truncated')}</span> : null}
          </div>
          {atError !== '' ? (
            <div className="mo-composer-mention-note" role="alert">{atError}</div>
          ) : null}
          {atLoading ? (
            <div className="mo-composer-mention-note">{ui('composer.mention.searching')}</div>
          ) : null}
          {!atLoading && atError === '' && mentionRows.length === 0 ? (
            <div className="mo-composer-mention-note">
              {mention.query === '' ? ui('composer.mention.type') : ui('composer.mention.empty')}
            </div>
          ) : null}
          {mentionRows.map((row, index) => {
            const session = row.key.startsWith('session:');
            return (
              <button
                key={row.key}
                id={`${mentionListId}-${String(index)}`}
                type="button"
                role="option"
                data-mention-kind={session ? 'session' : 'path'}
                aria-selected={index === activeMention}
                className={`mo-composer-mention-item${index === activeMention ? ' is-active' : ''}`}
                onMouseDown={(event) => { event.preventDefault(); }}
                onMouseEnter={() => { setAtIndex(index); }}
                onClick={() => { chooseMention(row); }}
              >
                <span className={`mo-mention-glyph${session ? ' is-session' : ''}`} aria-hidden="true">
                  {session ? '◍' : row.key.startsWith('dir:') ? '▸' : '·'}
                </span>
                <span className="mo-mention-name">{row.label}</span>
                <span className="mo-mention-path mo-mono">{row.detail}</span>
              </button>
            );
          })}
        </div>
      ) : null}

      {slashOpen ? (
        <div
          className="mo-composer-popover mo-composer-slash"
          id="morrow-composer-slash-menu"
          role="listbox"
          aria-label={ui('composer.menu.commands')}
        >
          {slashMatches.map((row, index) => (
            <button
              key={row.name}
              id={`morrow-composer-slash-${row.name}`}
              type="button"
              role="option"
              aria-selected={index === activeIndex}
              className={`mo-composer-menu-item${index === activeIndex ? ' is-active' : ''}`}
              onMouseDown={(event) => { event.preventDefault(); }}
              onMouseEnter={() => { setSlashIndex(index); }}
              onClick={() => { chooseSlash(row); }}
            >
              <span className="mo-composer-menu-name mo-mono">{row.label}</span>
              <span className="mo-composer-menu-desc">{row.description}</span>
            </button>
          ))}
        </div>
      ) : null}

      {menuOpen ? (
        <div
          ref={commandMenu}
          className="mo-command-menu"
          role="listbox"
          aria-label={ui('composer.plus')}
        >
          <div className="mo-command-section" role="presentation">{ui('composer.menu.add')}</div>
          {canAttach ? (
            <button
              type="button"
              role="option"
              aria-selected={false}
              className="mo-command-item"
              onMouseDown={(event) => { event.preventDefault(); }}
              onClick={() => {
                setMenuOpen(false);
                fileInput.current?.click();
              }}
            >
              <span className="mo-command-icon"><PaperclipIcon /></span>
              <span className="mo-command-name">{ui('composer.menu.attach')}</span>
              <span className="mo-command-alias">file</span>
              <span className="mo-command-desc">{pickerHint}</span>
            </button>
          ) : null}
          <button
            type="button"
            role="option"
            aria-selected={plan}
            className={'mo-command-item' + (plan ? ' is-on' : '')}
            onMouseDown={(event) => { event.preventDefault(); }}
            onClick={openPlan}
          >
            <span className="mo-command-icon"><PlanIcon /></span>
            <span className="mo-command-name">{plan ? ui('morrow.composer.planOn') : ui('composer.menu.plan')}</span>
            <span className="mo-command-alias">plan</span>
            <span className="mo-command-desc">{ui('composer.menu.planHint')}</span>
          </button>

          <div className="mo-command-section" role="presentation">{ui('composer.menu.commands')}</div>
          {onSelectPermission !== undefined ? (
            <button
              type="button"
              role="option"
              aria-selected={false}
              className="mo-command-item"
              onMouseDown={(event) => { event.preventDefault(); }}
              onClick={() => {
                setMenuOpen(false);
                setPermissionOpen(true);
              }}
            >
              <span className="mo-command-icon"><ShieldIcon /></span>
              <span className="mo-command-name">{ui('morrow.composer.permission')}</span>
              <span className="mo-command-alias">permission</span>
              <span className="mo-command-desc">{permissionText}</span>
            </button>
          ) : null}
          {onLoadModels !== undefined && onSelectModel !== undefined ? (
            <button
              type="button"
              role="option"
              aria-selected={false}
              className="mo-command-item"
              onMouseDown={(event) => { event.preventDefault(); }}
              onClick={() => {
                setMenuOpen(false);
                setModelMenuSignal((value) => value + 1);
              }}
            >
              <span className="mo-command-icon"><ModelIcon /></span>
              <span className="mo-command-name">{ui('composer.menu.model')}</span>
              <span className="mo-command-alias">model</span>
              <span className="mo-command-desc">{model}</span>
            </button>
          ) : null}
          {commands.filter((row) => row.name === 'help').map((row) => (
            <button
              key={row.name}
              type="button"
              role="option"
              aria-selected={false}
              className="mo-command-item"
              onMouseDown={(event) => { event.preventDefault(); }}
              onClick={() => {
                setMenuOpen(false);
                chooseSlash(row);
              }}
            >
              <span className="mo-command-name mo-mono">{row.label}</span>
              <span className="mo-command-desc">{row.description}</span>
            </button>
          ))}
        </div>
      ) : null}

      <input
        ref={fileInput}
        type="file"
        multiple
        hidden
        onChange={(event: ChangeEvent<HTMLInputElement>) => {
          void pick(event);
        }}
      />

      <textarea
        className="composer-input"
        rows={1}
        value={draft}
        disabled={blocked}
        aria-label={inputLabel}
        placeholder={inputLabel}
        title={keyboardHint}
        ref={area}
        aria-autocomplete="list"
        aria-controls={mentionOpen ? mentionListId : slashOpen ? 'morrow-composer-slash-menu' : undefined}
        aria-expanded={mentionOpen || slashOpen}
        aria-activedescendant={
          mentionOpen
            ? `${mentionListId}-${String(activeMention)}`
            : slashOpen && activeCommand !== undefined
              ? `morrow-composer-slash-${activeCommand.name}`
              : undefined
        }
        onChange={(event) => {
          setSlashDismissed(false);
          setAtDismissed(false);
          setMenuOpen(false);
          changeDraft(event.target.value);
        }}
        onKeyDown={onInputKeyDown}
      />

      <div className="mo-composer-row">
        <div className="mo-composer-tools">
          <div className="mo-composer-plus-wrap" ref={plusWrap}>
            <button
              type="button"
              className="mo-composer-plus"
              aria-label={ui('composer.plus')}
              aria-haspopup="listbox"
              aria-expanded={menuOpen}
              title={ui('composer.plus')}
              disabled={blocked}
              onClick={() => { setMenuOpen((open) => !open); }}
            >
              <PlusIcon />
            </button>
          </div>
          {inboxApi !== undefined ? (
            <VoiceButton
              className="mo-composer-voice-wrap"
              disabled={blocked || disabled}
              onText={(text) => changeDraft(draft.trim() === '' ? text : `${draft.trimEnd()} ${text}`)}
            />
          ) : null}

          <div className="mo-composer-permission-wrap" ref={permissionWrap}>
            <button
              type="button"
              ref={permissionRef}
              className={['mo-composer-permission', permissionOpen ? 'is-open' : ''].filter(Boolean).join(' ')}
              data-testid="morrow-composer-permission"
              title={currentPreset === undefined ? permissionText : permissionDescription(currentPreset)}
              aria-label={ui('new.permission.aria', { v1: permissionText })}
              aria-haspopup="menu"
              aria-expanded={permissionOpen}
              disabled={disabled || permissionPending}
              onClick={() => { setPermissionOpen((open) => !open); }}
            >
              <ShieldIcon />
              <span className="mo-composer-permission-label">{permissionText}</span>
              <ChevronDown />
            </button>
            {permissionOpen ? (
              <div className="mo-permission-menu" role="menu" aria-label={ui('morrow.composer.permission')}>
                {permissionOptions.length === 0 || onSelectPermission === undefined ? (
                  <>
                    <span className="mo-permission-value">{permissionText}</span>
                    <p className="mo-permission-note">{ui('morrow.composer.permissionReadonly')}</p>
                  </>
                ) : (
                  <ul className="mo-permission-list">
                    {permissionOptions.map((preset) => {
                      const current = preset.value === permissionValue;
                      return (
                        <li key={preset.value} role="none">
                          <button
                            type="button"
                            role="menuitemradio"
                            aria-checked={current}
                            className={['mo-permission-option', current ? 'is-current' : ''].filter(Boolean).join(' ')}
                            data-mode={preset.value}
                            disabled={permissionPending}
                            title={permissionDescription(preset)}
                            onClick={() => { choosePermission(preset.value); }}
                          >
                            <span className="mo-permission-glyph" aria-hidden="true">
                              <PermissionGlyph value={preset.value} />
                            </span>
                            <span className="mo-permission-option-label">
                              {permissionLabel(preset.value, preset.name)}
                            </span>
                            {current ? (
                              <span className="mo-permission-check" aria-hidden="true">
                                <CheckIcon />
                              </span>
                            ) : null}
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </div>
            ) : null}
          </div>

          {riskPreset !== null ? (
            <div className="mo-risk-backdrop" role="presentation" onClick={closeRisk}>
              <div
                ref={riskRef}
                className="mo-risk-dialog"
                role="dialog"
                aria-modal="true"
                aria-labelledby={riskTitleId}
                onKeyDown={trapRiskFocus}
                onClick={(event) => { event.stopPropagation(); }}
              >
                <button
                  type="button"
                  className="mo-risk-close"
                  aria-label={ui('new.permission.risk.close')}
                  onClick={closeRisk}
                >
                  <CloseIcon />
                </button>
                <span className="mo-risk-title" id={riskTitleId}>{ui('new.permission.risk.title')}</span>
                <p className="mo-risk-description">{ui('new.permission.risk.description')}</p>
                <label className="mo-risk-ack">
                  <input
                    type="checkbox"
                    checked={riskAcknowledged}
                    onChange={(event) => { setRiskAcknowledged(event.target.checked); }}
                  />
                  <span>{ui('new.permission.risk.ack')}</span>
                </label>
                <div className="mo-risk-actions">
                  <button type="button" className="mo-risk-cancel" onClick={closeRisk}>
                    {ui('new.permission.risk.cancel')}
                  </button>
                  <button
                    type="button"
                    className="mo-risk-confirm"
                    disabled={!riskAcknowledged || permissionPending}
                    onClick={() => { void submitPermission(riskPreset, true); }}
                  >
                    {ui('new.permission.risk.enable')}
                  </button>
                </div>
              </div>
            </div>
          ) : null}

          {plan ? (
            <button
              type="button"
              className="mo-composer-plan-chip mo-composer-action"
              aria-pressed="true"
              title={ui('morrow.composer.planOn')}
              onClick={togglePlan}
            >
              <PlanIcon />
              {ui('morrow.composer.planOn')}
            </button>
          ) : null}
        </div>

        <div className="mo-composer-trailing">
          {onLoadModels !== undefined && onSelectModel !== undefined ? (
            <MorrowModelPicker
              model={model}
              effort={effort}
              effortSupported={effortSupported}
              onSelectEffort={onSelectEffort}
              disabled={disabled}
              onLoad={onLoadModels}
              onSelect={onSelectModel}
              openSignal={modelMenuSignal}
            />
          ) : (
            <span className="mo-composer-static-model">{model}</span>
          )}
          <button
            type={primaryStops ? 'button' : 'submit'}
            className={`mo-composer-primary${primaryStops ? ' is-stop' : ''}`}
            data-testid="morrow-composer-primary"
            aria-label={primaryLabel}
            title={primaryLabel}
            aria-busy={sending || stopping}
            disabled={primaryDisabled}
            onClick={primaryStops ? onPrimary : undefined}
          >
            {primaryStops
              ? <StopIcon />
              : sending
                ? <SpinnerIcon />
                : <SendIcon />}
          </button>
        </div>
      </div>

      {dragging ? (
        <div className="mo-composer-dropzone" aria-hidden>
          {ui('composer.drop')}
        </div>
      ) : null}

      {notice === '' ? null : (
        <p className="composer-notice mo-mono" role="status">
          {notice}
        </p>
      )}
      </form>

      {queueCount > 0 ? (
        <div className="mo-queue-dock" data-testid="morrow-composer-queue">
          <div className="mo-queue-panel">
            {queueCount > 1 ? (
              <button
                type="button"
                className="mo-queue-head"
                aria-controls={queueListId}
                aria-expanded={!queueCollapsed || editingQueue !== null}
                disabled={(durable ? inbox.busyId !== null || inbox.movingId !== null : queueBusy !== null) || editingQueue !== null}
                onClick={() => { setQueueCollapsed((collapsed) => !collapsed); }}
              >
                <span className="mo-queue-head-icon"><QueueIcon /></span>
                <span className="mo-queue-head-count">
                  {ui('composer.queueCount', { count: String(queueCount) })}
                </span>
                {queuePaused ? (
                  <span className="mo-queue-head-paused">{ui('已暂停投递')}</span>
                ) : null}
                <span className="mo-queue-head-chevron">
                  {queueCollapsed ? <ChevronUp /> : <ChevronDown />}
                </span>
              </button>
            ) : null}
            <ul
              id={queueListId}
              className="mo-queue-list"
              hidden={queueCount > 1 && (queueCollapsed && editingQueue === null)}
            >
              {(queueCount === 1 || !queueCollapsed || editingQueue !== null ? rows : []).map((item) => {
                const editing = editingQueue?.id === item.id;
                const busy = busyKey(item);
                const actionBusy = durable
                  ? inbox.busyId !== null || inbox.movingId !== null
                  : queueBusy !== null;
                return (
                  <li key={item.key} className={`mo-queue-row${busy ? ' is-busy' : ''}`}>
                    {queueCount === 1 && !editing ? (
                      <span className="mo-queue-lead"><QueueIcon /></span>
                    ) : null}
                    {editing ? (
                      <div className="mo-queue-editor">
                        <input
                          className="mo-queue-editor-input"
                          value={editingQueue?.text ?? ''}
                          aria-label={ui('composer.queueEdit')}
                          autoFocus
                          onChange={(event) => {
                            setEditingQueue({ id: item.id, text: event.target.value });
                          }}
                          onKeyDown={(event) => {
                            if (event.key === 'Enter') {
                              event.preventDefault();
                              saveQueued();
                            } else if (event.key === 'Escape') {
                              event.preventDefault();
                              setEditingQueue(null);
                            }
                          }}
                        />
                        <button
                          type="button"
                          className="mo-queue-action"
                          aria-label={ui('composer.queueSave')}
                          title={ui('composer.queueSave')}
                          disabled={(editingQueue?.text ?? '').trim() === '' || actionBusy}
                          onClick={saveQueued}
                        >
                          <CheckIcon />
                        </button>
                        <button
                          type="button"
                          className="mo-queue-action"
                          aria-label={ui('ui.2f752c005e')}
                          title={ui('ui.2f752c005e')}
                          onClick={() => { setEditingQueue(null); }}
                        >
                          <CloseIcon />
                        </button>
                      </div>
                    ) : (
                      <span className="mo-queue-preview" title={item.text}>{item.text}</span>
                    )}
                    {editing ? null : (
                      <div className="mo-queue-actions">
                        <button
                          type="button"
                          className="mo-queue-action"
                          aria-label={ui('composer.queueEdit')}
                          title={item.attachments.length > 0 ? ui('composer.queueEditUnsupported') : ui('composer.queueEdit')}
                          disabled={item.attachments.length > 0 || actionBusy}
                          onClick={() => { setEditingQueue({ id: item.id, text: item.text }); }}
                        >
                          <EditIcon />
                        </button>
                        <button
                          type="button"
                          className="mo-queue-action"
                          aria-label={ui('composer.queueRemove')}
                          title={ui('composer.queueRemove')}
                          disabled={actionBusy}
                          onClick={() => { removeQueued(item); }}
                        >
                          <TrashIcon />
                        </button>
                        <button
                          type="button"
                          className="mo-queue-action"
                          aria-label={ui('composer.queueSteer')}
                          title={
                            !running
                              ? ui('composer.queueSteerUnavailable')
                              : durable && item.queueKind !== 'nextTurn'
                                ? ui('composer.queueSteerUnavailable')
                                : item.attachments.length > 0
                                  ? ui('composer.queueSteerAttachment')
                                  : ui('composer.queueSteer')
                          }
                          disabled={
                            !running ||
                            (durable ? item.queueKind !== 'nextTurn' : onSteer === undefined) ||
                            actionBusy
                          }
                          onClick={() => { steerQueued(item); }}
                        >
                          {busy ? <SpinnerIcon /> : <SendNowIcon />}
                        </button>
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
            {queueErrorText !== '' ? (
              <p className="mo-queue-error" role="alert">
                {queueErrorText}
                {durable ? null : (
                  <button
                    type="button"
                    className="link-button"
                    onClick={() => { setQueueError(''); }}
                  >
                    {ui('ui.6c14bd7f6f')}
                  </button>
                )}
              </p>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}
