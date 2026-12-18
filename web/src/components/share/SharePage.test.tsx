import { afterEach, describe, expect, it, vi } from 'vitest';
import { interact, mount, waitFor, type Mounted } from '../../test/render';
import type { PublicShareSnapshot } from '../../api/control/periphery';

const api = vi.hoisted(() => ({
  getPublicShare: vi.fn(),
  postPublicShareMessage: vi.fn(),
}));

vi.mock('../../api/control/periphery', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../api/control/periphery')>();
  return {
    ...actual,
    getPublicShare: api.getPublicShare,
    postPublicShareMessage: api.postPublicShareMessage,
  };
});

import { SharePage } from './SharePage';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
  api.getPublicShare.mockReset();
  api.postPublicShareMessage.mockReset();
});

function snapshot(overrides: Partial<PublicShareSnapshot> = {}): PublicShareSnapshot {
  return {
    tier: 'view',
    readOnly: true,
    canChat: false,
    share: {
      id: 'sh_1',
      sessionId: 's1',
      label: '',
      tier: 'view',
      readOnly: true,
      canChat: false,
      createdAt: 1,
      expiresAt: 999,
      revoked: false,
      expired: false,
      url: '/api/shares/tok',
    },
    sessionTitle: 'Shared demo',
    events: [{ seq: 2, type: 'assistant/message', text: 'hello from share' }],
    lastSeq: 2,
    servedAt: 10,
    ...overrides,
  };
}

describe('SharePage', () => {
  it('renders a view-tier snapshot without a composer', async () => {
    api.getPublicShare.mockResolvedValue(snapshot());
    live = mount(<SharePage token="tok" />);
    await waitFor(() => live!.container.querySelector('[data-testid="share-page-events"]') !== null);

    expect(live.container.textContent).toContain('Shared demo');
    expect(live.container.textContent).toContain('hello from share');
    expect(live.container.querySelector('form')).toBeNull();
    expect(api.getPublicShare).toHaveBeenCalledWith('tok');
  });

  it('offers a composer on chat-tier shares and posts the message', async () => {
    api.getPublicShare.mockResolvedValue(snapshot({ tier: 'chat', readOnly: false, canChat: true }));
    api.postPublicShareMessage.mockResolvedValue({ accepted: true, seq: 3 });
    live = mount(<SharePage token="tok" />);
    await waitFor(() => live!.container.querySelector('form') !== null);

    const textarea = live.container.querySelector('textarea');
    interact(() => {
      if (textarea === null) return;
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
      setter?.call(textarea, 'a public reply');
      textarea.dispatchEvent(new Event('input', { bubbles: true }));
    });
    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('form button')?.click();
    });
    await waitFor(() => api.postPublicShareMessage.mock.calls.length > 0);

    expect(api.postPublicShareMessage).toHaveBeenCalledWith('tok', 'a public reply');
  });

  it('stops polling and explains an expired link', async () => {
    api.getPublicShare.mockRejectedValue(Object.assign(new Error('gone'), { status: 410 }));
    live = mount(<SharePage token="tok" />);
    await waitFor(() => live!.container.querySelector('[data-testid="share-page-expired"]') !== null);
    expect(live.container.textContent).toContain('过期');
  });

  it('reports a revoked or unknown link as missing', async () => {
    api.getPublicShare.mockRejectedValue(Object.assign(new Error('not found'), { status: 404 }));
    live = mount(<SharePage token="tok" />);
    await waitFor(() => live!.container.querySelector('[data-testid="share-page-missing"]') !== null);
  });
});