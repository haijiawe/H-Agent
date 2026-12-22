// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 对话流（Wave 3）：用户气泡、assistant 正文、思考行、工具组、计划条。
// 结构取自 Morrow 的 features/chat.tsx，但去掉了 useAppStore、消息发送与模型选择；
// 这里只把 MorrowMessage 画出来，滚动与贴底由本文件的容器负责。
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type { JSX } from 'react';
import { parseBlocksCached } from '../../markdown/parse';
import { inline } from '../shared/inline';
import type { InlineFileTarget } from '../shared/inline';
import type { ExecItem, MorrowAttachment, MorrowMessage, MorrowShellModel } from '../shared/types';
import type { TurnChangeTurn } from '../../state/transcript/turnChanges';
import { captureToken } from '../../api/core/client';
import { createSessionImageLoader } from '../../state/media/imageLoader';
import type { SessionImageLoader } from '../../state/media/imageLoader';
import { t as ui } from '../../i18n';
import { preferencesStore } from '../../state/preferences/preferences';
import type { ProcessDetail } from '../../state/preferences/preferences';
import { PluginUserText } from '../../plugins/PluginUserText';

export interface MorrowConversationProps {
  model: MorrowShellModel;
  /** 空态文案；没有会话时说的是真话，不是营销词。 */
  emptyHint?: string;
  /** 文件引用点击：路径是工作区相对路径，行号从 `path:12` 改写而来。 */
  onOpenFile?: (target: InlineFileTarget) => void;
  /** 轮次改动点击：打开文件工作台的「本轮改动」视图。 */
  onOpenChanges?: (turn: number) => void;
  /** 每一轮写过的文件；宿主从会话日志折出来，没有时留空。 */
  turnChanges?: readonly TurnChangeTurn[];
  /** Host only: persist a like/dislike on one assistant message. */
  onFeedback?: (targetSeq: number, rating: 'like' | 'dislike') => Promise<boolean>;
  /** Host only: copy the log through a completed turn into a child session. */
  onBranch?: (atSeq: number) => Promise<boolean>;
}

function StatusDot({ status }: { status: ExecItem['status'] }): JSX.Element {
  return <span className={'mo-exec-dot is-' + status} aria-hidden="true" />;
}

