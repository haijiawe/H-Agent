// The approval dialog: the one place a human can stop a tool before it runs.
//
// Double-submit is a correctness requirement, not a UI nicety: the server
// answers a second POST for the same approvalId with 409 (api.md §5.3), so a
// double click must not even reach the network. A `ref` guard is used rather
// than state, because two clicks can be dispatched before React re-renders.
import { useEffect, useId, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import type { ApprovalDecision, PendingApproval } from '../../../api/core/types';
import { t as ui } from '../../../i18n';
import { approvalRiskOf, riskActionText, riskLevelText, riskScopeText } from './approvalRisk';


export interface ApprovalDialogProps {
  pending: PendingApproval;
  /** True while another action (e.g. the previous decision) is in flight. */
  busy?: boolean;
  onDecide: (decision: ApprovalDecision, note?: string) => Promise<void> | void;
  /** Cancel the host deadline once the person starts interacting with the card. */
  onHold?: (approvalId: string) => Promise<unknown> | void;
}

/** Milliseconds left before the host's `timeoutMs` deadline; null when untimed. */
function remainingUntilDeadline(pending: PendingApproval): number | null {
  if (pending.timeoutMs === undefined || pending.timeoutMs <= 0) return null;
  return Math.max(0, pending.requestedAt + pending.timeoutMs - Date.now());
}

function formatArgs(args: unknown): string {
  if (args === undefined) return '';
  try {
    return JSON.stringify(args, null, 2);
  } catch {
    return String(args);
  }
}

interface AskChoice {
  label: string;
  description: string;
}

function askChoices(pending: PendingApproval): { options: AskChoice[]; multi: boolean } {
  const empty = { options: [], multi: false };
  if (pending.tool !== 'ask_user' && pending.tool !== 'ask_user_question') return empty;
  const args = pending.args;
  if (typeof args !== 'object' || args === null || Array.isArray(args)) return empty;
  const raw = (args as Record<string, unknown>).options;
  if (!Array.isArray(raw)) return empty;
  const options: AskChoice[] = [];
  for (const item of raw) {
    if (typeof item !== 'object' || item === null || Array.isArray(item)) continue;
    const label = (item as Record<string, unknown>).label;
    if (typeof label !== 'string' || label.trim() === '') continue;
    const description = (item as Record<string, unknown>).description;
    options.push({
      label: label.trim(),
      description: typeof description === 'string' ? description : '',
    });
  }
  return {
    options: options.slice(0, 6),
    multi: (args as Record<string, unknown>).multiSelect === true,
  };
}

/** A call that asked to cross a boundary. Shell asks to leave the sandbox;
 * the file tools ask to touch one path outside the workspace. The server
 * attaches the same `escalate: true` argument to the approval it asks about. */
function escalationKind(pending: PendingApproval): 'shell' | 'file' | null {
  const args = pending.args;
  if (
    typeof args !== 'object' ||
    args === null ||
    Array.isArray(args) ||
    (args as Record<string, unknown>).escalate !== true
  ) {
    return null;
  }
  if (pending.tool === 'shell') return 'shell';
  if (['fs_read', 'fs_write', 'fs_edit', 'fs_apply_patch', 'fs_glob', 'fs_grep', 'read_image'].includes(pending.tool)) return 'file';
  return null;
}

export function ApprovalDialog({ pending, busy = false, onDecide, onHold }: ApprovalDialogProps) {
  const titleId = useId();
  const reasonId = useId();
  const dialogRef = useRef<HTMLDivElement>(null);
  const previousFocus = useRef<HTMLElement | null>(null);
  const [note, setNote] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inFlight = useRef(false);
  const focusingDialog = useRef(false);
  const deadline = useMemo(() => {
    if (pending.timeoutMs === undefined || pending.timeoutMs <= 0) return null;
    return pending.requestedAt + pending.timeoutMs;
  }, [pending.requestedAt, pending.timeoutMs]);
  // Holding is a network round trip, not a local toggle: the countdown stays
  // visible until the host confirms the hold. `false` and rejected promises
  // leave the real deadline in place. The state carries its approvalId so a
  // late answer for an earlier card cannot hide the next card's countdown.
  const [hold, setHold] = useState<{ approvalId: string; status: 'pending' | 'confirmed' | 'failed' } | null>(null);
  const holdFor = hold !== null && hold.approvalId === pending.approvalId ? hold : null;
  const holdConfirmed = holdFor?.status === 'confirmed';
  const [remainingMs, setRemainingMs] = useState<number | null>(() => remainingUntilDeadline(pending));
  // A new request starts a fresh deadline even when the dialog stays mounted
  // across two consecutive approvals.
  useEffect(() => {
    setRemainingMs(deadline === null ? null : Math.max(0, deadline - Date.now()));
  }, [deadline, pending.approvalId]);
  useEffect(() => {
    if (deadline === null || holdConfirmed) return undefined;
    const tick = (): void => {
      setRemainingMs(Math.max(0, deadline - Date.now()));
    };
    tick();
    const timer = window.setInterval(tick, 250);
    return () => window.clearInterval(timer);
  }, [deadline, holdConfirmed]);
  // Any pointer, key or focus landing on the card is a person showing up: hold
  // the host deadline once. The server stops its timer; the card stays open
  // until someone actually allows, denies or cancels the turn.
  const holdDeadline = (): void => {
    // Moving focus into the dialog on mount is not the person showing up.
    if (focusingDialog.current) return;
    if (deadline === null || holdFor !== null || onHold === undefined) return;
    const approvalId = pending.approvalId;
    setHold({ approvalId, status: 'pending' });
    let pendingHold: Promise<unknown>;
    try {
      pendingHold = Promise.resolve(onHold(approvalId));
    } catch (cause) {
      pendingHold = Promise.reject(cause);
    }
    void pendingHold.then(
      (result) => {
        setHold((current) => current?.approvalId === approvalId
          ? { approvalId, status: result === false ? 'failed' : 'confirmed' }
          : current);
      },
      () => {
        setHold((current) => current?.approvalId === approvalId
          ? { approvalId, status: 'failed' }
          : current);
      },
    );
  };
  const showCountdown = deadline !== null && !holdConfirmed;
  const countdownSeconds = remainingMs === null ? 0 : Math.ceil(remainingMs / 1000);
  const args = useMemo(() => formatArgs(pending.args), [pending.args]);
  const disabled = submitting || busy || inFlight.current;
  // Focus enters the dialog container (never the allow button) and returns to
  // the control that opened it when the card unmounts. A focused modal that
  // lands on "allow" is one Enter away from approving something unseen.
  useEffect(() => {
    const dialog = dialogRef.current;
    if (dialog === null) return undefined;
    const active = document.activeElement;
    if (previousFocus.current === null && active instanceof HTMLElement && active !== dialog) {
      previousFocus.current = active;
    }
    focusingDialog.current = true;
    dialog.focus({ preventScroll: true });
    focusingDialog.current = false;
    return () => {
      const target = previousFocus.current;
      previousFocus.current = null;
      if (target !== null && target.isConnected) target.focus({ preventScroll: true });
    };
  }, [pending.approvalId]);
  // A question is an approval with a text answer: the turn is blocked on a
  // person either way, and the answer rides in the same note field the server
  // already records. Only the words differ.
  const question = pending.tool === 'ask_user' || pending.tool === 'ask_user_question';
  const choices = useMemo(() => askChoices(pending), [pending]);
  const [picked, setPicked] = useState<string[]>([]);
  const escalation = escalationKind(pending);
  const risk = useMemo(() => approvalRiskOf(pending), [pending]);
  const scope = riskScopeText(risk, pending.tool);

  const choose = (label: string): void => {
    if (choices.multi) {
      const next = picked.includes(label)
        ? picked.filter((item) => item !== label)
        : [...picked, label];
      setPicked(next);
      setNote(next.join(', '));
      return;
    }
    setPicked([label]);
    setNote(label);
  };

  const submit = async (decision: ApprovalDecision): Promise<void> => {
    // An answered question with no words is not an answer. Checked before the
    // in-flight guard so the guard never has to be reset on this path.
    if (question && decision === 'allow' && note.trim() === '') {
      setError(ui("dyn.547bb9376a"));
      return;
    }
    // Synchronous guard: a second click in the same tick never gets past this.
    if (inFlight.current) return;
    inFlight.current = true;
    setSubmitting(true);
    setError(null);
    try {
      await onDecide(decision, note.trim() === '' ? undefined : note.trim());
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      inFlight.current = false;
      setSubmitting(false);
    }
  };

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (event.key === 'Escape') {
      // Escape is the keyboard cancel path: deny / do-not-answer, never allow.
      event.preventDefault();
      event.stopPropagation();
      if (!disabled) void submit('deny');
      return;
    }
    if (event.key !== 'Tab') return;
    const dialog = dialogRef.current;
    if (dialog === null) return;
    const focusable = Array.from(
      dialog.querySelectorAll<HTMLElement>(
        'button:not([disabled]), textarea:not([disabled]), input:not([disabled]), select:not([disabled]), a[href], summary, [tabindex]:not([tabindex="-1"])',
      ),
    ).filter((element) => !element.hasAttribute('hidden') && element.getAttribute('aria-hidden') !== 'true');
    if (focusable.length === 0) {
      event.preventDefault();
      dialog.focus();
      return;
    }
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (first === undefined || last === undefined) {
      event.preventDefault();
      dialog.focus();
      return;
    }
    const active = document.activeElement;
    const inside = active instanceof Node && dialog.contains(active);
    if (event.shiftKey) {
      if (!inside || active === dialog || active === first) {
        event.preventDefault();
        last.focus();
      }
      return;
    }
    if (!inside || active === dialog || active === last) {
      event.preventDefault();
      first.focus();
    }
  };

  return (
    <div className="approval-backdrop" role="presentation">
      <div
        ref={dialogRef}
        tabIndex={-1}
        className="approval-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={reasonId}
        onKeyDown={handleKeyDown}
        onPointerMove={holdDeadline}
        onPointerDownCapture={holdDeadline}
        onMouseMove={holdDeadline}
        onFocusCapture={holdDeadline}
        onKeyDownCapture={holdDeadline}
      >
        <h2 id={titleId}>{question ? ui("dyn.490fe2010f") : ui("dyn.36dcca9ad5")}</h2>
        <p id={reasonId} className="approval-reason">
          {pending.reason ?? (question ? ui("dyn.7dfbeaa387") : ui("dyn.b54fa80460"))}
        </p>

        <div className={`approval-risk approval-risk-${risk.level}`} data-approval-risk>
          <div className="approval-risk-head">
            <span className={`approval-risk-level approval-risk-level-${risk.level}`}>
              {ui('风险')} {riskLevelText(risk.level)}
            </span>
            <strong className="approval-risk-action">{riskActionText(risk, pending.tool)}</strong>
          </div>
          {scope !== null && <p className="approval-risk-scope">{scope}</p>}
          <ul className="approval-risk-reasons">
            {risk.reasons.map((reason) => <li key={reason}>{reason}</li>)}
          </ul>
        </div>

        {escalation !== null && (
          <div className="approval-escalation" role="alert">
            <strong>
              {ui(
                escalation === 'shell'
                  ? 'approval.escalation.title'
                  : 'approval.fileEscalation.title',
              )}
            </strong>
            <p>
              {ui(
                escalation === 'shell'
                  ? 'approval.escalation.body'
                  : 'approval.fileEscalation.body',
              )}
            </p>
          </div>
        )}

        <dl className="approval-meta">
          <dt>{ui('ui.a72ef18d9a')}</dt>
          <dd className="mono">{pending.tool}</dd>
          <dt>callId</dt>
          <dd className="mono">{pending.callId}</dd>
          <dt>approvalId</dt>
          <dd className="mono">{pending.approvalId}</dd>
        </dl>

        {args !== '' && (
          <details className="tool-section">
            <summary>{ui('原始参数')}</summary>
            <pre className="mono tool-args">{args}</pre>
          </details>
        )}

        {choices.options.length > 0 && (
          <div className="approval-choices" role="group" aria-label={ui('approval.choices')}>
            {choices.options.map((option) => (
              <button
                key={option.label}
                type="button"
                className={'button button-ghost approval-choice' + (picked.includes(option.label) ? ' is-on' : '')}
                aria-pressed={picked.includes(option.label)}
                disabled={disabled}
                onClick={() => { choose(option.label); }}
              >
                <strong>{option.label}</strong>
                {option.description !== '' && <span>{option.description}</span>}
              </button>
            ))}
          </div>
        )}

        <label className="approval-note">
          <span>{question ? ui("dyn.9e1698892a") : ui("dyn.dde95eb32f")}</span>
          <textarea
            className="mono"
            value={note}
            rows={2}
            onChange={(event) => setNote(event.target.value)}
            disabled={disabled}
          />
        </label>

        {error !== null && <p className="form-error" role="alert">{error}</p>}

        <div className="approval-actions">
          <button type="button" className="button button-danger" disabled={disabled} onClick={() => void submit('deny')}>
            {submitting
              ? ui("dyn.10b2dbd578")
              : question
                ? showCountdown
                  ? ui('approval.noAnswerCountdown', { seconds: countdownSeconds })
                  : ui("dyn.747ef7c51d")
                : showCountdown
                  ? ui('approval.denyCountdown', { seconds: countdownSeconds })
                  : ui("dyn.03e210a66d")}
          </button>
          <button type="button" className="button button-primary" disabled={disabled} onClick={() => void submit('allow')}>
            {submitting ? ui("dyn.10b2dbd578") : question ? ui("dyn.065b457050") : ui("dyn.4c0c0aed67")}
          </button>
        </div>
      </div>
    </div>
  );
}