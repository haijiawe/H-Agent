import { describe, expect, it, vi } from 'vitest';
import type { PendingApproval } from '../../../api/core/types';
import { PendingQuestions } from './PendingQuestions';
import { flush, interact, mount, typeInto } from '../../../test/render';

const question: PendingApproval = {
  approvalId: 'q-1',
  callId: 'call-1',
  tool: 'ask_user_question',
  args: { question: 'deploy now?' },
  reason: 'deploy now?',
  requestedAt: 1_700_000_000_000,
  kind: 'question',
  timed: true,
  waitMs: 30_000,
};

function button(container: HTMLElement, label: string): HTMLButtonElement {
  const found = Array.from(container.querySelectorAll('button')).find(
    (candidate) => candidate.textContent === label,
  );
  if (found === undefined) throw new Error(`no button labelled ${label}`);
  return found as HTMLButtonElement;
}

describe('PendingQuestions', () => {
  it('shows the question and sends the typed answer for that approval id', async () => {
    const answers: { id: string; text: string }[] = [];
    const view = mount(
      <PendingQuestions
        questions={[question]}
        onAnswer={(id, text) => {
          answers.push({ id, text });
        }}
        onDismiss={() => undefined}
      />,
    );
    expect(view.container.textContent).toContain('deploy now?');
    const send = button(view.container, '发送回答');
    expect(send.disabled).toBe(true);
    const input = view.container.querySelector('input');
    if (input === null) throw new Error('no answer input');
    typeInto(input, '  yes, after tests  ');
    expect(send.disabled).toBe(false);
    interact(() => {
      send.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    await flush();
    expect(answers).toEqual([{ id: 'q-1', text: 'yes, after tests' }]);
    view.unmount();
  });

  it('dismisses with the approval id and renders nothing without questions', async () => {
    const dismissed: string[] = [];
    const view = mount(
      <PendingQuestions
        questions={[question]}
        onAnswer={() => undefined}
        onDismiss={(id) => {
          dismissed.push(id);
        }}
      />,
    );
    interact(() => {
      button(view.container, '忽略').dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    await flush();
    expect(dismissed).toEqual(['q-1']);
    view.unmount();

    const empty = mount(
      <PendingQuestions questions={[]} onAnswer={() => undefined} onDismiss={() => undefined} />,
    );
    expect(empty.container.innerHTML).toBe('');
    empty.unmount();
  });

  it('keeps the send action single-flight while the answer promise is pending', async () => {
    const onAnswer = vi.fn(() => new Promise<void>(() => undefined));
    const view = mount(
      <PendingQuestions questions={[question]} onAnswer={onAnswer} onDismiss={() => undefined} />,
    );
    const input = view.container.querySelector('input');
    if (input === null) throw new Error('no answer input');
    typeInto(input, 'yes');
    const send = button(view.container, '发送回答');
    interact(() => {
      send.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
    await flush();
    expect(onAnswer).toHaveBeenCalledTimes(1);
    expect(send.disabled).toBe(true);
    view.unmount();
  });
});