/** A tool body can be a string or a JSON value; both are shown as written. */
function toolBody(value: unknown): string {
  if (typeof value === 'string') return value;
  if (value === null || value === undefined) return '';
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

function ToolDetail({ item }: { item: ExecItem }): JSX.Element {
  const args = item.args === undefined ? '' : toolBody(item.args).trim();
  const output = item.output === undefined ? '' : item.output.trim();
  return (
    <div className="mo-exec-detail">
      {item.errorCode === undefined ? null : (
        <p className="mo-exec-error-code mo-mono">{item.errorCode}</p>
      )}
      {args === '' ? null : (
        <div className="mo-exec-section">
          <span className="mo-exec-section-label">{ui('morrow.chat.toolArgs')}</span>
          <pre className="mo-exec-pre">{args}</pre>
        </div>
      )}
      {output === '' ? null : (
        <div className="mo-exec-section">
          <span className="mo-exec-section-label">{ui('morrow.chat.toolResult')}</span>
          <pre className="mo-exec-pre">{output}</pre>
        </div>
      )}
      {args === '' && output === '' && item.errorCode === undefined ? (
        <p className="mo-exec-empty">{ui('morrow.chat.toolNoDetail')}</p>
      ) : null}
    </div>
  );
}

function ExecGroup({
  message,
  openByDefault,
}: {
  message: Extract<MorrowMessage, { kind: 'exec' }>;
  openByDefault: boolean;
}): JSX.Element {
  const [open, setOpen] = useState(openByDefault);
  const [openItem, setOpenItem] = useState<string | null>(null);
  useEffect(() => {
    setOpen(openByDefault);
  }, [openByDefault]);
  const count = message.items.length;
  return (
    <section className="mo-exec">
      <button
        type="button"
        className="mo-exec-head"
        aria-expanded={open}
        onClick={() => {
          setOpen((was) => !was);
        }}
      >
        <StatusDot status={message.status} />
        <span className="mo-exec-title mo-truncate">{message.title}</span>
        <span className="mo-exec-count mo-mono">{count}</span>
        <span className="mo-exec-chevron" aria-hidden="true">{open ? '−' : '+'}</span>
      </button>
      {open ? (
        <ul className="mo-exec-items">
          {message.items.map((item) => {
            const expanded = openItem === item.id;
            const hasDetail = item.args !== undefined || item.output !== undefined || item.errorCode !== undefined;
            return (
              <li key={item.id} className={'mo-exec-item' + (expanded ? ' is-open' : '')}>
                <button
                  type="button"
                  className="mo-exec-item-head"
                  aria-expanded={expanded}
                  disabled={!hasDetail}
                  onClick={() => { setOpenItem(expanded ? null : item.id); }}
                >
                  <StatusDot status={item.status} />
                  <span className="mo-mono mo-exec-item-name mo-truncate">{item.label}</span>
                  {item.durationMs === undefined ? null : (
                    <span className="mo-exec-item-time mo-mono">{`${String(Math.max(1, Math.round(item.durationMs)))} ms`}</span>
                  )}
                  {hasDetail ? <span className="mo-exec-item-chevron" aria-hidden="true">{expanded ? '−' : '+'}</span> : null}
                </button>
                {expanded ? <ToolDetail item={item} /> : null}
              </li>
            );
          })}
        </ul>
      ) : null}
    </section>
  );
}

/**
 * The images and files the user attached, as the log recorded them.
 *
 * A gallery without a loader would advertise thumbnails it cannot draw; when
 * the host has no session id (a fixture) only names are shown. Clicking an
 * image opens a same-page lightbox; the object URL is already scoped to this
 * mounted session, so no token ever reaches an `<img src>`.
 */
function AttachmentGallery({
  attachments,
  loader,
  onFile,
}: {
  attachments: readonly MorrowAttachment[];
  loader: SessionImageLoader | null;
  onFile?: (target: InlineFileTarget) => void;
}): JSX.Element {
  const [urls, setUrls] = useState<Readonly<Record<string, string>>>({});
  const [failed, setFailed] = useState<Readonly<Record<string, boolean>>>({});
  const [lightbox, setLightbox] = useState<{ url: string; name: string } | null>(null);

  useEffect(() => {
    if (loader === null) return undefined;
    let live = true;
    for (const attachment of attachments) {
      if (attachment.kind !== 'image' || attachment.id === undefined) continue;
      const id = attachment.id;
      loader.load({ id, mimeType: attachment.mediaType ?? 'image/png' }).then(
        (url) => {
          if (live) setUrls((current) => ({ ...current, [id]: url }));
        },
        () => {
          if (live) setFailed((current) => ({ ...current, [id]: true }));
        },
      );
    }
    return () => { live = false; };
  }, [attachments, loader]);

  useEffect(() => {
    if (lightbox === null) return undefined;
    const onKey = (event: globalThis.KeyboardEvent): void => {
      if (event.key === 'Escape') setLightbox(null);
    };
    document.addEventListener('keydown', onKey);
    return () => { document.removeEventListener('keydown', onKey); };
  }, [lightbox]);

  if (attachments.length === 0) return <></>;
  return (
    <>
      <div className="mo-attachment-gallery" aria-label={ui('morrow.chat.attachments')}>
        {attachments.map((attachment, index) => {
          const name = attachment.name ?? attachment.path ?? attachment.kind;
          const key = attachment.id ?? `${attachment.kind}-${String(index)}`;
          if (attachment.kind === 'image') {
            const url = attachment.id === undefined ? undefined : urls[attachment.id];
            return (
              <button
                key={key}
                type="button"
                className="mo-gallery-image"
                aria-label={ui('morrow.chat.openImage', { v1: name })}
                disabled={url === undefined}
                onClick={() => { if (url !== undefined) setLightbox({ url, name }); }}
              >
                {url === undefined ? (
                  <span className="mo-gallery-placeholder" data-failed={failed[attachment.id ?? ''] === true ? 'true' : undefined}>
                    {failed[attachment.id ?? ''] === true ? ui('morrow.chat.imageFailed') : ui('morrow.chat.imageLoading')}
                  </span>
                ) : (
                  <img src={url} alt={name} loading="lazy" />
                )}
              </button>
            );
          }
          const openable = attachment.path !== undefined && onFile !== undefined;
          return (
            <button
              key={key}
              type="button"
              className="mo-gallery-file"
              disabled={!openable}
              title={attachment.path ?? name}
              onClick={() => { if (openable && attachment.path !== undefined) onFile({ path: attachment.path }); }}
            >
              <span className="mo-gallery-file-kind mo-mono">{attachment.kind}</span>
              <span className="mo-gallery-file-name mo-truncate">{name}</span>
              <span className="mo-gallery-file-size mo-mono">{attachment.bytes} B</span>
            </button>
          );
        })}
      </div>
      {lightbox === null ? null : (
        <div
          className="mo-lightbox"
          role="dialog"
          aria-modal="true"
          aria-label={lightbox.name}
          onClick={() => { setLightbox(null); }}
        >
          <img src={lightbox.url} alt={lightbox.name} />
          <button type="button" className="mo-lightbox-close" aria-label={ui('ui.6c14bd7f6f')}>
            ×
          </button>
        </div>
      )}
    </>
  );
}

/**
 * Browser copy with a fallback for pages served over a non-secure origin. A
 * false answer is the caller's cue to show a failure, not to pretend the copy
 * happened.
 */
async function copyText(text: string): Promise<boolean> {
  if (navigator.clipboard !== undefined && navigator.clipboard.writeText !== undefined) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to the selection path.
    }
  }
  try {
    const area = document.createElement('textarea');
    area.value = text;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.opacity = '0';
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(area);
    return ok;
  } catch {
    return false;
  }
}

