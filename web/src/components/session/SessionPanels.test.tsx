import { describe, expect, it, vi } from 'vitest';
import type { AgentApi } from '../../api/core/client';
import type { SessionGuardReport } from '../../api/control/guard';
import { interact, mount, waitFor } from '../../test/render';
import { SessionHeader } from './SessionHeader';
import { SessionUtilities } from './SessionUtilities';

const guard: SessionGuardReport = {
  sessionId: 's-1',
  autoReview: { active: true, mode: 'auto', processCap: 'never', sandbox: 'full-access' },
  externalHooks: { files: [], hooks: [], notes: [] },
  terminal: { command: true, interactive: true },
};

const api = {
  guard: vi.fn(async () => guard),
  events: vi.fn(async () => ({
    sessionId: 's-1',
    from: 1,
    to: 1,
    lastSeq: 1,
    events: [{ v: 1, seq: 1, id: 'a1', ts: 1730000000000, session: 's-1', type: 'session/start', payload: {} }],
    nextAfter: 1,
  })),
} as unknown as AgentApi;

describe('session guard and inspector entry points', () => {
  it('exposes both tools in the header and calls their open callbacks', () => {
    const onOpenGuard = vi.fn();
    const onOpenInspector = vi.fn();
    const view = mount(
      <SessionHeader
        title="会话"
        status="live"
        workbench="general"
        packs={[]}
        model="m"
        switching={false}
        switchError={null}
        rightOpen
        onToggleRight={() => {}}
        onSwitch={() => {}}
        onOpenGuard={onOpenGuard}
        onOpenInspector={onOpenInspector}
        onBack={() => {}}
      />,
    );
    const guardButton = view.container.querySelector<HTMLButtonElement>('[data-testid="session-open-guard"]');
    const inspectorButton = view.container.querySelector<HTMLButtonElement>('[data-testid="session-open-inspector"]');
    expect(guardButton?.textContent).toContain('护栏');
    expect(inspectorButton?.textContent).toContain('检查器');
    interact(() => guardButton?.click());
    interact(() => inspectorButton?.click());
    expect(onOpenGuard).toHaveBeenCalledTimes(1);
    expect(onOpenInspector).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('routes the guard panel through the utility drawer', async () => {
    const view = mount(
      <SessionUtilities
        api={api}
        sessionId="s-1"
        workspace="/work"
        panel="guard"
        goal={null}
        onGoalChanged={() => {}}
        onClose={() => {}}
      />,
    );
    await waitFor(() => view.container.querySelector('[data-testid="guard-panel"]') !== null);
    expect(view.container.querySelector('[role="dialog"]')?.getAttribute('aria-label')).toBe('护栏与审查');
    expect(api.guard).toHaveBeenCalledWith('s-1');
    view.unmount();
  });

  it('routes the session inspector through the utility drawer', async () => {
    const view = mount(
      <SessionUtilities
        api={api}
        sessionId="s-1"
        workspace="/work"
        panel="inspector"
        goal={null}
        onGoalChanged={() => {}}
        onClose={() => {}}
      />,
    );
    await waitFor(() => view.container.querySelector('[data-testid="inspector-list"]') !== null);
    expect(view.container.querySelector('[role="dialog"]')?.getAttribute('aria-label')).toBe('会话检查器');
    expect(api.events).toHaveBeenCalledWith('s-1', 0, 200, Number.MAX_SAFE_INTEGER, undefined);
    view.unmount();
  });
});