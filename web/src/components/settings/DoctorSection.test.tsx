import { afterEach, describe, expect, it, vi } from 'vitest';
import type { HaijiaweClient } from '../../api/core/client';
import type { DoctorReport } from '../../api/control/doctor';
import { flush, interact, mount, waitFor, type Mounted } from '../../test/render';
import { DoctorSection } from './DoctorSection';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

function report(overrides: Partial<DoctorReport> = {}): DoctorReport {
  return {
    version: '0.4.0',
    os: 'windows',
    arch: 'x86_64',
    rustVersion: 'rustc 1.85.0',
    configPath: 'C:\\Users\\test\\.haijiawe\\config.json',
    workspace: 'C:\\work',
    durationMs: 55,
    checks: [
      { name: 'model', status: 'ok', detail: 'HTTP 200', hint: '' },
      { name: 'mcp', status: 'skip', detail: 'not configured', hint: 'install one' },
    ],
    ...overrides,
  };
}

function client(answer: Promise<DoctorReport>): HaijiaweClient {
  return { doctor: vi.fn(() => answer) } as unknown as HaijiaweClient;
}

describe('DoctorSection', () => {
  it('renders every check with its own verdict, including SKIP', async () => {
    live = mount(<DoctorSection client={client(Promise.resolve(report()))} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-doctor-checks"]') !== null);

    const rows = [...live.container.querySelectorAll<HTMLElement>('[data-testid="settings-doctor-check"]')];
    expect(rows).toHaveLength(2);
    expect(rows[0]?.dataset.status).toBe('ok');
    expect(rows[0]?.textContent).toContain('model');
    expect(rows[1]?.dataset.status).toBe('skip');
    expect(rows[1]?.textContent).toContain('install one');
    expect(live.container.querySelector('[data-testid="settings-doctor-summary"]')?.textContent).toContain('1');
  });

  it('keeps the last report visible when a re-check fails', async () => {
    const doctor = vi
      .fn<HaijiaweClient['doctor']>()
      .mockResolvedValueOnce(report())
      .mockRejectedValueOnce(new Error('连接被重置'));
    live = mount(<DoctorSection client={{ doctor } as unknown as HaijiaweClient} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-doctor-checks"]') !== null);

    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('[data-testid="settings-doctor-run"]')?.click();
    });
    await waitFor(() => live!.container.querySelector('[data-testid="settings-doctor-error"]') !== null);

    expect(live.container.querySelector('[data-testid="settings-doctor-error"]')?.textContent).toContain('连接被重置');
    // The old rows are still the last thing actually observed; hiding them would
    // turn a failed refresh into "there was never a report".
    expect(live.container.querySelector('[data-testid="settings-doctor-checks"]')).not.toBeNull();
  });

  it('does not paint an empty report as success', async () => {
    live = mount(<DoctorSection client={client(Promise.resolve(report({ checks: [] })))} />);
    await waitFor(() => live!.container.querySelector('[data-testid="settings-doctor-empty"]') !== null);
    expect(live.container.querySelector('[data-testid="settings-doctor-checks"]')).toBeNull();
    await flush();
  });
});