function CopyIcon(): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <rect x="5.25" y="5.25" width="8.25" height="8.25" rx="1.4" fill="none" stroke="currentColor" strokeWidth="1.2" />
      <path d="M10.75 5.25V3.8a1.3 1.3 0 0 0-1.3-1.3H3.8a1.3 1.3 0 0 0-1.3 1.3v5.65a1.3 1.3 0 0 0 1.3 1.3h1.45" fill="none" stroke="currentColor" strokeWidth="1.2" />
    </svg>
  );
}

function ThumbIcon({ down }: { down: boolean }): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false" style={down ? { transform: 'rotate(180deg)' } : undefined}>
      <path d="M5.1 7.2 7.2 2.5c.25-.55.8-.9 1.4-.9h.35c.9 0 1.6.75 1.55 1.65l-.12 2.55h2.7c.95 0 1.65.9 1.45 1.8l-.85 4.2c-.15.75-.8 1.3-1.6 1.3H5.1M5.1 7.2v5.9H2.3V7.2h2.8Z" fill="none" stroke="currentColor" strokeWidth="1.15" strokeLinejoin="round" />
    </svg>
  );
}

function MessageActions({
  text,
  targetSeq,
  onFeedback,
}: {
  text: string;
  targetSeq?: number;
  onFeedback?: (targetSeq: number, rating: 'like' | 'dislike') => Promise<boolean>;
}): JSX.Element {
  const [copied, setCopied] = useState(false);
  const [rating, setRating] = useState<'like' | 'dislike' | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);

  const copy = async (): Promise<void> => {
    const ok = await copyText(text);
    setCopied(ok);
    window.setTimeout(() => { setCopied(false); }, 1600);
  };

  const rate = async (nextRating: 'like' | 'dislike'): Promise<void> => {
    if (onFeedback === undefined || targetSeq === undefined || busy) return;
    setBusy(true);
    setFailed(false);
    const ok = await onFeedback(targetSeq, nextRating);
    setBusy(false);
    if (ok) setRating((current) => (current === nextRating ? null : nextRating));
    else setFailed(true);
  };

  return (
    <div className="mo-message-actions">
      <button type="button" className="mo-message-action" aria-label={ui('morrow.chat.copy')} title={copied ? ui('morrow.chat.copied') : ui('morrow.chat.copy')} onClick={() => { void copy(); }}>
        <CopyIcon />
      </button>
      {onFeedback === undefined || targetSeq === undefined ? null : (
        <>
          <button
            type="button"
            className={'mo-message-action' + (rating === 'like' ? ' is-on' : '')}
            aria-label={ui('morrow.chat.like')}
            aria-pressed={rating === 'like'}
            disabled={busy}
            onClick={() => { void rate('like'); }}
          >
            <ThumbIcon down={false} />
          </button>
          <button
            type="button"
            className={'mo-message-action' + (rating === 'dislike' ? ' is-on' : '')}
            aria-label={ui('morrow.chat.dislike')}
            aria-pressed={rating === 'dislike'}
            disabled={busy}
            onClick={() => { void rate('dislike'); }}
          >
            <ThumbIcon down />
          </button>
        </>
      )}
      {failed ? <span className="mo-message-action-error">{ui('morrow.chat.feedbackFailed')}</span> : null}
    </div>
  );
}
function TurnBranch({
  atSeq,
  onBranch,
}: {
  atSeq: number;
  onBranch: (atSeq: number) => Promise<boolean>;
}): JSX.Element {
  const [busy, setBusy] = useState(false);
  return (
    <button
      type="button"
      className="mo-turn-branch"
      disabled={busy}
      title={ui('morrow.chat.branchHint')}
      onClick={() => {
        if (busy) return;
        setBusy(true);
        void onBranch(atSeq).finally(() => { setBusy(false); });
      }}
    >
      {busy ? ui('morrow.chat.branching') : ui('morrow.chat.branch')}
    </button>
  );
}

