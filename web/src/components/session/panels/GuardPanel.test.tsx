import { describe, expect, it, vi } from 'vitest';
import type { AgentApi } from '../../../api/core/client';
import { parseGuardReport, type SessionGuardReport } from '../../../api/control/guard';
import { interact, mount, waitFor } from '../../../test/render';
import { GuardPanel } from './GuardPanel';

function report(overrides: Partial<SessionGuardReport> = {}): SessionGuardReport {
  return {
    sessionId: 's-1',
    autoReview: { active: true, mode: 'auto', processCap: 'never', sandbox: 'workspace-write' },
    externalHooks: {
      files: ['.claude/hooks.json'],
      hooks: [
        {
          event: 'PreToolUse',
          command: 'node scripts/check.mjs',
          matcher: 'fs_*',
          timeoutSec: 30,
          active: true,
        },
        {
          event: 'SubagentStart',
          command: 'node scripts/on-subagent.mjs',
          timeoutSec: 600,
          active: true,
        },
      ],
      notes: [],
    },
    terminal: { command: true, interactive: true },
    ...overrides,
  };
}

describe('parseGuardReport', () => {
  it('drops malformed hook rows and defaults missing numbers', () => {
    const parsed = parseGuardReport({
      sessionId: 's',
      autoReview: { active: true, mode: 'auto', processCap: 'never', sandbox: 'full' },
      externalHooks: {
        files: ['.claude/hooks.json', 42],
        hooks: [
          { event: 'PreToolUse', command: 'echo ok' },
          { event: '', command: 'broken' },
          { event: 'Stop', command: 'echo stop', timeoutSec: 'bad', active: true },
        ],
        notes: ['note', 7],
      },
      terminal: { command: true },
    });
    expect(parsed.externalHooks.files).toEqual(['.claude/hooks.json']);
    expect(parsed.externalHooks.hooks).toEqual([
      { event: 'PreToolUse', command: 'echo ok', timeoutSec: 600, active: false },
      { event: 'Stop', command: 'echo stop', timeoutSec: 600, active: true },
    ]);
    expect(parsed.externalHooks.notes).toEqual(['note']);
    expect(parsed.terminal).toEqual({ command: true, interactive: false });
  });
});

describe('GuardPanel', () => {
  it('renders auto-review posture, hook entries and terminal capabilities', async () => {
    const guard = vi.fn(async () => report());
    const api = { guard } as unknown as AgentApi;
    const view = mount(<GuardPanel api={api} sessionId="s-1" onClose={() => {}} />);

    await waitFor(() => view.container.querySelector('[data-testid="guard-auto-status"]') !== null);
    expect(guard).toHaveBeenCalledWith('s-1');
    expect(view.container.querySelector('[data-testid="guard-auto-status"]')?.textContent).toBe('已启用');
    expect(view.container.querySelector('[data-testid="guard-auto-mode"]')?.textContent).toContain('自动审查');
    expect(view.container.querySelector('[data-testid="guard-auto-mode"]')?.textContent).toContain('auto');
    expect(view.container.querySelector('[data-testid="guard-process-cap"]')?.textContent).toContain('不限制');
    expect(view.container.querySelector('[data-testid="guard-sandbox"]')?.textContent).toContain('workspace-write');
    expect(view.container.textContent).toContain('.claude/hooks.json');
    expect(view.container.textContent).toContain('PreToolUse');
    expect(view.container.textContent).toContain('node scripts/check.mjs');
    expect(view.container.textContent).toContain('匹配：fs_*');
    expect(view.container.textContent).toContain('超时 30 秒');
    expect(view.container.textContent).toContain('超时 600 秒');
    expect(view.container.textContent).toContain('SubagentStart');
    expect(view.container.textContent).toContain('node scripts/on-subagent.mjs');
    expect(view.container.textContent).not.toContain('已跳过');
    expect(view.container.querySelectorAll('[data-testid="guard-hook-row"]')).toHaveLength(2);
    const pills = Array.from(view.container.querySelectorAll('[data-testid="guard-terminal-pill"]')).map(
      (pill) => pill.textContent,
    );
    expect(pills).toEqual(['可用', '可用']);

    interact(() => {
      view.container.querySelector<HTMLButtonElement>('[data-testid="guard-refresh"]')?.click();
    });
    await waitFor(() => guard.mock.calls.length === 2);
    view.unmount();
  });

  it('shows an inactive posture and empty hook guidance without throwing', async () => {
    const api = {
      guard: async () =>
        report({
          autoReview: { active: false, mode: 'web', processCap: 'never', sandbox: 'read-only' },
          externalHooks: { files: [], hooks: [], notes: [] },
          terminal: { command: false, interactive: false },
        }),
    } as unknown as AgentApi;
    const view = mount(<GuardPanel api={api} sessionId="s-1" onClose={() => {}} />);

    await waitFor(() => view.container.querySelector('[data-testid="guard-auto-status"]') !== null);
    expect(view.container.querySelector('[data-testid="guard-auto-status"]')?.textContent).toBe('未启用');
    expect(view.container.textContent).toContain('没有发现外部 Hook 配置文件');
    expect(view.container.textContent).toContain('尚未声明 Hook。');
    const pills = Array.from(view.container.querySelectorAll('[data-testid="guard-terminal-pill"]')).map(
      (pill) => pill.textContent,
    );
    expect(pills).toEqual(['不可用', '不可用']);
    view.unmount();
  });

  it('recovers from a failed load through the retry control', async () => {
    const guard = vi
      .fn()
      .mockRejectedValueOnce(new Error('guard route failed'))
      .mockResolvedValueOnce(report());
    const api = { guard } as unknown as AgentApi;
    const view = mount(<GuardPanel api={api} sessionId="s-1" onClose={() => {}} />);

    await waitFor(() => view.container.querySelector('[role="alert"]') !== null);
    expect(view.container.textContent).toContain('guard route failed');
    interact(() => {
      view.container.querySelector<HTMLButtonElement>('.hs-guard-retry')?.click();
    });
    await waitFor(() => view.container.querySelector('[data-testid="guard-auto-status"]') !== null);
    expect(guard).toHaveBeenCalledTimes(2);
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
    view.unmount();
  });

  it('explains when a client has no guard endpoint', async () => {
    const api = {} as AgentApi;
    const onClose = vi.fn();
    const view = mount(<GuardPanel api={api} sessionId="s-1" onClose={onClose} />);

    await waitFor(() => view.container.querySelector('[role="alert"]') !== null);
    expect(view.container.textContent).toContain('当前客户端不支持读取护栏状态');
    const close = view.container.querySelector<HTMLButtonElement>('.hs-guard-close');
    interact(() => close?.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });
});