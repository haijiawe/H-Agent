// Pending questions: timed `ask_user_question` calls that outlived their
// foreground wait. They never block the session — the agent already kept
// working. Answering one appends the answer; the server delivers it as a new
// user message on the next turn.
import { useState } from 'react';
import type { PendingApproval } from '../../../api/core/types';
import { t as ui } from '../../../i18n';
import '../../../styles/session/pending-questions.css';

export interface PendingQuestionsProps {
  questions: readonly PendingApproval[];
  onAnswer(approvalId: string, text: string): Promise<unknown> | void;
  onDismiss(approvalId: string): Promise<unknown> | void;
}

export function PendingQuestions({ questions, onAnswer, onDismiss }: PendingQuestionsProps) {
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  if (questions.length === 0) return null;

  const submit = async (question: PendingApproval): Promise<void> => {
    const text = (drafts[question.approvalId] ?? '').trim();
    if (text === '' || busy[question.approvalId]) return;
    setBusy((current) => ({ ...current, [question.approvalId]: true }));
    try {
      await onAnswer(question.approvalId, text);
    } finally {
      setBusy((current) => ({ ...current, [question.approvalId]: false }));
    }
  };

  return (
    <section className="pending-questions" data-testid="pending-questions" aria-label={ui('待回答问题')}>
      <h2 className="pending-questions-title">{ui('待回答问题')}</h2>
      {questions.map((question) => {
        const disabled = busy[question.approvalId] === true;
        return (
          <div className="pending-question" key={question.approvalId} data-testid="pending-question">
            <p className="pending-question-text">{question.reason ?? ''}</p>
            <div className="pending-question-row">
              <input
                type="text"
                className="pending-question-input"
                aria-label={ui('输入回答…')}
                placeholder={ui('输入回答…')}
                value={drafts[question.approvalId] ?? ''}
                disabled={disabled}
                onChange={(event) =>
                  setDrafts((current) => ({
                    ...current,
                    [question.approvalId]: event.target.value,
                  }))
                }
                onKeyDown={(event) => {
                  if (event.key === 'Enter') void submit(question);
                }}
              />
              <button
                type="button"
                className="button button-primary pending-question-send"
                disabled={disabled || (drafts[question.approvalId] ?? '').trim() === ''}
                onClick={() => void submit(question)}
              >
                {ui('发送回答')}
              </button>
              <button
                type="button"
                className="button button-ghost pending-question-dismiss"
                disabled={disabled}
                onClick={() => void onDismiss(question.approvalId)}
              >
                {ui('忽略')}
              </button>
            </div>
          </div>
        );
      })}
    </section>
  );
}