function AssistantBody({
  text,
  streaming,
  onFile,
}: {
  text: string;
  streaming: boolean;
  onFile?: (target: InlineFileTarget) => void;
}): JSX.Element {
  const blocks = parseBlocksCached(text);
  return (
    <div className="mo-assistant-body">
      {blocks.map((block, index) => {
        const key = 'b' + String(index);
        switch (block.kind) {
          case 'heading': {
            const Tag = ('h' + String(Math.min(block.level, 4))) as 'h1' | 'h2' | 'h3' | 'h4';
            return <Tag key={key} className="mo-md-heading">{inline(block.text, key, onFile)}</Tag>;
          }
          case 'code':
            return (
              <pre key={key} className="mo-md-code">
                <code>{block.code}</code>
              </pre>
            );
          case 'list': {
            const Tag = block.ordered ? 'ol' : 'ul';
            return (
              <Tag key={key} className="mo-md-list">
                {block.items.map((item, itemIndex) => (
                  <li key={key + '-' + String(itemIndex)}>{inline(item, key + String(itemIndex), onFile)}</li>
                ))}
              </Tag>
            );
          }
          case 'quote':
            return <blockquote key={key} className="mo-md-quote">{inline(block.text, key, onFile)}</blockquote>;
          case 'rule':
            return <hr key={key} className="mo-md-rule" />;
          default:
            return <p key={key}>{inline(block.text, key, onFile)}</p>;
        }
      })}
      {streaming ? <span className="mo-caret" aria-hidden="true" /> : null}
    </div>
  );
}

/**
 * 思考行：默认折叠成一行「思考了 N 秒」，展开可见内容。
 * 搬自 Morrow 的 features/chat.tsx::ThinkingBlock（第 346-400 行），去掉它的
 * 流式计时器与实时秒数——本模型里没有 startedAt，只有 done 与文本。
 */
