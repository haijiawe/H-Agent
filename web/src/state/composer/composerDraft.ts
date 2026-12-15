// The composer's decisions, without a DOM.
//
// Two surfaces draw a composer — the H one (components/Composer.tsx) and the
// Morrow shell (morrow/MorrowComposer.tsx) — and the send path must not exist
// twice. The rules that live here are the ones a second copy would get wrong:
//
//   * a slash command is decided before attachments are looked at, because a
//     command has no "attached files" and a file that follows one would be
//     dropped without a word;
//   * a steer has no attachments on the wire, so it refuses one instead of
//     silently carrying it away;
//   * the draft — text *and* files — is cleared on acceptance only.
//
// Nothing in this file touches the DOM: the picker, the caret and every ref to
// an element belong to the component that renders them. addPicked() takes the
// files a picker produced, never the picker itself.
import { useCallback, useRef, useState } from 'react';
import type { Dispatch, SetStateAction } from 'react';
import type { OutgoingAttachment } from '../../api/core/client';
import {
  addFiles,
  removeAttachment,
  toAttachments,
  type AttachmentRefusal,
  type DraftAttachment,
  type PickableFile,
} from './attachments';
import { runSlash, type SlashCommand } from './slash';
import { t as ui } from '../../i18n';

/** What a composer surface hands to the hook. */
export interface ComposerDraftOptions {
  /** True while the composer must not accept input (an approval is pending). */
  disabled?: boolean;
  /** True while a turn is running: Enter steers it rather than sending. */
  running?: boolean;
  /**
   * Resolves true when the message was accepted; the draft — text *and* files —
   * is cleared then, and only then.
   */
  onSend: (text: string, attachments: OutgoingAttachment[], plan: boolean) => Promise<boolean>;
  /** Resolves true when the text was appended to the running turn. */
  onSteer?: (text: string) => Promise<boolean>;
  /**
   * Resolves true when the message was accepted into the local queue. It is sent
   * after the current turn ends; attachments and the plan flag travel with it.
   */
  onQueue?: (text: string, attachments: OutgoingAttachment[], plan: boolean) => Promise<boolean>;
  /** Ask the running turn to stop; absent hides the Stop button. */
  onStop?: () => Promise<boolean>;
  /**
   * Record a recognized slash command in the session log. The command still
   * applies locally; the callback only makes the act durable first, so a
   * rejected record leaves the draft and the plan flag untouched.
   */
  onCommand?: (command: SlashCommand) => Promise<boolean>;
  /**
   * Controlled draft. A surface that already owns the text (the Morrow shell
   * does — MorrowShell.tsx keeps it) passes it here instead of letting the hook
   * hold it; the hook then reports every change through onValueChange.
   */
  value?: string;
  onValueChange?: (next: string) => void;
}

/** The state and the verbs a composer surface renders. */
export interface ComposerDraft {
  draft: string;
  setDraft: Dispatch<SetStateAction<string>>;
  /** What a textarea's change handler does: take the text, drop the last notice. */
  changeDraft: (next: string) => void;
  attachments: readonly DraftAttachment[];
  /** Drop one attachment by id; the others stay. */
  remove: (id: string) => void;
  refusals: readonly AttachmentRefusal[];
  dismissRefusals: () => void;
  /** True while a pick is being read: the picker is unusable meanwhile. */
  reading: boolean;
  /** Hand the files a picker produced to the attachment rules. */
  addPicked: (files: readonly PickableFile[]) => Promise<void>;
  plan: boolean;
  togglePlan: () => void;
  notice: string;
  sending: boolean;
  stopping: boolean;
  /** True while Enter steers the running turn rather than opening the next one. */
  steering: boolean;
  /** True while Enter queues the next message instead of steering this turn. */
  queueing: boolean;
  /** True while the input must refuse both typing and sending. */
  blocked: boolean;
  /**
   * Submit the current draft, or an explicit text (a command picked from a menu).
   * `accelerated` is DSH's exact Ctrl/Cmd+Enter chord: while a turn is running
   * it chooses steer even when plain Enter is configured to queue.
   */
  submit: (text?: string, gesture?: 'enter' | 'accelerated') => Promise<void>;
  stop: () => Promise<void>;
}

