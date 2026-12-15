import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HaijiaweClient } from '../../api/core/client';
import type { IndexReport } from '../../api/core/index';
import { interact, mount, waitFor, type Mounted } from '../../test/render';
import { IndexSection } from './IndexSection';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

function report(overrides: Partial<IndexReport> = {}): IndexReport {
  return {
    available: true,
    db: 'C:\\Users\\test\\.haijiawe\\index.db',
    mode: 'read-only',
    stats: { sessions: 7, events: 91, bytes: 4096 },
    message: '',
    ...overrides,
  };
}

describe('IndexSection', () => {
  it('renders the totals and the index path it actually read', async () => {
    const client = {
      indexStats: vi.fn(() => Promise.resolve(report())),
      rebuildIndex: vi.fn(),
    } as unknown as HaijiaweClient;
    live = mount(<IndexSection client={client} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-index-summary"]') !== null);

    const summary = live.container.querySelector('[data-testid="settings-index-summary"]')?.textContent ?? '';
    expect(summary).toContain('7');
    expect(summary).toContain('91');
    expect(summary).toContain('4096');
    expect(live.container.textContent).toContain('index.db');
    expect(live.container.querySelector('[data-testid="settings-index-mode"]')?.textContent).toContain('只读');
  });

  it('offers a rebuild when the file does not exist, and shows the rebuilt totals', async () => {
    const client = {
      indexStats: vi.fn(() => Promise.resolve(report({ available: false, mode: '', stats: null }))),
      rebuildIndex: vi.fn(() =>
        Promise.resolve(report({ mode: 'rebuilt', stats: { sessions: 8, events: 100, bytes: 8192 } })),
      ),
    } as unknown as HaijiaweClient;
    live = mount(<IndexSection client={client} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-index-missing"]') !== null);

    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('[data-testid="settings-index-rebuild"]')?.click();
    });
    await waitFor(() => live!.container.querySelector('[data-testid="settings-index-rebuilt"]') !== null);

    expect(client.rebuildIndex).toHaveBeenCalledTimes(1);
    expect(live.container.textContent).toContain('8');
    expect(live.container.textContent).toContain('100');
    expect(live.container.querySelector('[data-testid="settings-index-summary"]')?.textContent).toContain('8192');
  });

  it('does not paint a read failure as a missing index', async () => {
    const client = {
      indexStats: vi.fn<HaijiaweClient['indexStats']>().mockRejectedValue(new Error('connection reset')),
      rebuildIndex: vi.fn(),
    } as unknown as HaijiaweClient;
    live = mount(<IndexSection client={client} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-index-error"]') !== null);

    expect(live.container.querySelector('[data-testid="settings-index-missing"]')).toBeNull();
    expect(live.container.querySelector('[data-testid="settings-index-error"]')?.textContent).toContain(
      'connection reset',
    );
  });

  it('keeps the last totals visible when a rebuild fails', async () => {
    const rebuild = vi.fn<HaijiaweClient['rebuildIndex']>().mockRejectedValue(new Error('database is locked'));
    const client = {
      indexStats: vi.fn(() => Promise.resolve(report())),
      rebuildIndex: rebuild,
    } as unknown as HaijiaweClient;
    live = mount(<IndexSection client={client} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-index-summary"]') !== null);

    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('[data-testid="settings-index-rebuild"]')?.click();
    });
    await waitFor(() => live!.container.querySelector('[data-testid="settings-index-error"]') !== null);

    expect(live.container.querySelector('[data-testid="settings-index-error"]')?.textContent).toContain(
      'database is locked',
    );
    // A failed rebuild is not a reason to erase what the last successful read saw.
    expect(live.container.querySelector('[data-testid="settings-index-summary"]')).not.toBeNull();
  });
});