function ThinkingRow({
  message,
  openByDefault,
}: {
  message: Extract<MorrowMessage, { kind: 'thinking' }>;
  openByDefault: boolean;
}): JSX.Element | null {
  const [open, setOpen] = useState(openByDefault);
  useEffect(() => {
    setOpen(openByDefault);
  }, [openByDefault]);
  if (message.text.trim() === '' && message.done) return null;
  return (
    <article className="mo-msg mo-msg-thinking">
      <div className="mo-thinking">
        <button
          type="button"
          className="mo-thinking-head"
          aria-expanded={open}
          onClick={() => {
            setOpen((was) => !was);
          }}
        >
          <span className="mo-thinking-rail" aria-hidden="true" />
          <span className="mo-thinking-label">{message.done ? ui('morrow.chat.thinking') : ui('morrow.chat.thinkingActive')}</span>
          {message.done ? null : <span className="mo-thinking-pulse" aria-hidden="true" />}
          <span className="mo-thinking-chevron" aria-hidden="true">
            {open ? '−' : '+'}
          </span>
        </button>
        {open ? <div className="mo-thinking-body">{message.text.trim() === '' ? ui('morrow.chat.thinkingActive') : message.text}</div> : null}
      </div>
    </article>
  );
}

function Message({
  message,
  process,
  onFile,
  onChanges,
  onFeedback,
  onBranch,
  change,
  loader,
}: {
  message: MorrowMessage;
  process: ProcessDetail;
  onFile?: (target: InlineFileTarget) => void;
  onChanges?: (turn: number) => void;
  onFeedback?: (targetSeq: number, rating: 'like' | 'dislike') => Promise<boolean>;
  onBranch?: (atSeq: number) => Promise<boolean>;
  change?: TurnChangeTurn;
  loader: SessionImageLoader | null;
}): JSX.Element {
  switch (message.kind) {
    case 'user':
      return (
        <article className="mo-msg mo-msg-user">
          <PluginUserText className="mo-user-bubble" text={message.text} />
          {message.attachments === undefined || message.attachments.length === 0 ? null : (
            <AttachmentGallery
              attachments={message.attachments}
              loader={loader}
              {...(onFile === undefined ? {} : { onFile })}
            />
          )}
        </article>
      );
    case 'assistant':
      return (
        <article className="mo-msg mo-msg-assistant">
          <header className="mo-assistant-head">
            <span className="mo-assistant-avatar" aria-hidden="true">H</span>
            <span className="mo-assistant-name">{ui('app.title')}</span>
            <span className="mo-assistant-tag">
              {message.streaming === true ? ui('morrow.chat.replying') : ui('morrow.chat.reply')}
            </span>
          </header>
          <div className="mo-assistant-bubble">
            <AssistantBody text={message.text} streaming={message.streaming === true} onFile={onFile} />
            {message.streaming === true ? null : (
              <MessageActions
                text={message.text}
                {...(message.seq === undefined ? {} : { targetSeq: message.seq })}
                {...(onFeedback === undefined ? {} : { onFeedback })}
              />
            )}
          </div>
        </article>
      );
    case 'thinking':
      return <ThinkingRow message={message} openByDefault={process === 'verbose'} />;
    case 'exec':
      return (
        <article className="mo-msg mo-msg-exec">
          <ExecGroup message={message} openByDefault={process === 'verbose'} />
        </article>
      );
    case 'plan':
      return (
        <article className="mo-msg mo-msg-plan">
          <span className="mo-plan-inline">
            {ui('morrow.chat.plan', { v1: String(message.done), v2: String(message.total) })}
          </span>
        </article>
      );
    case 'error':
      // 错误是日志里的一行，不是横幅：它在时间线上的位置就是它发生的位置。
      return (
        <article className="mo-msg mo-msg-error">
          <span className="mo-error-mark" aria-hidden="true" />
          <p className="mo-error-text">{message.message}</p>
          {message.retryable === true ? <span className="mo-error-hint mo-mono">{ui('morrow.chat.retryable')}</span> : null}
        </article>
      );
    case 'turn':
      // 轮次分隔：一条细线加一个序号，Morrow 的对话流按轮分段。日志里这一轮
      // 写过文件时，把 +N −M 贴在分隔线上；它就是「点开本轮改动」的入口。
      return (
        <article className="mo-msg mo-msg-turn" aria-label={ui('morrow.chat.turn', { v1: String(message.turn) })}>
          <span className="mo-turn-rule" aria-hidden="true" />
          <span className="mo-turn-label mo-mono">{ui('morrow.chat.turn', { v1: String(message.turn) })}</span>
          {change === undefined || onChanges === undefined ? null : (
            <button
              type="button"
              className="mo-turn-changes"
              title={ui('morrow.chat.changesAction')}
              aria-label={ui('morrow.chat.turnChangesAria', {
                v1: String(change.turn),
                v2: String(change.files.length),
                v3: String(change.added),
                v4: String(change.removed),
              })}
              onClick={() => {
                onChanges(change.turn);
              }}
            >
              <span className="mo-turn-added mo-mono">+{String(change.added)}</span>
              <span className="mo-turn-removed mo-mono">−{String(change.removed)}</span>
            </button>
          )}
          {message.endSeq === undefined || onBranch === undefined ? null : (
            <TurnBranch atSeq={message.endSeq} onBranch={onBranch} />
          )}
          <span className="mo-turn-rule" aria-hidden="true" />
        </article>
      );
  }
}

