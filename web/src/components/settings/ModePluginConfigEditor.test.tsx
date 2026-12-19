// The graphical editor for a mode's plugins.json: load a card per external
// plugin, reject malformed JSON client-side, and send config/env/narrowed
// permissions through the workbenches seam.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { interact, mount, typeInto, waitFor, type Mounted } from '../../test/render';
import { setWorkbenchesClient } from '../../api/workspace/workbenches';
import type { AgentClient } from '../../api/core/client';
import type { WorkbenchPluginsConfig, WorkbenchPluginsDraft } from '../../api/core/types';
import { ModePluginConfigEditor } from './ModePluginConfigEditor';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
  setWorkbenchesClient(null);
});

function initialConfig(): WorkbenchPluginsConfig {
  return {
    slug: 'creator',
    path: '/data/workbenches/creator/plugins.json',
    plugins: [
      {
        id: 'weather',
        name: 'weather',
        description: 'show the forecast',
        status: 'ready',
        version: '0.2.0',
        declaredPermissions: ['network', 'read_env'],
        permissions: ['network'],
        config: { units: 'metric' },
        env: { WEATHER_KEY: 'old' },
      },
    ],
  };
}

function stubClient(overrides: Partial<AgentClient> = {}): {
  client: AgentClient;
  saves: WorkbenchPluginsDraft[];
} {
  const saves: WorkbenchPluginsDraft[] = [];
  const client = {
    workbenchPlugins: vi.fn(async () => initialConfig()),
    saveWorkbenchPlugins: vi.fn(async (_slug: string, draft: WorkbenchPluginsDraft) => {
      saves.push(draft);
      return {
        ...initialConfig(),
        plugins: initialConfig().plugins.map((plugin) => ({
          ...plugin,
          config: draft.plugins[0]?.config ?? plugin.config,
          env: draft.plugins[0]?.env ?? plugin.env,
          permissions: draft.plugins[0]?.permissions ?? null,
        })),
      };
    }),
    ...overrides,
  } as unknown as AgentClient;
  setWorkbenchesClient(client);
  return { client, saves };
}

function byTestId<T extends HTMLElement>(root: HTMLElement, id: string): T {
  const found = root.querySelector<T>(`[data-testid="${id}"]`);
  if (found === null) throw new Error(`missing test id ${id}`);
  return found;
}

function button(root: HTMLElement, label: string): HTMLButtonElement {
  const found = Array.from(root.querySelectorAll('button')).find(
    (node) => (node.textContent ?? '').trim() === label,
  );
  if (found === undefined) throw new Error(`no button: ${label}`);
  return found;
}

describe('ModePluginConfigEditor', () => {
  it('renders a card per external plugin and rejects malformed JSON before saving', async () => {
    const { client, saves } = stubClient();
    live = mount(<ModePluginConfigEditor slug="creator" name="创造模式" onBack={() => {}} />);
    await waitFor(() => live !== null && live.container.querySelector('[data-testid="mode-plugins-card"]') !== null);

    const container = live.container;
    expect(container.textContent).toContain('weather');
    expect(container.textContent).toContain('/data/workbenches/creator/plugins.json');
    const config = byTestId<HTMLTextAreaElement>(container, 'mode-plugins-config-weather');
    expect(config.value).toContain('"metric"');

    interact(() => typeInto(config, '{not json'));
    interact(() => button(container, '保存插件配置').click());
    await waitFor(() => byTestId(container, 'mode-plugins-error') !== null);
    expect(byTestId(container, 'mode-plugins-error').textContent).toContain('不是合法 JSON');
    expect(saves).toHaveLength(0);
    expect(client.saveWorkbenchPlugins).not.toHaveBeenCalled();
  });

  it('saves parsed config, env rows and narrowed permissions', async () => {
    const { saves } = stubClient();
    const back = vi.fn();
    live = mount(<ModePluginConfigEditor slug="creator" name="创造模式" onBack={back} />);
    await waitFor(() => live !== null && live.container.querySelector('[data-testid="mode-plugins-card"]') !== null);

    const container = live.container;
    const config = byTestId<HTMLTextAreaElement>(container, 'mode-plugins-config-weather');
    interact(() => typeInto(config, '{"units":"imperial","days":3}'));
    const envValue = byTestId<HTMLInputElement>(container, 'mode-plugins-env-value-weather-0');
    interact(() => typeInto(envValue, 'new-key'));
    interact(() => byTestId<HTMLInputElement>(container, 'mode-plugins-permission-weather-read_env').click());
    interact(() => button(container, '保存插件配置').click());

    await waitFor(() => container.querySelector('[data-testid="mode-plugins-notice"]') !== null);
    expect(byTestId(container, 'mode-plugins-notice').textContent).toContain('已保存插件配置');
    expect(saves).toHaveLength(1);
    expect(saves[0]).toEqual({
      plugins: [
        {
          id: 'weather',
          config: { units: 'imperial', days: 3 },
          env: { WEATHER_KEY: 'new-key' },
          permissions: ['network', 'read_env'],
        },
      ],
    });

    interact(() => button(container, '返回').click());
    expect(back).toHaveBeenCalledTimes(1);
  });

  it('shows an empty-mode hint when the mode lists no external plugins', async () => {
    stubClient({
      workbenchPlugins: vi.fn(async () => ({
        slug: 'chat',
        path: '/data/workbenches/chat/plugins.json',
        plugins: [],
      })),
    });
    live = mount(<ModePluginConfigEditor slug="chat" name="聊天模式" onBack={() => {}} />);
    await waitFor(() => live !== null && live.container.textContent!.includes('还没有外部插件'));
    expect(live.container.querySelector('[data-testid="mode-plugins-card"]')).toBeNull();
    expect(live.container.querySelector('[data-testid="mode-plugins-save"]')).toBeNull();
  });
});