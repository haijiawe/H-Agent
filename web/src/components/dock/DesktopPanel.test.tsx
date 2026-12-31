import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../api/core/client';
import type { DesktopState } from '../../api/workspace/desktop';
import { interact, mount, waitFor, type Mounted } from '../../test/render';
import { DesktopPanel } from './DesktopPanel';

let live: Mounted | null = null;
let originalCreate: typeof URL.createObjectURL | undefined;
let originalRevoke: typeof URL.revokeObjectURL | undefined;

const STATE: DesktopState = {
  width: 1920,
  height: 1080,
  monitors: [{ index: 0, primary: true, x: 0, y: 0, width: 1920, height: 1080 }],
  pointer: { x: 120, y: 240, action: 'click', atMs: 5 },
  drag: {
    fromX: 100,
    fromY: 200,
    toX: 300,
    toY: 400,
    button: 'left',
    progress: 0.5,
    active: true,
    startedMs: 1,
    updatedMs: 5,
  },
};

beforeEach(() => {
  originalCreate = URL.createObjectURL;
  originalRevoke = URL.revokeObjectURL;
  Object.defineProperty(URL, 'createObjectURL', {
    configurable: true,
    value: vi.fn(() => 'blob:desktop-frame'),
  });
  Object.defineProperty(URL, 'revokeObjectURL', {
    configurable: true,
    value: vi.fn(),
  });
});

afterEach(() => {
  live?.unmount();
  live = null;
  if (originalCreate === undefined) {
    delete (URL as unknown as { createObjectURL?: unknown }).createObjectURL;
  } else {
    Object.defineProperty(URL, 'createObjectURL', { configurable: true, value: originalCreate });
  }
  if (originalRevoke === undefined) {
    delete (URL as unknown as { revokeObjectURL?: unknown }).revokeObjectURL;
  } else {
    Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, value: originalRevoke });
  }
});

describe('DesktopPanel', () => {
  it('shows the unavailable note when the process has no preview route', () => {
    live = mount(<DesktopPanel api={{}} />);
    expect(live.container.querySelector('[data-testid="desktop-unavailable"]')).not.toBeNull();
    expect(live.container.textContent).toContain('当前会话没有桌面投屏');
  });

  it('treats a 501 from the server as unavailable, not as a retry loop', async () => {
    const desktopState = vi.fn(async () => {
      throw new ApiError('not_implemented', 'desktop preview is not available', 501);
    });
    live = mount(<DesktopPanel api={{ desktopState }} />);
    await waitFor(
      () => live?.container.querySelector('[data-testid="desktop-unavailable"]') !== null,
    );
    expect(desktopState).toHaveBeenCalledTimes(1);
  });

  it('draws the frame and the pointer/drag overlay from polled state', async () => {
    const desktopState = vi.fn(async () => STATE);
    const desktopFrame = vi.fn(async () => new Blob(['BM'], { type: 'image/bmp' }));
    live = mount(<DesktopPanel api={{ desktopState, desktopFrame }} />);

    await waitFor(
      () =>
        live?.container.querySelector('[data-testid="desktop-frame"]') !== null &&
        live?.container.querySelector('[data-testid="desktop-pointer"]') !== null,
    );

    const container = live.container;
    expect(container.querySelector('[data-testid="desktop-size"]')?.textContent).toBe(
      '1920 × 1080',
    );
    expect(container.querySelector('[data-testid="desktop-frame"]')?.getAttribute('src')).toBe(
      'blob:desktop-frame',
    );
    expect(container.querySelector('[data-testid="desktop-pointer"]')?.getAttribute('transform')).toBe(
      'translate(120 240) scale(4)',
    );
    expect(container.querySelector('[data-testid="desktop-click-pulse"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="desktop-drag"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="desktop-overlay"]')?.getAttribute('viewBox')).toBe(
      '0 0 1920 1080',
    );
  });

  it('switches monitors and maps the overlay into the selected virtual rectangle', async () => {
    const multi: DesktopState = {
      width: 2560,
      height: 1440,
      monitors: [
        { index: 0, primary: false, x: -1920, y: 0, width: 1920, height: 1080 },
        { index: 1, primary: true, x: 0, y: 0, width: 2560, height: 1440 },
      ],
      pointer: { x: 120, y: 240, action: 'move', atMs: 5 },
      drag: null,
    };
    const desktopState = vi.fn(async () => multi);
    const desktopFrame = vi.fn(async (_monitor?: number) => new Blob(['BM'], { type: 'image/bmp' }));
    live = mount(<DesktopPanel api={{ desktopState, desktopFrame }} />);

    await waitFor(
      () =>
        live?.container.querySelector('[data-testid="desktop-monitor-select"]') !== null &&
        live?.container.querySelector('[data-testid="desktop-overlay"]') !== null,
    );
    const container = live.container;
    const select = container.querySelector(
      '[data-testid="desktop-monitor-select"]',
    ) as HTMLSelectElement;
    expect(select.value).toBe('1');
    expect(container.querySelector('[data-testid="desktop-size"]')?.textContent).toBe(
      '2560 × 1440',
    );
    expect(container.querySelector('[data-testid="desktop-overlay"]')?.getAttribute('viewBox')).toBe(
      '0 0 2560 1440',
    );
    await waitFor(() => desktopFrame.mock.calls.at(-1)?.[0] === 1);
    expect(desktopFrame).toHaveBeenLastCalledWith(1);

    interact(() => {
      select.value = '0';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });

    await waitFor(
      () =>
        container.querySelector('[data-testid="desktop-overlay"]')?.getAttribute('viewBox') ===
        '-1920 0 1920 1080',
    );
    expect(container.querySelector('[data-testid="desktop-size"]')?.textContent).toBe(
      '1920 × 1080',
    );
    await waitFor(() => desktopFrame.mock.calls.at(-1)?.[0] === 0);
    expect(desktopFrame).toHaveBeenLastCalledWith(0);
  });

  it('shows a non-permanent error and keeps the panel usable', async () => {
    const desktopState = vi.fn(async () => {
      throw new ApiError('internal', 'BitBlt failed', 500);
    });
    live = mount(<DesktopPanel api={{ desktopState }} />);
    await waitFor(
      () => live?.container.querySelector('[data-testid="desktop-state-error"]') !== null,
    );
    expect(live.container.textContent).toContain('BitBlt failed');
    expect(live.container.querySelector('[data-testid="desktop-unavailable"]')).toBeNull();
  });
});