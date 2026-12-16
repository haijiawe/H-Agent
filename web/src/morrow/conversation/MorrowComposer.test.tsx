
// 输入区的两条行为：权限/计划跟随会话，slash 命令不发到服务端；模型与推理
// 等级是 DSH 的两级菜单。MorrowComposer 是**强制受控**的（value 必填），
// 所以测试要自己持有草稿：直接对 textarea dispatchEvent 改不动它的值，
// 只有 onChange 回到外层 state 才真的进入下一帧。
import { useState } from 'react';
import type { JSX } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { MorrowComposer, type MorrowComposerProps } from './MorrowComposer';
import type { InboxReport } from '../../api/control/inbox';
import { interact, mount, typeInto, waitFor } from '../../test/render';

function Harness(props: Omit<MorrowComposerProps, 'value' | 'onChange'>): JSX.Element {
  const [draft, setDraft] = useState('');
  return <MorrowComposer {...props} value={draft} onChange={setDraft} />;
}

function base(overrides: Partial<Omit<MorrowComposerProps, 'value' | 'onChange'>> = {}) {
  return {
    onSend: () => Promise.resolve(true),
    onStop: () => Promise.resolve(true),
    disabled: false,
    running: false,
    model: 'deepseek-v4',
    mode: '默认',
    permission: '每次询问',
    ...overrides,
  };
}

function catalogue() {
  return {
    ok: true,
    provider: 'openai',
    account: '',
    status: 200,
    latencyMs: 3,
    models: [
      {
        id: 'deepseek-v4',
        name: 'DeepSeek V4',
        contextWindowTokens: 1_000_000,
        maxOutputTokens: 128_000,
        reasoning: true,
        reasoningEfforts: ['low', 'high'],
        capabilities: ['tools', 'reasoning'],
        configured: true,
      },
      {
        id: 'glm-5.3-flash',
        name: 'GLM 5.3 Flash',
        contextWindowTokens: 200_000,
        maxOutputTokens: 32_000,
        reasoning: false,
        reasoningEfforts: [],
        capabilities: ['tools'],
        configured: false,
      },
    ],
    truncated: false,
    message: 'ok',
  };
}

function modelApi() {
  return {
    onLoadModels: vi.fn(async () => catalogue()),
    onSelectModel: vi.fn(async (model: string) => ({
      model,
      runtime: true,
      message: `已切换到 ${model}`,
    })),
  };
}

const PRESETS = [
  { value: 'read-only', name: 'read-only', sandbox: 'read-only', approve: 'web' },
  { value: 'workspace-write', name: 'workspace-write', sandbox: 'workspace-write', approve: 'web' },
  { value: 'danger-full-access', name: 'danger-full-access', sandbox: 'full-access', approve: 'never' },
] as const;

