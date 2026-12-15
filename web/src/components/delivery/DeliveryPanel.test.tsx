import { describe, expect, it, vi } from 'vitest';
import { DeliveryPanel } from './DeliveryPanel';
import type { DeliveryReport, GithubCredentialStatus } from '../../api/delivery/delivery';
import { flush, interact, mount, typeInto, waitFor } from '../../test/render';

function credential(saved: boolean): GithubCredentialStatus {
  return {
    available: true,
    saved,
    backend: 'windows-credential-manager',
    note: saved ? 'saved' : 'no token',
  };
}

function verify(overrides: Partial<NonNullable<DeliveryReport['verify']>> = {}) {
  return {
    recordedAt: 1_700_000_000_000,
    workspace: '/w',
    manifest: '.haijiawe/environment.json',
    sandbox: 'workspace-write',
    dryRun: false,
    passed: 1,
    total: 2,
    commands: [
      {
        kind: 'test',
        command: 'cargo test',
        status: 'pass',
        exitCode: 0,
        code: '',
        durationMs: 12,
        output: '',
        truncated: false,
      },
      {
        kind: 'lint',
        command: 'cargo clippy',
        status: 'fail',
        exitCode: 1,
        code: 'tool_failed',
        durationMs: 34,
        output: 'warning: something',
        truncated: false,
      },
    ],
    ...overrides,
  };
}

describe('DeliveryPanel', () => {
  it('says nothing has been recorded instead of showing an empty pass', () => {
    const { container, unmount } = mount(
      <DeliveryPanel report={{ session: 's' }} sessionId="s" />,
    );
    expect(container.textContent).toContain('交付检查');
    expect(container.textContent).toContain('还没有记录');
    expect(container.textContent).not.toContain('passed');
    unmount();
  });

  it('shows the recorded verify counts and each command', () => {
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{ session: 's', verify: verify() }}
        sessionId="s"
      />,
    );
    expect(container.textContent).toContain('1/2 passed');
    expect(container.textContent).toContain('cargo test');
    expect(container.textContent).toContain('pass (0)');
    expect(container.textContent).toContain('fail (1)');
    unmount();
  });

  it('shows a PR draft without pretending it was published', () => {
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{
          session: 's',
          pullRequest: {
            recordedAt: 1_700_000_000_000,
            title: 'Add delivery panel',
            markdown: '# Add delivery panel',
            git: {
              repo: 'owner/repo',
              branch: 'feat/delivery',
              head: 'abc123',
              base: 'main',
              clean: true,
              changedFiles: 3,
            },
            publish: null,
          },
        }}
        sessionId="s"
      />,
    );
    expect(container.textContent).toContain('Add delivery panel');
    expect(container.textContent).toContain('feat/delivery');
    expect(container.textContent).not.toContain('已创建 PR');
    unmount();
  });

  it('keeps a read failure visible beside the panel', () => {
    const { container, unmount } = mount(
      <DeliveryPanel report={null} error="500 log_read_failed" sessionId="s" />,
    );
    expect(container.textContent).toContain('交付报告读取失败');
    expect(container.textContent).toContain('500 log_read_failed');
    unmount();
  });

  it('saves and removes one token without echoing it', async () => {
    const token = 'ghp_123456789012345678901234567890123456';
    const save = vi.fn(async () => credential(true));
    const remove = vi.fn(async () => credential(false));
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{ session: 's' }}
        sessionId="s"
        credential={{
          load: vi.fn(async () => credential(false)),
          save,
          remove,
        }}
      />,
    );
    await waitFor(() => container.textContent?.includes('未保存') === true);
    const input = container.querySelector<HTMLInputElement>(
      '[data-testid="github-token-input"]',
    );
    expect(input).not.toBeNull();
    typeInto(input!, token);
    interact(() => input!.closest('form')!.requestSubmit());
    await waitFor(() => container.textContent?.includes('已保存') === true);
    expect(save).toHaveBeenCalledWith(token);
    expect(container.textContent).not.toContain(token);
    expect(container.textContent).toContain('删除已保存凭据');

    const removeButton = [...container.querySelectorAll('button')].find((button) =>
      button.textContent?.includes('删除已保存凭据'),
    );
    interact(() => removeButton!.click());
    await waitFor(() => container.textContent?.includes('未保存') === true);
    expect(remove).toHaveBeenCalledTimes(1);
    unmount();
  });

  it('publishes with a saved credential when the token field is empty', async () => {
    const publish = vi.fn(async () => ({ session: 's', accepted: true, log: 'pr.log' }));
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{ session: 's' }}
        sessionId="s"
        publish={publish}
        credential={{
          load: vi.fn(async () => credential(true)),
          save: vi.fn(async () => credential(true)),
          remove: vi.fn(async () => credential(false)),
        }}
      />,
    );
    await waitFor(() => container.textContent?.includes('已保存') === true);
    const form = container.querySelector<HTMLFormElement>('[data-testid="publish-form"]');
    typeInto(form!.querySelector<HTMLInputElement>('input[placeholder="owner/name"]')!, 'owner/repo');
    interact(() => form!.requestSubmit());
    await waitFor(() => publish.mock.calls.length === 1);
    expect(publish).toHaveBeenCalledWith('s', {
      repo: 'owner/repo',
      base: 'main',
      draft: true,
    });
    unmount();
  });

  it('still accepts a one-request token when none is saved', async () => {
    const publish = vi.fn(async () => ({ session: 's', accepted: true, log: 'pr.log' }));
    const token = 'ghp_123456789012345678901234567890123456';
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{ session: 's' }}
        sessionId="s"
        publish={publish}
        credential={{
          load: vi.fn(async () => credential(false)),
          save: vi.fn(async () => credential(true)),
          remove: vi.fn(async () => credential(false)),
        }}
      />,
    );
    await waitFor(() => container.textContent?.includes('未保存') === true);
    const form = container.querySelector<HTMLFormElement>('[data-testid="publish-form"]');
    typeInto(form!.querySelector<HTMLInputElement>('input[placeholder="owner/name"]')!, 'owner/repo');
    typeInto(form!.querySelector<HTMLInputElement>('input[type="password"]')!, token);
    interact(() => form!.requestSubmit());
    await waitFor(() => publish.mock.calls.length === 1);
    expect(publish).toHaveBeenCalledWith('s', {
      repo: 'owner/repo',
      base: 'main',
      token,
      draft: true,
    });
    await flush();
    unmount();
  });
});