/**
 * 设置页的过程可见性三档，在 Morrow 宿主的独立渲染器里也必须生效：
 * - brief：只留对话正文与错误；工具、思考、轮次分隔都收起。
 * - standard：工具卡与思考行保留，但默认折成一行；轮次分隔可见。
 * - verbose：思考与工具组默认展开。
 */
function visibleMessages(messages: MorrowMessage[], process: ProcessDetail): MorrowMessage[] {
  if (process !== 'brief') return messages;
  return messages.filter((message) => message.kind === 'user' || message.kind === 'assistant' || message.kind === 'error');
}

/**
 * 自动贴底，但只在读者本来就在底部时。
 *
 * 用户向上滚动之后不再抢滚动条：把他拽回底部，等于让他没法读上面的内容。
 * 判据是「离底距离小于一屏的 10% 或 48px」，与 H 现有 chatScroll 同义。
 */
export function MorrowConversation({
  model,
  emptyHint,
  onOpenFile,
  onOpenChanges,
  onFeedback,
  onBranch,
  turnChanges = [],
}: MorrowConversationProps): JSX.Element {
  const scroller = useRef<HTMLDivElement | null>(null);
  const stick = useRef(true);
  const preferences = useSyncExternalStore(
    preferencesStore().subscribe,
    preferencesStore().getSnapshot,
    preferencesStore().getSnapshot,
  );
  const messages = visibleMessages(model.messages, preferences.process);
  const loader = useMemo(() => {
    if (model.sessionId === undefined || model.sessionId === '') return null;
    return createSessionImageLoader({ sessionId: model.sessionId, token: captureToken() });
  }, [model.sessionId]);
  useEffect(() => () => { loader?.dispose(); }, [loader]);
  const changeByTurn = useMemo(
    () => new Map(turnChanges.map((change) => [change.turn, change])),
    [turnChanges],
  );

  useEffect(() => {
    const box = scroller.current;
    if (box === null || !stick.current) return;
    box.scrollTop = box.scrollHeight;
  }, [model.messages, model.title, preferences.process]);

  return (
    <div
      className="app-scroll"
      ref={scroller}
      onScroll={(event) => {
        const box = event.currentTarget;
        const distance = box.scrollHeight - box.scrollTop - box.clientHeight;
        stick.current = distance < Math.max(48, box.clientHeight * 0.1);
      }}
    >
      <div className="mo-column">
        {model.messages.length === 0 ? (
          <div className="mo-empty">
            <p className="mo-empty-title">{ui('morrow.chat.emptyTitle')}</p>
            <p className="mo-empty-hint">{emptyHint ?? ui('morrow.chat.emptyHint')}</p>
          </div>
        ) : (
          messages.map((message) => {
            const change = message.kind === 'turn' ? changeByTurn.get(message.turn) : undefined;
            return (
              <Message
                key={message.id}
                message={message}
                process={preferences.process}
                loader={loader}
                {...(onOpenFile === undefined ? {} : { onFile: onOpenFile })}
                {...(onOpenChanges === undefined ? {} : { onChanges: onOpenChanges })}
                {...(onFeedback === undefined ? {} : { onFeedback })}
                {...(onBranch === undefined ? {} : { onBranch })}
                {...(change === undefined ? {} : { change })}
              />
            );
          })
        )}
      </div>
    </div>
  );
}