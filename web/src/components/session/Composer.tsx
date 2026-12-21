// Message composer. Enter sends, Shift+Enter is a newline.
//
// The card follows DSH's input bar: the draft grows with its text (up to 14
// lines), the toolbar sits under it, a round + opens the command menu, and one
// round primary button is Send or Stop depending on what the turn can do right
// now. The command menu and the slash palette are the same commands the hook
// already understands (`/plan`, `/help`); a pick is executed, never sent to the
// model as prose.
//
// While a turn is running the same Enter steers or queues that turn (§4.10),
// and an empty draft turns the primary button into Stop (§4.9). Two turns still
// cannot overlap on one session.
//
// Files: the picker, drop and paste all feed the same `addPicked` path;
// attachments.ts decides kinds and caps, and this file only renders the result.
// The decisions themselves live in state/composer/composerDraft.ts so the
// Morrow shell draws the same composer without a second copy of the send path.
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type {
  ChangeEvent,
  ClipboardEvent,
  DragEvent,
  KeyboardEvent,
  ReactNode,
} from 'react';
import type { OutgoingAttachment } from '../../api/core/client';
import {
  formatBytes,
  MAX_ATTACHMENT_BYTES,
  MAX_ATTACHMENTS,
  type DraftAttachment,
} from '../../state/composer/attachments';
import { onAskRequested, snippetFor } from '../../state/composer/ask';
import { isSubmitKey, useComposerDraft } from '../../state/composer/composerDraft';
import type { SlashCommand } from '../../state/composer/slash';
import { externalCommandDraft, externalSlashCommands, type ExternalSlashCommand } from '../../state/composer/slash';
import { pluginCatalog } from '../../api/workspace/workbenches';
import { t as ui } from '../../i18n';
import { VoiceButton } from './VoiceButton';
import { PluginPlanModeHint, PluginSlot, pluginRuntime } from '../../plugins/runtime';

export interface ComposerProps {
  /** True while the composer must not accept input (an approval is pending). */
  disabled: boolean;
  disabledReason?: string;
  /**
   * Resolves true when the message was accepted; the draft — text *and* files —
   * is cleared then, and only then.
   */
  onSend: (text: string, attachments: OutgoingAttachment[], plan: boolean) => Promise<boolean>;
  /** True while a turn is running: Enter steers it rather than sending. */
  running?: boolean;
  /** Resolves true when the text was appended to the running turn. */
  onSteer?: (text: string) => Promise<boolean>;
  /** Resolves true when the next message was accepted into the local queue. */
  onQueue?: (text: string, attachments: OutgoingAttachment[], plan: boolean) => Promise<boolean>;
  /** Ask the running turn to stop; absent hides the Stop action. */
  onStop?: () => Promise<boolean>;
  /**
   * Record a recognized slash command in the session log. The command still
   * applies locally; the callback only makes the act durable first, so a
   * rejected record leaves the draft and the plan flag untouched.
   */
  onCommand?: (command: SlashCommand) => Promise<boolean>;
  /**
   * Rendered in the right side of the toolbar. The app shell puts the live
   * model picker here; tests that do not care pass nothing and the row is
   * unchanged.
   */
  modelSlot?: ReactNode;
}

interface CommandRow {
  name: string;
  label: string;
  description: string;
  /** Present when the row comes from an installed plugin rather than the surface. */
  external?: ExternalSlashCommand;
}

function PlusIcon(): ReactNode {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <path d="M8 2.25v11.5M2.25 8h11.5" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
    </svg>
  );
}

function SendIcon(): ReactNode {
  return (
    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden focusable="false">
      <path
        d="M8.31.98c.36.07.67.22.95.45.23.18.47.43.72.68l4.73 4.73-1.42 1.41L9 3.96v11.08H7V3.96L2.71 8.25 1.29 6.83l4.73-4.73c.25-.25.49-.49.72-.68.24-.19.55-.39.95-.45.21-.03.42-.02.63.01Z"
        fill="currentColor"
      />
    </svg>
  );
}

function StopIcon(): ReactNode {
  return (
    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden focusable="false">
      <rect x="3" y="3" width="10" height="10" rx="3" fill="currentColor" />
    </svg>
  );
}

function SpinnerIcon(): ReactNode {
  return (
    <svg className="composer-spinner" viewBox="0 0 16 16" width="16" height="16" aria-hidden focusable="false">
      <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeOpacity="0.35" strokeWidth="2" />
      <path d="M8 2a6 6 0 0 1 6 6" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
    </svg>
  );
}