/**
 * The key decision both surfaces share: a plain Enter submits, Shift+Enter is
 * left to the browser as a newline, and an IME composition never submits — a
 * Chinese or Japanese candidate list would otherwise fire the message on the
 * keystroke that only confirmed the composition.
 */
export interface SubmitKeyEvent {
  key: string;
  shiftKey: boolean;
  /** A held key repeats keydown; one held Enter must not fire a burst of turns. */
  repeat?: boolean;
  nativeEvent: { isComposing: boolean; keyCode?: number };
}

export function isSubmitKey(event: SubmitKeyEvent): boolean {
  // keyCode 229 is the legacy IME sentinel Safari still emits after a
  // compositionend; isComposing alone misses it on that path.
  if (event.nativeEvent.keyCode === 229) return false;
  return event.key === 'Enter' && !event.shiftKey && event.repeat !== true && !event.nativeEvent.isComposing;
}

export function useComposerDraft(options: ComposerDraftOptions): ComposerDraft {
  const { disabled = false, running = false, onSend, onSteer, onQueue, onStop, onCommand } = options;
  // One narrowing for both the value and the decision: a surface is controlled
  // exactly when it passed a draft in, never half-controlled.
  const externalDraft = options.value;

  const [internalDraft, setInternalDraft] = useState('');
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [attachments, setAttachments] = useState<DraftAttachment[]>([]);
  const [refusals, setRefusals] = useState<AttachmentRefusal[]>([]);
  // 计划模式不是会话状态，只是这条消息的意图：打开时本条消息带 plan:true，
  // 代理这一回合只能看、不能写。它不写进任何地方，所以刷新页面就回到关闭——
  // 一个悄悄留在打开位置的「只读」开关，会让下一条消息莫名其妙地不能改文件。
  const [plan, setPlan] = useState(false);
  // 一条斜杠命令的回话（切换结果、命令列表、没有这个命令）。它只是本地的
  // 提示；命令本身已经由 onCommand 写进日志，刷新后由日志投影成命令节点，
  // 而不是靠这条提示冒充历史。下一次输入就清掉，免得旧提示当过期的状态读。
  const [notice, setNotice] = useState('');
  const [reading, setReading] = useState(false);

  // The refs, not the state, are the guard. React commits discrete events
  // between events a browser delivers, so `sending` is enough for real input —
  // but two dispatches inside one act() (a double click in a test, or any
  // future caller that batches) both read the old state and both reach the
  // network. ApprovalDialog learned this first; the composer matches it.
  const sendingRef = useRef(false);
  const stoppingRef = useRef(false);
  // A pick is read asynchronously, so the handler must append to the list as it
  // is when the read finishes, not as it was when the handler closed over it;
  // two fast picks otherwise lose the first file.
  const attachmentsRef = useRef<DraftAttachment[]>([]);
  const draft = externalDraft ?? internalDraft;
  // The controlled draft has to be readable from inside a functional update,
  // where the render's own closure is one commit behind.
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const changeRef = useRef(options.onValueChange);
  changeRef.current = options.onValueChange;

  const setDraft = useCallback<Dispatch<SetStateAction<string>>>((next) => {
    const change = changeRef.current;
    if (change === undefined) {
      setInternalDraft(next);
      return;
    }
    change(typeof next === 'function' ? next(draftRef.current) : next);
  }, []);

  const changeDraft = useCallback(
    (next: string): void => {
      setDraft(next);
      setNotice('');
    },
    [setDraft],
  );

  const commitAttachments = useCallback((next: DraftAttachment[]): void => {
    attachmentsRef.current = next;
    setAttachments(next);
  }, []);

  const addPicked = useCallback(
    async (files: readonly PickableFile[]): Promise<void> => {
      setReading(true);
      try {
        const result = await addFiles(files, attachmentsRef.current);
        if (result.added.length > 0) {
          commitAttachments([...attachmentsRef.current, ...result.added]);
        }
        // Refusals replace, they do not accumulate: the alert describes the pick
        // that just happened, and the next pick (or a successful send) clears it.
        setRefusals(result.refused);
      } finally {
        setReading(false);
      }
    },
    [commitAttachments],
  );

  const remove = useCallback(
    (id: string): void => {
      commitAttachments(removeAttachment(attachmentsRef.current, id));
    },
    [commitAttachments],
  );

  const dismissRefusals = useCallback((): void => {
    setRefusals([]);
  }, []);

  const togglePlan = useCallback((): void => {
    setPlan((was) => !was);
  }, []);

  // Steering and queueing are different verbs with different failure modes
  // (409 when the turn ended meanwhile, or a local queue that outlives it), so
  // each is only offered when the surface can do it.
  const steering = running && onSteer !== undefined;
  const queueing = running && onQueue !== undefined;
  const blocked = disabled || sending;

  const submit = async (override?: string, gesture: 'enter' | 'accelerated' = 'enter'): Promise<void> => {
    const text = override ?? draft;
    if (sendingRef.current || blocked || reading || text.trim() === '') return;
    // 斜杠命令在附件之前处理：命令没有「附带文件」这回事，先把它挡在门外，
    // 免得一份附件跟着一条不发送的命令被静默丢掉。
    const command = runSlash(text, plan);
    if (command.handled) {
      if (command.command !== undefined && onCommand !== undefined) {
        // The log is the only truth: record the command before applying it.
        // A failed record keeps the draft and the plan flag, so the user can
        // retry instead of being told a command happened that has no row.
        sendingRef.current = true;
        setSending(true);
        try {
          const accepted = await onCommand(command.command);
          if (!accepted) return;
          setDraft('');
          setPlan((was) => command.plan ?? was);
          setNotice(command.message ?? '');
        } catch {
          // The store reports the failure in its own banner; keep the draft.
        } finally {
          sendingRef.current = false;
          setSending(false);
        }
        return;
      }
      setDraft('');
      setPlan((was) => command.plan ?? was);
      setNotice(command.message ?? '');
      return;
    }
    const files = toAttachments(attachmentsRef.current);
    // DSH's accelerated chord selects steer while busy, even when plain Enter
    // is configured to queue. With no steer face the chord falls back to the
    // surface's only delivery verb instead of becoming a dead key.
    const steerNow = steering && (gesture === 'accelerated' || !queueing);
    // A steer has no attachments on the wire (SteerRequest carries only text),
    // so steering with a file attached would drop it without a word. Refuse
    // instead: a sentence is recoverable, a lost screenshot is not.
    if (steerNow && files.length > 0) {
      setRefusals([
        {
          name: null,
          reason: ui('dyn.696c76d72c'),
        },
      ]);
      return;
    }
    sendingRef.current = true;
    setSending(true);
    try {
      // 引导是往运行中的回合里塞一句话，它没有 plan 这个概念：那一回合的权限
      // 早已按它自己的消息决定了，所以只有新消息才带这个意图。排队不同，它是
      // 下一条新消息，附件与 plan 都跟着它走。
      const accepted = steerNow
        ? await onSteer?.(text) ?? false
        : queueing && onQueue !== undefined
          ? await onQueue(text, files, plan)
          : await onSend(text, files, plan);
      if (accepted) {
        // Cleared on acceptance only. A failed send keeps the text and the
        // files: the store reports the failure in its own banner, and a file
        // the user picked from disk cannot be recovered by retyping.
        setDraft('');
        commitAttachments([]);
        setRefusals([]);
      }
    } catch {
      // A handler that throws instead of resolving false is a bug in the
      // caller, but swallowing it here keeps the composer usable and the draft
      // intact; the surface that owns the error banner reports the failure.
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  };

  const stop = async (): Promise<void> => {
    if (onStop === undefined || stoppingRef.current) return;
    stoppingRef.current = true;
    setStopping(true);
    try {
      await onStop();
    } catch {
      // Same reasoning as submit(): the button must come back.
    } finally {
      stoppingRef.current = false;
      setStopping(false);
    }
  };

  return {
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
  };
}
