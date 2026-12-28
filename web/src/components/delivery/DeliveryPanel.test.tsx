import { describe, expect, it, vi } from 'vitest';
import { DeliveryPanel } from './DeliveryPanel';
import type {
  CiRerunRequest,
  CiStatus,
  DeliveryReport,
  GithubCredentialStatus,
} from '../../api/delivery/delivery';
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
    manifest: '.h-agent/environment.json',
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
    await flush();
    expect(publish).not.toHaveBeenCalled();
    const confirm = container.querySelector<HTMLButtonElement>('[data-testid="publish-confirm-submit"]');
    expect(confirm).not.toBeNull();
    interact(() => confirm!.click());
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
    await flush();
    expect(publish).not.toHaveBeenCalled();
    const confirm = container.querySelector<HTMLButtonElement>('[data-testid="publish-confirm-submit"]');
    expect(confirm).not.toBeNull();
    interact(() => confirm!.click());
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

  it('loads CI state, shows the review queue, and reruns only after confirmation', async () => {
    const load = vi.fn(async () => ciStatus());
    const rerun = vi.fn(async (_session: string, request: CiRerunRequest) => ({
      repo: request.repo,
      runId: request.runId,
      failedOnly: request.failedOnly === true,
      accepted: true,
    }));
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{ session: 's' }}
        sessionId="s"
        ci={{ load, rerun }}
      />,
    );
    typeInto(container.querySelector<HTMLInputElement>('[data-testid="ci-repo"]')!, 'owner/repo');
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-refresh"]')!.click());
    await waitFor(() => container.querySelector('[data-testid="ci-state"]') !== null);
    expect(load).toHaveBeenCalledWith('s', { repo: 'owner/repo' });
    expect(container.textContent).toContain('success');
    expect(container.textContent).toContain('#7 Fix CI');
    expect(container.textContent).toContain('alice');
    expect(container.textContent).toContain('build');
    expect(container.textContent).toContain('42');

    const rerunButton = container.querySelector<HTMLButtonElement>('[data-testid="ci-rerun-42"]');
    expect(rerunButton).not.toBeNull();
    interact(() => rerunButton!.click());
    expect(container.querySelector('[data-testid="ci-rerun-confirm"]')).not.toBeNull();
    expect(rerun).not.toHaveBeenCalled();
    const submit = container.querySelector<HTMLButtonElement>('[data-testid="ci-rerun-submit"]');
    expect(submit).not.toBeNull();
    interact(() => submit!.click());
    await waitFor(() => container.textContent?.includes('已请求重跑 #42') === true);
    expect(rerun).toHaveBeenCalledWith('s', {
      repo: 'owner/repo',
      runId: 42,
      failedOnly: true,
      confirm: true,
    });
    expect(container.querySelector('[data-testid="ci-rerun-confirm"]')).toBeNull();
    unmount();
  });

  it('keeps a CI rerun failure visible without closing the confirmation', async () => {
    const load = vi.fn(async () => ciStatus());
    const rerun = vi.fn(async () => {
      throw new Error('github_ci: HTTP 403');
    });
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{ session: 's' }}
        sessionId="s"
        ci={{ load, rerun }}
      />,
    );
    typeInto(container.querySelector<HTMLInputElement>('[data-testid="ci-repo"]')!, 'owner/repo');
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-refresh"]')!.click());
    await waitFor(() => container.querySelector('[data-testid="ci-state"]') !== null);
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-rerun-42"]')!.click());
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-rerun-submit"]')!.click());
    await waitFor(() => container.textContent?.includes('github_ci: HTTP 403') === true);
    expect(container.querySelector('[data-testid="ci-rerun-confirm"]')).not.toBeNull();
    expect(container.textContent).toContain('重跑失败');
    unmount();
  });

  it('submits PR reviews, comments, and merges only after confirmation', async () => {
    const load = vi.fn(async () => ciStatus());
    const rerun = vi.fn(async () => ({
      repo: 'owner/repo',
      runId: 42,
      failedOnly: false,
      accepted: true,
    }));
    const review = vi.fn(async (_session: string, request: { repo: string; pr: number }) => ({
      action: 'review',
      repo: request.repo,
      pr: request.pr,
      state: 'APPROVED',
      url: 'https://example.test/review/1',
      sha: '',
      message: '',
    }));
    const comment = vi.fn(async (_session: string, request: { repo: string; pr: number }) => ({
      action: 'comment',
      repo: request.repo,
      pr: request.pr,
      state: 'created',
      url: 'https://example.test/comment/1',
      sha: '',
      message: '',
    }));
    const merge = vi.fn(async (_session: string, request: { repo: string; pr: number }) => ({
      action: 'merge',
      repo: request.repo,
      pr: request.pr,
      state: 'merged',
      url: 'https://example.test/pr/7',
      sha: 'abc123def4567890',
      message: 'Pull Request successfully merged',
    }));
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{ session: 's' }}
        sessionId="s"
        ci={{ load, rerun, review, comment, merge }}
      />,
    );
    typeInto(container.querySelector<HTMLInputElement>('[data-testid="ci-repo"]')!, 'owner/repo');
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-refresh"]')!.click());
    await waitFor(() => container.querySelector('[data-testid="ci-state"]') !== null);

    const event = container.querySelector<HTMLSelectElement>('[data-testid="ci-review-event"]')!;
    interact(() => {
      event.value = 'request-changes';
      event.dispatchEvent(new Event('change', { bubbles: true }));
    });
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-review-open"]')!.click());
    expect(container.querySelector('[data-testid="ci-action-confirm"]')).toBeNull();
    expect(container.textContent).toContain('请先填写评审或评论内容');
    expect(review).not.toHaveBeenCalled();

    typeInto(container.querySelector<HTMLTextAreaElement>('[data-testid="ci-action-body"]')!, 'please add tests');
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-review-open"]')!.click());
    expect(container.querySelector('[data-testid="ci-action-confirm"]')).not.toBeNull();
    expect(review).not.toHaveBeenCalled();
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-action-submit"]')!.click());
    await waitFor(() => container.textContent?.includes('已提交评审：APPROVED') === true);
    expect(review).toHaveBeenCalledWith('s', {
      repo: 'owner/repo',
      pr: 7,
      event: 'request-changes',
      body: 'please add tests',
      confirm: true,
    });
    await waitFor(() => container.querySelector('[data-testid="ci-action-confirm"]') === null);

    typeInto(container.querySelector<HTMLTextAreaElement>('[data-testid="ci-action-body"]')!, 'thanks');
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-comment-open"]')!.click());
    expect(comment).not.toHaveBeenCalled();
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-action-submit"]')!.click());
    await waitFor(() => container.textContent?.includes('已发表评论。') === true);
    expect(comment).toHaveBeenCalledWith('s', {
      repo: 'owner/repo',
      pr: 7,
      body: 'thanks',
      confirm: true,
    });
    await waitFor(() => container.querySelector('[data-testid="ci-action-confirm"]') === null);

    const method = container.querySelector<HTMLSelectElement>('[data-testid="ci-merge-method"]')!;
    interact(() => {
      method.value = 'squash';
      method.dispatchEvent(new Event('change', { bubbles: true }));
    });
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-merge-open"]')!.click());
    expect(container.querySelector('[data-testid="ci-action-confirm"]')?.textContent).toContain('压缩合并');
    expect(merge).not.toHaveBeenCalled();
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-action-submit"]')!.click());
    await waitFor(() => container.textContent?.includes('合并结果：merged') === true);
    expect(merge).toHaveBeenCalledWith('s', {
      repo: 'owner/repo',
      pr: 7,
      method: 'squash',
      confirm: true,
    });
    expect(container.querySelector('[data-testid="ci-action-confirm"]')).toBeNull();
    unmount();
  });

  it('keeps a PR action confirmation open and shows the error when GitHub rejects it', async () => {
    const load = vi.fn(async () => ciStatus());
    const rerun = vi.fn(async () => ({
      repo: 'owner/repo',
      runId: 42,
      failedOnly: false,
      accepted: true,
    }));
    const review = vi.fn(async () => {
      throw new Error('github_ci: HTTP 403');
    });
    const { container, unmount } = mount(
      <DeliveryPanel
        report={{ session: 's' }}
        sessionId="s"
        ci={{ load, rerun, review }}
      />,
    );
    typeInto(container.querySelector<HTMLInputElement>('[data-testid="ci-repo"]')!, 'owner/repo');
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-refresh"]')!.click());
    await waitFor(() => container.querySelector('[data-testid="ci-state"]') !== null);
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-review-open"]')!.click());
    expect(review).not.toHaveBeenCalled();
    interact(() => container.querySelector<HTMLButtonElement>('[data-testid="ci-action-submit"]')!.click());
    await waitFor(() => container.textContent?.includes('github_ci: HTTP 403') === true);
    expect(container.querySelector('[data-testid="ci-action-confirm"]')).not.toBeNull();
    expect(container.textContent).toContain('操作失败');
    expect(container.textContent).not.toContain('已提交评审');
    unmount();
  });
});

