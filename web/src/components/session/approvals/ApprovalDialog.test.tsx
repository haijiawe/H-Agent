import { describe, expect, it, vi } from 'vitest';
import type { ApprovalDecision, PendingApproval } from '../../../api/core/types';
import { ApprovalDialog } from './ApprovalDialog';
import { flush, interact, mount, typeInto } from '../../../test/render';

function pressKey(target: EventTarget, key: string, shiftKey = false): void {
  interact(() => {
    target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, shiftKey }));
  });
}

const pending: PendingApproval = {
  approvalId: 'apr-1',
  callId: 'call-9',
  tool: 'shell',
  args: { cmd: 'rm -rf build' },
  reason: 'shell writes outside the workspace sandbox',
  requestedAt: 1_700_000_000_000,
};

function click(container: HTMLElement, label: string): void {
  interact(() => {
    const button = Array.from(container.querySelectorAll('button')).find(
      (candidate) => candidate.textContent === label,
    );
    if (button === undefined) throw new Error(`no button labelled ${label}`);
    button.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
}

describe('ApprovalDialog', () => {
  it('warns when a shell call asks to leave the sandbox', () => {
    const escalated: PendingApproval = {
      ...pending,
      reason: 'escalation requested by the model',
      args: { command: 'Get-Content C:\\Windows\\win.ini', escalate: true },
    };
    const view = mount(<ApprovalDialog pending={escalated} onDecide={() => undefined} />);
    const text = view.container.textContent ?? '';
    expect(text).toContain('无沙箱执行');
    expect(text).toContain('系统权限');
    expect(text).toContain('只对这一次调用生效');
    view.unmount();

    // A normal approval is not decorated with the warning.
    const plain = mount(<ApprovalDialog pending={pending} onDecide={() => undefined} />);
    expect(plain.container.textContent).not.toContain('无沙箱执行');
    expect(plain.container.textContent).toContain('未申请越界');
    expect(plain.container.textContent).not.toContain('工作区内');
    plain.unmount();
  });

  it('warns when a file call asks to cross the workspace boundary', () => {
    const escalated: PendingApproval = {
      ...pending,
      tool: 'fs_write',
      reason: 'path "../outside/notes.md" is outside the workspace',
      args: { path: '../outside/notes.md', content: 'x', escalate: true },
    };
    const view = mount(<ApprovalDialog pending={escalated} onDecide={() => undefined} />);
    const text = view.container.textContent ?? '';
    expect(text).toContain('工作区外访问');
    expect(text).toContain('读取或修改工作区外的指定路径');
    expect(text).toContain('只对这一次调用生效');
    expect(text).not.toContain('无沙箱执行');
    view.unmount();

    const image: PendingApproval = {
      ...escalated,
      tool: 'read_image',
      reason: 'path "C:/Users/me/secret.png" is outside the workspace',
      args: { path: 'C:/Users/me/secret.png', escalate: true },
    };
    const imageView = mount(<ApprovalDialog pending={image} onDecide={() => undefined} />);
    const imageText = imageView.container.textContent ?? '';
    expect(imageText).toContain('工作区外访问');
    expect(imageText).toContain('读取或修改工作区外的指定路径');
    imageView.unmount();
  });

  it('shows the tool, callId and args it is asking about', () => {
    const view = mount(<ApprovalDialog pending={pending} onDecide={() => undefined} />);
    const text = view.container.textContent ?? '';
    expect(text).toContain('shell');
    expect(text).toContain('call-9');
    expect(text).toContain('apr-1');
    expect(text).toContain('rm -rf build');
    view.unmount();
  });

  it('cannot double-submit: two clicks in one tick reach onDecide once', async () => {
    const decided: ApprovalDecision[] = [];
    let resolve: (() => void) | undefined;
    const gate = new Promise<void>((done) => {
      resolve = done;
    });
    const onDecide = (decision: ApprovalDecision): Promise<void> => {
      decided.push(decision);
      return gate;
    };

    const view = mount(<ApprovalDialog pending={pending} onDecide={onDecide} />);
    click(view.container, '允许');
    expect(decided).toEqual(['allow']);

    // Buttons are disabled while the request is in flight, and their label says so.
    expect(view.container.textContent).toContain('正在提交…');
    const buttons = Array.from(view.container.querySelectorAll('button'));
    expect(buttons.length).toBeGreaterThan(0);
    expect(buttons.every((button) => (button as HTMLButtonElement).disabled)).toBe(true);

    // Even if a click is dispatched past the disabled attribute (a synthetic
    // click, or a second event already queued in the same tick), the ref guard
    // keeps it from reaching the network.
    interact(() => {
      for (const button of buttons) {
        button.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      }
    });
    expect(decided).toEqual(['allow']);

    resolve?.();
    await flush();
    view.unmount();
  });

  it('sends the optional note with the decision', async () => {
    const calls: { decision: ApprovalDecision; note?: string }[] = [];
    const view = mount(
      <ApprovalDialog
        pending={pending}
        onDecide={(decision, note) => {
          calls.push(note === undefined ? { decision } : { decision, note });
        }}
      />,
    );
    const textarea = view.container.querySelector('textarea');
    if (textarea === null) throw new Error('no note textarea');
    typeInto(textarea, 'only inside build/');
    click(view.container, '拒绝');
    await flush();
    expect(calls).toEqual([{ decision: 'deny', note: 'only inside build/' }]);
    view.unmount();
  });

  it('surfaces a failed decision and re-enables the buttons', async () => {
    const onDecide = vi.fn(() => Promise.reject(new Error('conflict: already decided')));
    const view = mount(<ApprovalDialog pending={pending} onDecide={onDecide} />);
    click(view.container, '允许');
    await flush();
    expect(view.container.textContent).toContain('conflict: already decided');
    const buttons = Array.from(view.container.querySelectorAll('button'));
    expect(buttons.every((button) => (button as HTMLButtonElement).disabled)).toBe(false);
    view.unmount();
  });

  it('keeps the countdown while the hold is pending and hides it only after confirmation', async () => {
    let resolveHold: ((held: boolean) => void) | undefined;
    const onHold = vi.fn(
      () => new Promise<boolean>((resolve) => {
        resolveHold = resolve;
      }),
    );
    const timed: PendingApproval = {
      ...pending,
      timeoutMs: 30_000,
      requestedAt: Date.now(),
    };
    const view = mount(<ApprovalDialog pending={timed} onDecide={() => undefined} onHold={onHold} />);
    expect(view.container.textContent).toContain('拒绝（30s）');
    const dialog = view.container.querySelector('.approval-dialog');
    if (dialog === null) throw new Error('no approval dialog');
    interact(() => {
      dialog.dispatchEvent(new MouseEvent('mousemove', { bubbles: true }));
    });
    expect(onHold).toHaveBeenCalledTimes(1);
    expect(onHold).toHaveBeenCalledWith('apr-1');
    // The request is in flight: do not pretend the host deadline is paused.
    expect(view.container.textContent).toMatch(/拒绝（\d+s）/);
    interact(() => {
      dialog.dispatchEvent(new MouseEvent('mousemove', { bubbles: true }));
    });
    expect(onHold).toHaveBeenCalledTimes(1);

    interact(() => resolveHold?.(true));
    await flush();
    // The countdown is gone for the rest of this card's life: showing up once
    // holds the timer, and moving again or typing must not keep posting.
    const label = Array.from(view.container.querySelectorAll('button')).find(
      (button) => button.textContent === '拒绝',
    );
    expect(label).toBeDefined();
    expect(view.container.textContent).not.toMatch(/拒绝（\d+s）/);
    interact(() => {
      dialog.dispatchEvent(new MouseEvent('mousemove', { bubbles: true }));
    });
    expect(onHold).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('keeps the countdown when the host answers held=false or rejects the hold', async () => {
    const timed: PendingApproval = {
      ...pending,
      timeoutMs: 30_000,
      requestedAt: Date.now(),
    };
    const refused = vi.fn(async () => false);
    const view = mount(<ApprovalDialog pending={timed} onDecide={() => undefined} onHold={refused} />);
    const dialog = view.container.querySelector('.approval-dialog');
    if (dialog === null) throw new Error('no approval dialog');
    interact(() => {
      dialog.dispatchEvent(new MouseEvent('mousemove', { bubbles: true }));
    });
    await flush();
    expect(view.container.textContent).toMatch(/拒绝（\d+s）/);
    view.unmount();

    const rejected = vi.fn(async () => {
      throw new Error('host unreachable');
    });
    const second = mount(<ApprovalDialog pending={timed} onDecide={() => undefined} onHold={rejected} />);
    const secondDialog = second.container.querySelector('.approval-dialog');
    if (secondDialog === null) throw new Error('no approval dialog');
    interact(() => {
      secondDialog.dispatchEvent(new MouseEvent('mousemove', { bubbles: true }));
    });
    await flush();
    expect(second.container.textContent).toMatch(/拒绝（\d+s）/);
    second.unmount();
  });

  it('ignores a late hold result from a previous approval card', async () => {
    let resolveFirst: ((held: boolean) => void) | undefined;
    const calls: string[] = [];
    const onHold = vi.fn((approvalId: string) => {
      calls.push(approvalId);
      if (approvalId === 'apr-1') {
        return new Promise<boolean>((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve(true);
    });
    const first: PendingApproval = {
      ...pending,
      approvalId: 'apr-1',
      timeoutMs: 30_000,
      requestedAt: Date.now(),
    };
    const second: PendingApproval = {
      ...pending,
      approvalId: 'apr-2',
      timeoutMs: 30_000,
      requestedAt: Date.now(),
    };
    const view = mount(<ApprovalDialog pending={first} onDecide={() => undefined} onHold={onHold} />);
    const dialog = () => {
      const found = view.container.querySelector('.approval-dialog');
      if (found === null) throw new Error('no approval dialog');
      return found;
    };
    interact(() => {
      dialog().dispatchEvent(new MouseEvent('mousemove', { bubbles: true }));
    });
    expect(calls).toEqual(['apr-1']);

    view.rerender(<ApprovalDialog pending={second} onDecide={() => undefined} onHold={onHold} />);
    expect(view.container.textContent).toMatch(/拒绝（\d+s）/);
    // The first card's hold lands after the second card is on screen.
    interact(() => resolveFirst?.(true));
    await flush();
    expect(view.container.textContent).toMatch(/拒绝（\d+s）/);

    interact(() => {
      dialog().dispatchEvent(new MouseEvent('mousemove', { bubbles: true }));
    });
    await flush();
    expect(calls).toEqual(['apr-1', 'apr-2']);
    expect(view.container.textContent).not.toMatch(/拒绝（\d+s）/);
    view.unmount();
  });

  it('shows the countdown on a question with the do-not-answer wording', () => {
    const question: PendingApproval = {
      approvalId: 'apr-timed-question',
      callId: 'call-timed',
      tool: 'ask_user',
      reason: 'which database?',
      requestedAt: Date.now(),
      timeoutMs: 30_000,
    };
    const view = mount(<ApprovalDialog pending={question} onDecide={() => undefined} />);
    expect(view.container.textContent).toContain('不回答（');
    expect(view.container.textContent).toMatch(/不回答（\d+s）/);
    view.unmount();
  });

  it('renders an ask_user request as a question, not a permission', () => {
    const question: PendingApproval = {
      approvalId: 'apr-2',
      callId: 'call-10',
      tool: 'ask_user',
      reason: 'which database should the migration target?',
      requestedAt: 1_700_000_000_000,
    };
    const view = mount(<ApprovalDialog pending={question} onDecide={() => undefined} />);
    const text = view.container.textContent ?? '';
    expect(text).toContain('代理在问你');
    expect(text).not.toContain('需要审批');
    expect(text).toContain('which database should the migration target?');
    expect(text).toContain('回答（必填）');
    expect(text).toContain('不回答');
    view.unmount();
  });

  it('turns offered options into the answer, and joins them when several apply', async () => {
    const question: PendingApproval = {
      approvalId: 'apr-options',
      callId: 'call-options',
      tool: 'ask_user',
      args: {
        question: 'which targets?',
        multiSelect: true,
        options: [
          { label: 'postgres', description: 'the primary store' },
          { label: 'redis', description: 'the cache' },
        ],
      },
      requestedAt: 1_700_000_000_000,
    };
    const decided = vi.fn();
    const view = mount(<ApprovalDialog pending={question} onDecide={decided} />);
    expect(view.container.textContent).toContain('the primary store');
    click(view.container, 'postgresthe primary store');
    click(view.container, 'redis' + 'the cache');
    click(view.container, '回答');
    await flush();
    expect(decided).toHaveBeenCalledWith('allow', 'postgres, redis');
    view.unmount();
  });

  it('refuses to submit an empty answer to a question', async () => {
    const question: PendingApproval = {
      approvalId: 'apr-3',
      callId: 'call-11',
      tool: 'ask_user',
      reason: 'which database?',
      requestedAt: 1_700_000_000_000,
    };
    const decided = vi.fn();
    const view = mount(<ApprovalDialog pending={question} onDecide={decided} />);
    click(view.container, '回答');
    await flush();
    expect(decided).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain('请先写下回答');
    expect(view.container.querySelector('[role="alert"]')?.textContent).toContain('请先写下回答');
    const textarea = view.container.querySelector('textarea');
    if (textarea === null) throw new Error('no answer textarea');
    typeInto(textarea, 'postgres');
    click(view.container, '回答');
    await flush();
    expect(decided).toHaveBeenCalledWith('allow', 'postgres');
    view.unmount();
  });

  it('moves focus into the dialog without landing on allow and gives it back on close', async () => {
    const trigger = document.createElement('button');
    trigger.textContent = 'open';
    document.body.appendChild(trigger);
    trigger.focus();
    const onHold = vi.fn(async () => true);
    const timed: PendingApproval = {
      ...pending,
      timeoutMs: 30_000,
      requestedAt: Date.now(),
    };
    const view = mount(<ApprovalDialog pending={timed} onDecide={() => undefined} onHold={onHold} />);
    await flush();
    const dialog = view.container.querySelector('.approval-dialog');
    if (dialog === null) throw new Error('no approval dialog');
    expect(document.activeElement).toBe(dialog);
    expect(dialog.getAttribute('role')).toBe('dialog');
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    const title = document.getElementById(dialog.getAttribute('aria-labelledby') ?? '');
    const reason = document.getElementById(dialog.getAttribute('aria-describedby') ?? '');
    expect(title?.textContent).toContain('需要审批');
    expect(reason?.textContent).toContain('shell writes outside the workspace sandbox');
    // Opening the card is not the person showing up: the host timer is untouched.
    expect(onHold).not.toHaveBeenCalled();
    view.unmount();
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  it('keeps Tab cycling inside the approval and Escape cancels without approving', async () => {
    const decided = vi.fn(async () => undefined);
    const view = mount(<ApprovalDialog pending={pending} onDecide={decided} />);
    const dialog = view.container.querySelector('.approval-dialog');
    if (dialog === null) throw new Error('no approval dialog');
    const summary = dialog.querySelector('summary');
    const buttons = Array.from(dialog.querySelectorAll('button'));
    const last = buttons[buttons.length - 1];
    if (summary === null || last === undefined) throw new Error('no approval controls');
    expect(document.activeElement).toBe(dialog);

    pressKey(dialog, 'Tab');
    expect(document.activeElement).toBe(summary);
    pressKey(summary, 'Tab', true);
    expect(document.activeElement).toBe(last);
    pressKey(last, 'Tab');
    expect(document.activeElement).toBe(summary);
    pressKey(summary, 'Tab', true);
    expect(document.activeElement).toBe(last);

    pressKey(document.activeElement ?? dialog, 'Escape');
    await flush();
    expect(decided).toHaveBeenCalledTimes(1);
    expect(decided).toHaveBeenCalledWith('deny', undefined);
    expect(decided).not.toHaveBeenCalledWith('allow', expect.anything());
    view.unmount();
  });

  it('uses Escape to decline a question and announces a required answer', async () => {
    const question: PendingApproval = {
      approvalId: 'apr-keyboard-question',
      callId: 'call-keyboard',
      tool: 'ask_user',
      reason: 'which database?',
      requestedAt: 1_700_000_000_000,
    };
    const decided = vi.fn(async () => undefined);
    const view = mount(<ApprovalDialog pending={question} onDecide={decided} />);
    const dialog = view.container.querySelector('.approval-dialog');
    const textarea = view.container.querySelector('textarea');
    if (dialog === null || textarea === null) throw new Error('no question dialog');
    expect(dialog.getAttribute('aria-describedby')).toBeTruthy();
    expect(textarea.labels?.length ?? 0).toBeGreaterThan(0);
    pressKey(dialog, 'Escape');
    await flush();
    expect(decided).toHaveBeenCalledWith('deny', undefined);
    view.unmount();
  });
});