export function Composer({
  disabled,
  disabledReason,
  onSend,
  running = false,
  onSteer,
  onQueue,
  onStop,
  onCommand,
  modelSlot,
}: ComposerProps) {
  const pickerHint = ui('dyn.765a2fe3dc', {
    v1: formatBytes(MAX_ATTACHMENT_BYTES),
    v2: String(MAX_ATTACHMENTS),
  });
  const {
    draft,
    setDraft,
    changeDraft,
    attachments,
    remove,
    refusals,
    dismissRefusals,
    reading,
    addPicked,
    plan,
    togglePlan,
    notice,
    sending,
    stopping,
    steering,
    queueing,
    blocked,
    submit,
    stop,
  } = useComposerDraft({
    disabled,
    running,
    onSend,
    onSteer,
    onQueue,
    onStop,
    onCommand,
  });
  // 编辑器把选区交过来时要聚焦到这里，并把光标放到末尾：那段代码是问题前面的
  // 引用，光标必须落在它后面，否则用户一敲字就把引用切断了。
  const area = useRef<HTMLTextAreaElement | null>(null);
  const fileInput = useRef<HTMLInputElement | null>(null);
  const plusWrap = useRef<HTMLDivElement | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [slashDismissed, setSlashDismissed] = useState(false);
  const [slashIndex, setSlashIndex] = useState(0);
  const [dragging, setDragging] = useState(false);

  // 插件 plan-mode 扩展：计划开关每次变化都通知注册的 onChange 钩子。
  useEffect(() => {
    pluginRuntime.notifyPlanMode(plan);
  }, [plan]);

  useEffect(() => onAskRequested((ask) => {
    const snippet = snippetFor(ask);
    // 追加而不是替换：用户可能已经写了一半问题，选一段代码是要补材料，不是
    // 要清空重来。前一段末尾的空白先去掉，否则两条引用之间会有空行堆积。
    setDraft((previous) => (previous.trim() === '' ? snippet : `${previous.replace(/\s+$/, '')}\n\n${snippet}`));
    window.setTimeout(() => {
      const box = area.current;
      if (box === null) return;
      box.focus();
      box.setSelectionRange(box.value.length, box.value.length);
    }, 0);
  }), [setDraft]);

  // Auto-grow to the content, capped at 14 lines like DSH's composer
  // scrollport. The cap is computed from the live line-height rather than a
  // magic pixel height so the 13/14/16px font preferences all keep 14 lines.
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

  // Close the command menu on an outside pointer press or Escape. A menu that
  // stays open over the conversation after the reader clicked elsewhere is a
  // trap for the next click.
  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (event: PointerEvent): void => {
      const wrap = plusWrap.current;
      if (wrap !== null && event.target instanceof Node && wrap.contains(event.target)) return;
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
    if (blocked) setMenuOpen(false);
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
    { name: 'plan', label: '/plan', description: ui('composer.slash.plan') },
    { name: 'help', label: '/help', description: ui('composer.slash.help') },
    ...externalCommands.map((command) => ({
      name: command.name,
      label: `/${command.name}`,
      description: command.description,
      external: command,
    })),
  ];

  // A slash token is a single word starting at the very beginning. A message
  // like "/etc/hosts is missing" keeps its space, so it never becomes a menu.
  const slashToken =
    draft.startsWith('/') && !/\s/.test(draft) ? draft.slice(1).toLowerCase() : null;
  const slashMatches =
    slashToken === null
      ? []
      : commands.filter((row) => row.name.startsWith(slashToken));
  const slashOpen = slashToken !== null && !slashDismissed && !blocked && slashMatches.length > 0;
  const activeIndex = Math.min(slashIndex, Math.max(slashMatches.length - 1, 0));
  const activeCommand = slashMatches[activeIndex];

  useEffect(() => {
    setSlashIndex(0);
  }, [draft]);

  const chooseSlash = (row: CommandRow | undefined): void => {
    if (row === undefined) return;
    setSlashDismissed(true);
    if (row.external !== undefined) {
      setDraft(externalCommandDraft(row.external));
      return;
    }
    void submit(`/${row.name}`);
  };

  const onInputKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>): void => {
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
      void submit();
    }
  };

  const pick = async (event: ChangeEvent<HTMLInputElement>): Promise<void> => {
    const input = event.currentTarget;
    const picked = Array.from(input.files ?? []);
    // Clearing the input is what lets the same file be picked twice: a file
    // input only fires `change` when its value differs from the last one.
    input.value = '';
    await addPicked(picked);
  };

  const acceptsDrop = !blocked && !reading;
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
    // Files win over their filename text: pasting a screenshot should attach
    // the image, not type "image.png" into the draft.
    event.preventDefault();
    void addPicked(picked);
  };

  // 占位文字只说「这是什么」，快捷键全文进 title 与工具条小字：占位文字在
  // 窄输入框里会折行，折行的占位文字比没有占位文字更难读。前缀「给代理发
  // 消息」「引导正在运行的回合」被 SessionView.test.tsx 钉住，不能改。
  const placeholder = disabled
    ? (disabledReason ?? ui('dyn.4f5f7a9371'))
    : queueing
      ? ui('composer.queuePlaceholder')
      : steering
        ? ui('dyn.af60920d5e')
        : ui('dyn.7390ca76c6');
  const keyboardHint = queueing
    ? ui('composer.queueHint')
    : steering
      ? ui('dyn.c959c97b18')
      : ui('dyn.0e9125bbfb');

  const empty = draft.trim() === '';
  // One primary action, like DSH: an empty draft during a running turn means
  // "stop this turn"; a draft means send/queue/steer. A separate text Stop
  // button made the footer read like a settings row instead of an input bar.
  const primaryStops = running && empty && onStop !== undefined && !sending;
  const primaryLabel = primaryStops
    ? stopping
      ? ui('composer.stopping')
      : ui('composer.stop')
    : sending
      ? ui('composer.sending')
      : queueing
        ? ui('composer.queueAction')
        : steering
          ? ui('dyn.e3b92fe972')
          : ui('composer.send');
  const primaryDisabled = primaryStops
    ? stopping
    : blocked || reading || empty;
  const onPrimary = (): void => {
    if (primaryStops) {
      void stop();
      return;
    }
    if (primaryDisabled) return;
    void submit();
  };

  return (
    <form
      className={`composer${dragging ? ' is-dragging' : ''}`}
      data-testid="composer-form"
      onSubmit={(event) => {
        event.preventDefault();
        void submit();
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
      {refusals.length > 0 && (
        <div className="composer-strip composer-refusals" role="alert">
          <ul className="composer-strip">
            {refusals.map((refusal, index) => (
              // A refusal has no id of its own and two files may share a name,
              // so the index is the only stable part of the key here.
              <li key={`${refusal.name ?? 'selection'}-${String(index)}`}>{refusal.reason}</li>
            ))}
          </ul>
          <button
            type="button"
            className="link-button"
            onClick={dismissRefusals}
          >{ui('ui.6c14bd7f6f')}</button>
        </div>
      )}

      {attachments.length > 0 && (
        <ul className="composer-strip composer-attachments">
          {attachments.map((attachment: DraftAttachment) => (
            <li key={attachment.id} className="composer-attachment">
              <span className="mono composer-attachment-name" title={attachment.name}>
                {attachment.name}
              </span>{' '}
              <span className="muted">
                {attachment.kind} · {formatBytes(attachment.bytes)}
              </span>{' '}
              <button
                type="button"
                className="link-button"
                aria-label={ui('dyn.8123d266bf', { v1: attachment.name })}
                disabled={blocked}
                onClick={() => {
                  remove(attachment.id);
                }}
              >{ui('ui.2f752c005e')}</button>
            </li>
          ))}
        </ul>
      )}

      {slashOpen && (
        <div
          className="composer-popover composer-slash"
          id="composer-slash-menu"
          role="listbox"
          aria-label={ui('composer.menu.commands')}
        >
          {slashMatches.map((row, index) => (
            <button
              key={row.name}
              id={`composer-slash-${row.name}`}
              type="button"
              role="option"
              aria-selected={index === activeIndex}
              className={`composer-menu-item${index === activeIndex ? ' is-active' : ''}`}
              onMouseDown={(event) => { event.preventDefault(); }}
              onMouseEnter={() => { setSlashIndex(index); }}
              onClick={() => { chooseSlash(row); }}
            >
              <span className="composer-menu-name mono">{row.label}</span>
              <span className="composer-menu-desc">{row.description}</span>
            </button>
          ))}
        </div>
      )}

      <textarea
        className="composer-input"
        aria-label={placeholder}
        ref={area}
        value={draft}
        rows={1}
        placeholder={placeholder}
        title={keyboardHint}
        disabled={blocked}
        aria-autocomplete="list"
        aria-controls={slashOpen ? 'composer-slash-menu' : undefined}
        aria-expanded={slashOpen}
        aria-activedescendant={
          slashOpen && activeCommand !== undefined ? `composer-slash-${activeCommand.name}` : undefined
        }
        onChange={(event) => {
          setSlashDismissed(false);
          setMenuOpen(false);
          changeDraft(event.target.value);
        }}
        onKeyDown={onInputKeyDown}
      />
      {/* 工具条独占输入框下面一行：+ / 模式在左，模型与发送在右。窄屏时这一行
          自己换行（见 styles/chat/composer.css），输入框不参与挤压。 */}
      <div className="composer-toolbar">
        <div className="composer-toolbar-side composer-toolbar-left">
          <div className="composer-plus-wrap" ref={plusWrap}>
            <button
              type="button"
              className="composer-plus"
              aria-label={ui('composer.plus')}
              aria-haspopup="menu"
              aria-expanded={menuOpen}
              title={ui('composer.plus')}
              disabled={blocked}
              onClick={() => { setMenuOpen((open) => !open); }}
            >
              <PlusIcon />
            </button>
            {menuOpen && (
              <div className="composer-popover composer-menu" role="menu" aria-label={ui('composer.plus')}>
                <button
                  type="button"
                  role="menuitem"
                  className="composer-menu-item"
                  onMouseDown={(event) => { event.preventDefault(); }}
                  onClick={() => {
                    setMenuOpen(false);
                    fileInput.current?.click();
                  }}
                >
                  <span className="composer-menu-name">{ui('composer.menu.attach')}</span>
                  <span className="composer-menu-desc">{pickerHint}</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="composer-menu-item"
                  onMouseDown={(event) => { event.preventDefault(); }}
                  onClick={() => {
                    setMenuOpen(false);
                    togglePlan();
                  }}
                >
                  <span className="composer-menu-name">{ui('composer.menu.plan')}</span>
                  <span className="composer-menu-desc">
                    {plan ? ui('dyn.274a5d29aa') : ui('dyn.73ebb54e92')}
                  </span>
                </button>
                <div className="composer-menu-sep" role="separator" />
                <div className="composer-menu-label">{ui('composer.menu.commands')}</div>
                {commands.map((row) => (
                  <button
                    key={row.name}
                    type="button"
                    role="menuitem"
                    className="composer-menu-item"
                    onMouseDown={(event) => { event.preventDefault(); }}
                    onClick={() => {
                      setMenuOpen(false);
                      chooseSlash(row);
                    }}
                  >
                    <span className="composer-menu-name mono">{row.label}</span>
                    <span className="composer-menu-desc">{row.description}</span>
                  </button>
                ))}
              </div>
            )}
          </div>
          <input
            ref={fileInput}
            className="composer-attach-input"
            type="file"
            multiple
            accept="image/*,audio/*,video/*,.diff,.patch,.wav,.mp3,.m4a,.flac,.ogg,.mp4,.mov,.webm"
            aria-label={ui('ui.02dd86fac6')}
            title={pickerHint}
            tabIndex={-1}
            disabled={blocked || reading}
            onChange={(event) => {
              void pick(event);
            }}
          />
          <VoiceButton
            disabled={blocked || disabled}
            onText={(text) => changeDraft(draft.trim() === '' ? text : `${draft.trimEnd()} ${text}`)}
          />
          <button
            type="button"
            className="composer-plan"
            aria-pressed={plan}
            title={ui('ui.067ff24200')}
            disabled={blocked || steering}
            onClick={togglePlan}
          >
            {plan ? ui('dyn.274a5d29aa') : ui('dyn.73ebb54e92')}
          </button>
          <PluginPlanModeHint active={plan} />
          <span className={`composer-hint${notice === '' ? '' : ' is-notice'}`} role="status">
            {notice === '' ? (empty ? keyboardHint : '') : notice}
          </span>
          <PluginSlot
            name="composer.left"
            props={{
              draft,
              insertText: (text: string) => {
                changeDraft(draft.trim() === '' ? text : `${draft.trimEnd()} ${text}`);
              },
            }}
          />
        </div>
        <div className="composer-toolbar-side composer-toolbar-right">
          <PluginSlot
            name="composer.right"
            props={{
              draft,
              insertText: (text: string) => {
                changeDraft(draft.trim() === '' ? text : `${draft.trimEnd()} ${text}`);
              },
            }}
          />
          <PluginSlot
            name="conversation.input.model.options"
            props={{ draft, context: 'session' }}
          />
          {modelSlot}
          <button
            type={primaryStops ? 'button' : 'submit'}
            className={`composer-primary${primaryStops ? ' is-stop' : ''}`}
            data-testid="composer-primary"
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
      <PluginSlot name="composer.overlay" props={{ draft }} />
      {dragging && (
        <div className="composer-dropzone" aria-hidden>
          {ui('composer.drop')}
        </div>
      )}
    </form>
  );
}