function ciStatus(): CiStatus {
  return {
    repo: 'owner/repo',
    reference: 'main',
    sha: 'abc123def4567890',
    branch: 'main',
    state: 'success',
    legacyState: 'success',
    checks: [
      {
        source: 'check-runs',
        name: 'build',
        status: 'completed',
        conclusion: 'success',
        url: 'https://example.test/check/1',
        startedAt: '2026-12-29T00:00:00Z',
        completedAt: '2026-12-29T00:01:00Z',
      },
    ],
    checksTruncated: false,
    runs: [
      {
        id: 42,
        name: 'CI',
        event: 'push',
        status: 'completed',
        conclusion: 'failure',
        branch: 'master',
        headSha: 'abc123def4567890',
        url: 'https://example.test/run/42',
        createdAt: '2026-12-29T00:00:00Z',
        updatedAt: '2026-12-29T00:01:00Z',
      },
    ],
    pr: {
      number: 7,
      title: 'Fix CI',
      state: 'open',
      draft: false,
      merged: false,
      url: 'https://example.test/pr/7',
      branch: 'fix/ci',
      base: 'master',
      requested: ['bob'],
      reviews: [{ author: 'alice', state: 'APPROVED', submittedAt: '2026-12-29T00:02:00Z' }],
    },
    fetchedAt: 1_700_000_000_000,
  };
}
