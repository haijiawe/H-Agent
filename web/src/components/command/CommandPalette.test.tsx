import { describe, expect, it, vi } from 'vitest';
import { mount, interact, typeInto, waitFor } from '../../test/render';
import type { SearchHit, SessionSummary } from '../../api/core/protocol';
import { CommandPalette, ShortcutsDialog } from './CommandPalette';

const NOW = Date.UTC(2026, 11, 2, 8, 0, 0);

function session(id: string, title: string): SessionSummary {
  return {
    id,
    title,
    createdAt: NOW,
    updatedAt: NOW,
    status: 'idle',
    lastSeq: 1,
    turns: 0,
    workspace: 'D:\\h',
    model: 'default',
  };
}

function props(overrides: Partial<Parameters<typeof CommandPalette>[0]> = {}) {
  return {
    open: true,
    sessions: [session('s-one', 'Fix login'), session('s-two', 'Write docs')],
    activeId: 's-one',
    onClose: vi.fn(),
    onOpenSession: vi.fn(),
    onNew: vi.fn(),
    onSettings: vi.fn(),
    onOpenHost: vi.fn(),
    onToggleSidebar: vi.fn(),
    onOpenPlan: vi.fn(),
    onOpenChanges: vi.fn(),
    onOpenShortcuts: vi.fn(),
    searchAll: vi.fn(() => Promise.resolve({ hits: [] })),
    ...overrides,
  };
}

describe('CommandPalette', () => {
  it('lists actions and recent sessions, and runs the clicked action', () => {
    const p = props();
    const view = mount(<CommandPalette {...p} />);
    expect(view.container.textContent).toContain('新建会话');
    expect(view.container.textContent).toContain('Fix login');
    const newButton = [...view.container.querySelectorAll<HTMLButtonElement>('.cmdk-item')]
      .find((node) => node.textContent?.includes('新建会话'));
    interact(() => newButton?.click());
    expect(p.onClose).toHaveBeenCalled();
    expect(p.onNew).toHaveBeenCalled();
    view.unmount();
  });

  it('puts a distinct age on identical session titles', () => {
    const now = Date.now();
    const p = props({
      sessions: [
        { ...session('s-one', ''), updatedAt: now - 5 * 60_000 },
        { ...session('s-two', ''), updatedAt: now - 2 * 3_600_000 },
      ],
    });
    const view = mount(<CommandPalette {...p} />);
    const details = [...view.container.querySelectorAll('.cmdk-item-detail')].map(
      (node) => node.textContent ?? '',
    );
    expect(details).toHaveLength(2);
    expect(details[0]).toContain('·');
    expect(details[0]).toContain('D:\\h');
    expect(details[0]).not.toBe(details[1]);
    view.unmount();
  });

  it('filters local sessions by workspace and model, not only title', async () => {
    const p = props();
    const view = mount(<CommandPalette {...p} />);
    const input = view.container.querySelector<HTMLInputElement>('.cmdk-input');
    expect(input).not.toBeNull();
    typeInto(input as HTMLInputElement, 'default');
    expect(view.container.textContent).toContain('Fix login');
    expect(view.container.textContent).toContain('Write docs');
    typeInto(input as HTMLInputElement, 'nothing');
    await waitFor(() => (view.container.textContent ?? '').includes('没有匹配的命令、会话或消息'));
    view.unmount();
  });

  it('debounces message search and opens the hit session', async () => {
    const hit: SearchHit = {
      sessionId: 's-two', seq: 9, title: 'Write docs', snippet: 'the missing paragraph',
      type: 'assistant/message', turn: 1,
    };
    const searchAll = vi.fn(() => Promise.resolve({ hits: [hit] }));
    const p = props({ searchAll });
    const view = mount(<CommandPalette {...p} />);
    const input = view.container.querySelector<HTMLInputElement>('.cmdk-input');
    typeInto(input as HTMLInputElement, 'missing');
    await waitFor(() => (view.container.textContent ?? '').includes('the missing paragraph'));
    expect(searchAll).toHaveBeenCalledTimes(1);
    expect(searchAll).toHaveBeenCalledWith('missing');
    const hitButton = [...view.container.querySelectorAll<HTMLButtonElement>('.cmdk-item')]
      .find((node) => node.textContent?.includes('the missing paragraph'));
    interact(() => hitButton?.click());
    expect(p.onOpenSession).toHaveBeenCalledWith('s-two');
    view.unmount();
  });

  it('arrow keys move the active row and Enter runs it', () => {
    const p = props();
    const view = mount(<CommandPalette {...p} />);
    const input = view.container.querySelector<HTMLInputElement>('.cmdk-input') as HTMLInputElement;
    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    });
    const active = view.container.querySelector('.cmdk-item-active');
    expect(active?.textContent).toContain('打开设置');
    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    expect(p.onSettings).toHaveBeenCalled();
    view.unmount();
  });

  it('Escape closes the overlay', () => {
    const p = props();
    const view = mount(<CommandPalette {...p} />);
    const input = view.container.querySelector<HTMLInputElement>('.cmdk-input') as HTMLInputElement;
    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(p.onClose).toHaveBeenCalled();
    view.unmount();
  });

  it('renders nothing when closed', () => {
    const view = mount(<CommandPalette {...props({ open: false })} />);
    expect(view.container.querySelector('.cmdk-dialog')).toBeNull();
    view.unmount();
  });
});

describe('ShortcutsDialog', () => {
  it('lists only the combinations the app actually handles', () => {
    const view = mount(<ShortcutsDialog open onClose={() => undefined} />);
    const text = view.container.textContent ?? '';
    expect(text).toContain('CtrlK');
    expect(text).toContain('AltN');
    expect(text).toContain('CtrlB');
    expect(text).not.toContain('CtrlN');
    view.unmount();
  });

  it('takes Escape itself so the layer underneath stays open', () => {
    const onClose = vi.fn();
    const underneath = vi.fn();
    document.addEventListener('keydown', underneath);
    const view = mount(<ShortcutsDialog open onClose={onClose} />);
    interact(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    document.removeEventListener('keydown', underneath);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(underneath).not.toHaveBeenCalled();
    view.unmount();
  });
});