describe('MorrowComposer', () => {
  it('shows the session permission and keeps plan off the bar until enabled', () => {
    const view = mount(<Harness {...base({ permission: '工作区内修改' })} />);
    const permission = view.container.querySelector<HTMLButtonElement>('[data-testid="morrow-composer-permission"]');
    expect(permission?.textContent).toContain('工作区内修改');
    expect(view.container.querySelector('.mo-composer-plan-chip')).toBeNull();
    if (permission === null) throw new Error('missing permission trigger');
    interact(() => permission.click());
    expect(view.container.querySelector('.mo-permission-menu')?.textContent).toContain('工作区内修改');
    expect(view.container.querySelector('.mo-permission-menu')?.textContent).toContain('启动参数');
    view.unmount();
  });

  it('lists presets, marks the one in force, and gates full access behind the risk card', async () => {
    const onSelectPermission = vi.fn(async (_preset: string, _confirm?: boolean) => true);
    const view = mount(
      <Harness
        {...base({
          permission: '工作区内修改',
          permissionValue: 'workspace-write',
          permissionOptions: PRESETS,
          onSelectPermission,
        })}
      />,
    );
    const trigger = view.container.querySelector<HTMLButtonElement>('[data-testid="morrow-composer-permission"]');
    if (trigger === null) throw new Error('missing permission trigger');
    interact(() => trigger.click());

    const rows = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-permission-option'));
    expect(rows.map((row) => row.getAttribute('data-mode'))).toEqual([
      'read-only',
      'workspace-write',
      'danger-full-access',
    ]);
    expect(rows[0]?.textContent).toContain('仅可查看');
    expect(rows[1]?.textContent).toContain('工作区内修改');
    expect(rows[2]?.textContent).toContain('完全权限');
    // DSH's Menu rows carry the glyph and label only; the description lives in
    // the trigger title and the option title, not in the row body.
    expect(view.container.querySelector('.mo-permission-option-desc')).toBeNull();
    const current = view.container.querySelector('.mo-permission-option.is-current');
    expect(current?.getAttribute('data-mode')).toBe('workspace-write');

    interact(() => rows[2]?.click());
    const dialog = view.container.querySelector('.mo-risk-dialog');
    expect(dialog?.textContent).toContain('确认启用完全权限？');
    expect(view.container.querySelector('.mo-risk-close')?.getAttribute('aria-label')).toBe('关闭');
    const enable = view.container.querySelector<HTMLButtonElement>('.mo-risk-confirm');
    expect(enable?.disabled).toBe(true);
    const ack = view.container.querySelector<HTMLInputElement>('.mo-risk-ack input');
    if (ack === null) throw new Error('missing risk acknowledgement');
    interact(() => ack.click());
    await waitFor(() => view.container.querySelector<HTMLButtonElement>('.mo-risk-confirm')?.disabled === false);
    interact(() => view.container.querySelector<HTMLButtonElement>('.mo-risk-confirm')?.click());
    await waitFor(() => onSelectPermission.mock.calls.length > 0);
    expect(onSelectPermission).toHaveBeenCalledWith('danger-full-access', true);
    await waitFor(() => view.container.querySelector('.mo-risk-dialog') === null);
    view.unmount();
  });

  it('switches to read-only without a risk card', async () => {
    const onSelectPermission = vi.fn(async (_preset: string, _confirm?: boolean) => true);
    const view = mount(
      <Harness
        {...base({
          permission: '工作区内修改',
          permissionValue: 'workspace-write',
          permissionOptions: PRESETS,
          onSelectPermission,
        })}
      />,
    );
    const trigger = view.container.querySelector<HTMLButtonElement>('[data-testid="morrow-composer-permission"]');
    if (trigger === null) throw new Error('missing permission trigger');
    interact(() => trigger.click());
    const onlyRead = view.container.querySelector<HTMLButtonElement>('.mo-permission-option[data-mode="read-only"]');
    if (onlyRead === null) throw new Error('missing read-only row');
    interact(() => onlyRead.click());
    await waitFor(() => onSelectPermission.mock.calls.length > 0);
    expect(onSelectPermission).toHaveBeenCalledWith('read-only', false);
    expect(view.container.querySelector('.mo-risk-dialog')).toBeNull();
    view.unmount();
  });

  it('closes the risk card on Escape without writing a row', async () => {
    const onSelectPermission = vi.fn(async (_preset: string, _confirm?: boolean) => true);
    const view = mount(
      <Harness
        {...base({
          permission: '工作区内修改',
          permissionValue: 'workspace-write',
          permissionOptions: PRESETS,
          onSelectPermission,
        })}
      />,
    );
    const trigger = view.container.querySelector<HTMLButtonElement>('[data-testid="morrow-composer-permission"]');
    if (trigger === null) throw new Error('missing permission trigger');
    interact(() => trigger.click());
    const full = view.container.querySelector<HTMLButtonElement>('.mo-permission-option[data-mode="danger-full-access"]');
    if (full === null) throw new Error('missing full access row');
    interact(() => full.click());
    const dialog = view.container.querySelector('.mo-risk-dialog');
    expect(dialog?.getAttribute('aria-modal')).toBe('true');
    interact(() => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    await waitFor(() => view.container.querySelector('.mo-risk-dialog') === null);
    expect(onSelectPermission).not.toHaveBeenCalled();
    view.unmount();
  });

  it('closes on the preset already in force without writing a row', async () => {
    const onSelectPermission = vi.fn(async (_preset: string, _confirm?: boolean) => true);
    const view = mount(
      <Harness
        {...base({
          permission: '工作区内修改',
          permissionValue: 'workspace-write',
          permissionOptions: PRESETS,
          onSelectPermission,
        })}
      />,
    );
    const trigger = view.container.querySelector<HTMLButtonElement>('[data-testid="morrow-composer-permission"]');
    if (trigger === null) throw new Error('missing permission trigger');
    interact(() => trigger.click());
    const current = view.container.querySelector<HTMLButtonElement>('.mo-permission-option.is-current');
    if (current === null) throw new Error('missing current row');
    interact(() => current.click());
    expect(onSelectPermission).not.toHaveBeenCalled();
    expect(view.container.querySelector('.mo-permission-menu')).toBeNull();
    view.unmount();
  });

  it('opens the live model catalogue and switches the chosen id', async () => {
    const api = modelApi();
    const onSelectEffort = vi.fn(async (level: string) => ({
      model: 'deepseek-v4',
      effort: level,
      applied: true,
      message: 'ok',
    }));
    const view = mount(
      <Harness
        {...base({
          ...api,
          effort: 'medium',
          effortSupported: true,
          onSelectEffort,
        })}
      />,
    );
    const trigger = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="morrow-model-picker"]',
    );
    if (trigger === null) throw new Error('missing model picker');
    await waitFor(() => (trigger.textContent ?? '').includes('DeepSeek V4'));
    interact(() => trigger.click());
    const modelCell = view.container.querySelector<HTMLButtonElement>('.mo-model-cell');
    if (modelCell === null) throw new Error('missing model cell');
    interact(() => modelCell.click());
    await waitFor(
      () => view.container.querySelector('[data-testid="morrow-model-option-glm-5.3-flash"]') !== null,
    );
    const option = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="morrow-model-option-glm-5.3-flash"]',
    );
    if (option === null) throw new Error('missing model option');
    interact(() => option.click());
    await waitFor(() => api.onSelectModel.mock.calls.length > 0);
    expect(api.onSelectModel).toHaveBeenCalledWith('glm-5.3-flash');
    expect(api.onLoadModels).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('does not send a slash command to the server', async () => {
    const onSend = vi.fn(() => Promise.resolve(true));
    const view = mount(<Harness {...base({ onSend })} />);
    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '/help');
    await waitFor(() => view.container.querySelector('form') !== null);
    interact(() => view.container.querySelector('form')?.requestSubmit());
    await waitFor(() => view.container.querySelector('.composer-notice') !== null);
    expect(onSend).not.toHaveBeenCalled();
    view.unmount();
  });

  it('sends an ordinary line to onSend', async () => {
    const onSend = vi.fn((text: string) => Promise.resolve(text !== ''));
    const view = mount(<Harness {...base({ onSend })} />);
    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '你好');
    interact(() => view.container.querySelector('form')?.requestSubmit());
    await waitFor(() => onSend.mock.calls.length > 0);
    // 外壳只透传文本：附件列表与 plan 标志是 H composer 的概念。
    expect(onSend.mock.calls[0]?.[0]).toBe('你好');
    view.unmount();
  });

  it('offers real workspace paths for @ and inserts a resolved file mention', async () => {
    const onSearchPaths = vi.fn(async (query: string) => ({
      query,
      entries: [
        { path: 'web/src/morrow/conversation/MorrowComposer.tsx', name: 'MorrowComposer.tsx', kind: 'file' as const },
        { path: 'web/src/morrow', name: 'morrow', kind: 'dir' as const },
      ],
      visited: 12,
      truncated: false,
    }));
    const view = mount(<Harness {...base({ onSearchPaths })} />);
    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '看下 @MorrowComposer');
    await waitFor(() => view.container.querySelector('.mo-composer-mention') !== null);
    await waitFor(() => onSearchPaths.mock.calls.length > 0);
    expect(onSearchPaths).toHaveBeenLastCalledWith('MorrowComposer');
    const rows = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-composer-mention-item'));
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining('MorrowComposer.tsx'),
      expect.stringContaining('morrow'),
    ]);

    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    await waitFor(() => (input.value ?? '').includes('@[MorrowComposer.tsx](file:web/src/morrow/conversation/MorrowComposer.tsx)'));
    expect(view.container.querySelector('.mo-composer-mention')).toBeNull();
    view.unmount();
  });

  it('offers past conversations for @ and inserts a session mention', async () => {
    const onSearchPaths = vi.fn(async (query: string) => ({
      query,
      entries: [],
      visited: 0,
      truncated: false,
    }));
    const view = mount(
      <Harness
        {...base({
          onSearchPaths,
          mentionSessions: [
            { id: 's_abc', title: '修复设置页' },
            { id: 's_def', title: '权限选择器' },
          ],
        })}
      />,
    );
    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '接着 @修复');
    await waitFor(() => view.container.querySelector('[data-mention-kind="session"]') !== null);
    const rows = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-composer-mention-item'));
    expect(rows.map((row) => row.textContent)).toEqual([expect.stringContaining('修复设置页')]);

    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    await waitFor(() => (input.value ?? '').includes('@[修复设置页](session:s_abc)'));
    view.unmount();
  });

  it('changes the reasoning level from the composer without a restart', async () => {
    const api = modelApi();
    const onSelectEffort = vi.fn(async (level: string) => ({
      model: 'deepseek-v4',
      effort: level,
      applied: true,
      message: `思考强度已改为 ${level}；下一条消息生效`,
    }));
    const view = mount(
      <Harness
        {...base({
          ...api,
          effort: 'medium',
          effortSupported: true,
          onSelectEffort,
        })}
      />,
    );
    const trigger = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="morrow-model-picker"]',
    );
    if (trigger === null) throw new Error('missing model picker');
    await waitFor(() => (trigger.textContent ?? '').includes('Medium'));
    interact(() => trigger.click());
    const effortCell = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="morrow-model-effort-cell"]',
    );
    if (effortCell === null) throw new Error('missing effort cell');
    expect(effortCell.textContent).toContain('Medium');
    interact(() => effortCell.click());
    const high = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="morrow-model-effort-high"]',
    );
    if (high === null) throw new Error('missing high option');
    interact(() => high.click());
    await waitFor(() => onSelectEffort.mock.calls.length > 0);
    expect(onSelectEffort).toHaveBeenCalledWith('high');
    view.unmount();
  });

  it('does not render the effort control on a wire without the field', async () => {
    const api = modelApi();
    const view = mount(
      <Harness
        {...base({
          ...api,
          effortSupported: false,
          onSelectEffort: vi.fn(async () => ({
            model: 'deepseek-v4',
            effort: '',
            applied: true,
            message: 'ok',
          })),
        })}
      />,
    );
    const trigger = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="morrow-model-picker"]',
    );
    if (trigger === null) throw new Error('missing model picker');
    await waitFor(() => (trigger.textContent ?? '').includes('DeepSeek V4'));
    expect(view.container.querySelector('.mo-model-trigger-effort')).toBeNull();
    interact(() => trigger.click());
    expect(view.container.querySelector('[data-testid="morrow-model-effort-cell"]')).toBeNull();
    view.unmount();
  });

  it('opens the + menu and runs a command without sending it', async () => {
    const onSend = vi.fn(() => Promise.resolve(true));
    const view = mount(<Harness {...base({ onSend })} />);
    const plus = view.container.querySelector<HTMLButtonElement>('.mo-composer-plus');
    if (plus === null) throw new Error('missing plus');
    interact(() => plus.click());
    const menu = view.container.querySelector('.mo-command-menu');
    expect(menu).not.toBeNull();
    expect(menu?.textContent).toContain('计划模式');
    expect(menu?.textContent).not.toContain('/plan');
    const help = Array.from(view.container.querySelectorAll<HTMLButtonElement>('[role="option"]'))
      .find((node) => node.textContent?.includes('/help'));
    if (help === undefined) throw new Error('missing /help menu item');
    interact(() => help.click());
    await waitFor(() => view.container.querySelector('.composer-notice') !== null);
    expect(onSend).not.toHaveBeenCalled();
    expect(view.container.querySelector('.mo-command-menu')).toBeNull();
    view.unmount();
  });

  it('queues a line while running and sends it when the turn ends', async () => {
    const onSend = vi.fn(() => Promise.resolve(true));
    const onSendRich = vi.fn(() => Promise.resolve(true));

    function DraftHarness(props: QueueProps): JSX.Element {
      const [draft, setDraft] = useState('');
      return <MorrowComposer {...props} value={draft} onChange={setDraft} />;
    }
    type QueueProps = Omit<MorrowComposerProps, 'value' | 'onChange'>;

    const view = mount(<DraftHarness {...base({ onSend, onSendRich, running: true })} />);
    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '下一句');
    interact(() => view.container.querySelector('form')?.requestSubmit());
    await waitFor(() => view.container.querySelector('[data-testid="morrow-composer-queue"]') !== null);
    expect(onSendRich).not.toHaveBeenCalled();
    expect(view.container.querySelector('[data-testid="morrow-composer-queue"]')?.textContent).toContain('下一句');

    view.rerender(<DraftHarness {...base({ onSend, onSendRich, running: false })} />);
    await waitFor(() => onSendRich.mock.calls.length > 0);
    const sent = onSendRich.mock.calls[0] as unknown as [string, unknown[], boolean];
    expect(sent[0]).toBe('下一句');
    expect(onSend).not.toHaveBeenCalled();
    await waitFor(() => view.container.querySelector('[data-testid="morrow-composer-queue"]') === null);
    view.unmount();
  });

  it('routes the host path with the plan flag and attachments', async () => {
    const onSend = vi.fn(() => Promise.resolve(true));
    const onSendRich = vi.fn(() => Promise.resolve(true));
    const view = mount(<Harness {...base({ onSend, onSendRich })} />);
    const plus = view.container.querySelector<HTMLButtonElement>('.mo-composer-plus');
    if (plus === null) throw new Error('missing plus');
    interact(() => plus.click());
    const planItem = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-command-item'))
      .find((node) => (node.textContent ?? '').includes('计划模式'));
    if (planItem === undefined) throw new Error('missing plan command');
    interact(() => planItem.click());
    expect(view.container.querySelector('.mo-composer-plan-chip')).not.toBeNull();
    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '按计划走');
    interact(() => view.container.querySelector('form')?.requestSubmit());
    await waitFor(() => onSendRich.mock.calls.length > 0);
    const call = onSendRich.mock.calls[0] as unknown as [string, unknown[], boolean];
    expect(call[0]).toBe('按计划走');
    expect(call[1]).toEqual([]);
    expect(call[2]).toBe(true);
    expect(onSend).not.toHaveBeenCalled();
    view.unmount();
  });

  it('opens the model seat from the + command menu', async () => {
    const api = modelApi();
    const view = mount(
      <Harness {...base({ ...api, effort: 'medium', effortSupported: true })} />,
    );
    const plus = view.container.querySelector<HTMLButtonElement>('.mo-composer-plus');
    if (plus === null) throw new Error('missing plus');
    interact(() => plus.click());
    const modelItem = Array.from(view.container.querySelectorAll<HTMLButtonElement>('.mo-command-item'))
      .find((node) => (node.textContent ?? '').includes('模型'));
    if (modelItem === undefined) throw new Error('missing model command');
    interact(() => modelItem.click());
    await waitFor(() => view.container.querySelector('.mo-model-menu') !== null);
    expect(view.container.querySelector('.mo-model-cell')?.textContent).toContain('模型');
    view.unmount();
  });

  it('routes /model and /permission to their menus instead of the server', async () => {
    const onSend = vi.fn(() => Promise.resolve(true));
    const api = modelApi();
    const modelView = mount(
      <Harness {...base({ ...api, onSend, permission: '工作区内修改' })} />,
    );
    const modelInput = modelView.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (modelInput === null) throw new Error('missing input');
    typeInto(modelInput, '/model');
    await waitFor(() => modelView.container.querySelector('.mo-composer-slash') !== null);
    const modelRow = Array.from(modelView.container.querySelectorAll<HTMLButtonElement>('#morrow-composer-slash-menu [role="option"]'))
      .find((node) => node.textContent?.includes('/model'));
    if (modelRow === undefined) throw new Error('missing /model row');
    interact(() => modelRow.click());
    await waitFor(() => modelView.container.querySelector('.mo-model-menu') !== null);
    expect(onSend).not.toHaveBeenCalled();
    modelView.unmount();

    const permissionView = mount(
      <Harness
        {...base({
          onSend,
          permission: '工作区内修改',
          permissionValue: 'workspace-write',
          permissionOptions: PRESETS,
          onSelectPermission: vi.fn(async () => true),
        })}
      />,
    );
    const permissionInput = permissionView.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (permissionInput === null) throw new Error('missing input');
    typeInto(permissionInput, '/permission');
    await waitFor(() => permissionView.container.querySelector('.mo-composer-slash') !== null);
    const permissionRow = Array.from(permissionView.container.querySelectorAll<HTMLButtonElement>('#morrow-composer-slash-menu [role="option"]'))
      .find((node) => node.textContent?.includes('/permission'));
    if (permissionRow === undefined) throw new Error('missing /permission row');
    interact(() => permissionRow.click());
    await waitFor(() => permissionView.container.querySelector('.mo-permission-menu') !== null);
    expect(permissionView.container.querySelector('.mo-permission-menu')?.textContent).toContain('仅可查看');
    expect(onSend).not.toHaveBeenCalled();
    permissionView.unmount();
  });

  it('uses Ctrl+Enter as DSH steer while plain Enter queues', async () => {
    const onSendRich = vi.fn(() => Promise.resolve(true));
    const onSteer = vi.fn(() => Promise.resolve(true));
    const view = mount(
      <Harness {...base({ onSendRich, onSteer, running: true })} />,
    );
    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '插话');
    interact(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'Enter',
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      }));
    });
    await waitFor(() => onSteer.mock.calls.length > 0);
    expect(onSteer).toHaveBeenCalledWith('插话');
    expect(onSendRich).not.toHaveBeenCalled();
    view.unmount();
  });

  it('shows the attached queue dock and edits, removes, or steers a row', async () => {
    const onSendRich = vi.fn(() => Promise.resolve(true));
    const onSteer = vi.fn(() => Promise.resolve(true));
    const view = mount(
      <Harness {...base({ onSendRich, onSteer, running: true })} />,
    );
    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '第一条');
    interact(() => view.container.querySelector('form')?.requestSubmit());
    await waitFor(() => (view.container.querySelector('[data-testid="morrow-composer-queue"]')?.textContent ?? '').includes('第一条'));
    typeInto(input, '第二条');
    interact(() => view.container.querySelector('form')?.requestSubmit());
    await waitFor(() => (view.container.querySelector('[data-testid="morrow-composer-queue"]')?.textContent ?? '').includes('2 条排队消息'));
    const dock = view.container.querySelector('[data-testid="morrow-composer-queue"]');
    if (dock === null) throw new Error('missing queue dock');
    expect(dock.querySelector('.mo-queue-list')?.hasAttribute('hidden')).toBe(true);

    const head = dock.querySelector<HTMLButtonElement>('.mo-queue-head');
    if (head === null) throw new Error('missing queue header');
    interact(() => head.click());
    expect(dock.querySelectorAll('.mo-queue-row').length).toBe(2);

    const edit = dock.querySelector<HTMLButtonElement>('[aria-label="编辑排队消息"]');
    if (edit === null) throw new Error('missing queue edit');
    interact(() => edit.click());
    const editor = dock.querySelector<HTMLInputElement>('.mo-queue-editor-input');
    if (editor === null) throw new Error('missing queue editor');
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
      setter?.call(editor, '改过的第一条');
      editor.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const save = dock.querySelector<HTMLButtonElement>('[aria-label="保存排队消息"]');
    if (save === null) throw new Error('missing queue save');
    interact(() => save.click());
    await waitFor(() => (dock.textContent ?? '').includes('改过的第一条'));

    const steer = dock.querySelector<HTMLButtonElement>('[aria-label="插话发送"]');
    if (steer === null) throw new Error('missing queue steer');
    interact(() => steer.click());
    await waitFor(() => onSteer.mock.calls.length > 0);
    expect(onSteer).toHaveBeenCalledWith('改过的第一条');
    view.unmount();
  });

  it('backs the live queue dock with the durable inbox rather than local state', async () => {
    let report: InboxReport = {
      nextTurn: [{ id: 'q1', text: '第一条', source: 'web' }],
      nextStep: [],
      lastSeq: 1,
      paused: false,
    };
    const api = {
      inbox: vi.fn(async () => report),
      editInbox: vi.fn(async (_sessionId: string, id: string, text: string) => {
        report = {
          ...report,
          nextTurn: report.nextTurn.map((item) => (item.id === id ? { ...item, text } : item)),
        };
        return { id, seq: 2 };
      }),
      cancelInbox: vi.fn(async (_sessionId: string, id: string) => {
        report = { ...report, nextTurn: report.nextTurn.filter((item) => item.id !== id) };
        return { id, cancelled: true, seq: 3 };
      }),
      steerInbox: vi.fn(async (_sessionId: string, id: string) => {
        const moved = report.nextTurn.filter((item) => item.id === id);
        report = {
          ...report,
          nextTurn: report.nextTurn.filter((item) => item.id !== id),
          nextStep: [...report.nextStep, ...moved],
        };
        return { id, seq: 4 };
      }),
    };
    const onQueueMessage = vi.fn(async (text: string) => {
      report = {
        ...report,
        nextTurn: [...report.nextTurn, { id: 'q2', text, source: 'web' }],
      };
      return true;
    });
    const view = mount(
      <Harness
        {...base({
          running: true,
          onQueueMessage,
          inboxApi: api as unknown as import('../../api/core/client').HaijiaweApi,
          inboxSessionId: 's1',
        })}
      />,
    );
    await waitFor(() => (view.container.querySelector('[data-testid="morrow-composer-queue"]')?.textContent ?? '').includes('第一条'));

    const input = view.container.querySelector<HTMLTextAreaElement>('.composer-input');
    if (input === null) throw new Error('missing input');
    typeInto(input, '第二条');
    interact(() => view.container.querySelector('form')?.requestSubmit());
    await waitFor(() => onQueueMessage.mock.calls.length > 0);
    await waitFor(() => (view.container.querySelector('[data-testid="morrow-composer-queue"]')?.textContent ?? '').includes('2 条排队消息'));

    const dock = view.container.querySelector('[data-testid="morrow-composer-queue"]');
    if (dock === null) throw new Error('missing queue dock');
    interact(() => dock.querySelector<HTMLButtonElement>('.mo-queue-head')?.click());
    interact(() => dock.querySelector<HTMLButtonElement>('[aria-label="编辑排队消息"]')?.click());
    const editor = dock.querySelector<HTMLInputElement>('.mo-queue-editor-input');
    if (editor === null) throw new Error('missing queue editor');
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
      setter?.call(editor, '改过的第一条');
      editor.dispatchEvent(new Event('input', { bubbles: true }));
    });
    interact(() => dock.querySelector<HTMLButtonElement>('[aria-label="保存排队消息"]')?.click());
    await waitFor(() => api.editInbox.mock.calls.length > 0);
    await waitFor(() => (dock.textContent ?? '').includes('改过的第一条'));

    interact(() => dock.querySelector<HTMLButtonElement>('[aria-label="插话发送"]')?.click());
    await waitFor(() => api.steerInbox.mock.calls.length > 0);
    expect(api.steerInbox).toHaveBeenCalledWith('s1', 'q1');
    await waitFor(() => api.inbox.mock.calls.length >= 3);

    const remove = dock.querySelector<HTMLButtonElement>('[aria-label="删除排队消息"]');
    if (remove === null) throw new Error('missing queue remove');
    interact(() => remove.click());
    await waitFor(() => api.cancelInbox.mock.calls.length > 0);
    view.unmount();
  });
});
