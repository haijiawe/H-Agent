import { describe, expect, it, vi } from 'vitest';
import type { AgentClient } from '../api/core/client';
import {
  PluginRuntimeStore,
  clientAssetRevision,
  clientAssetUrl,
  isDockTabKey,
  parsePluginDockTabKey,
  pluginDockTabKey,
  type PluginContext,
} from './runtime';

function fakeApi(): AgentClient {
  return {
    baseUrl: 'http://127.0.0.1:1',
    callPlugin: vi.fn(async () => ({ output: '{"ok":true}', isError: false })),
    pluginRoute: vi.fn(async () => new Response('{}')),
    skills: vi.fn(async () => ({ roots: [], skills: [], warnings: [], skipped: [] })),
  } as unknown as AgentClient;
}

describe('plugin runtime extension points', () => {
  it('parses and validates plugin dock tab keys', () => {
    expect(pluginDockTabKey('subscription-hub', 'hub')).toBe('plugin:subscription-hub:hub');
    expect(parsePluginDockTabKey('plugin:subscription-hub:hub')).toEqual({
      plugin: 'subscription-hub',
      id: 'hub',
    });
    expect(parsePluginDockTabKey('files')).toBeNull();
    expect(parsePluginDockTabKey('plugin:no-id')).toBeNull();
    expect(isDockTabKey('plugin:subscription-hub:hub')).toBe(true);
    expect(isDockTabKey('files')).toBe(true);
    expect(isDockTabKey('plugin:bad id:hub')).toBe(false);
  });

  it('activates module exports and context registries, then unloads cleanly', async () => {
    const store = new PluginRuntimeStore();
    const api = fakeApi();
    const onChange = vi.fn();
    const events: Array<{ type: string; detail: unknown }> = [];
    const onOpen = (event: Event): void => {
      events.push({ type: 'open', detail: (event as CustomEvent).detail });
    };
    const onClose = (event: Event): void => {
      events.push({ type: 'close', detail: (event as CustomEvent).detail });
    };
    window.addEventListener('h-agent:open-dock-tab', onOpen);
    window.addEventListener('h-agent:close-dock-tab', onClose);
    let captured: PluginContext | null = null;
    let disposeSlot: (() => void) | null = null;

    await store.registerModule({ id: 'demo', name: 'Demo plugin', version: '2.0.0' }, api, {
      presets: [{ id: 'doctor', name: '排障', workbench: 'coding' }],
      widgets: [{ id: 'overview', title: '概览', render: () => null }],
      activate(ctx) {
        captured = ctx;
        disposeSlot = ctx.registerSlot('plugins.item', { id: 'row', render: () => null });
        ctx.registerSlot('tool.call.toolview', { id: 'probe', tool: 'probe_line', render: () => null });
        ctx.registerSlot('conversation.user.text', { id: 'user-text', render: () => null });
        ctx.registerSlot('conversation.input.model.options', { id: 'models', render: () => null });
        ctx.registerSlot('sidebar.right.pane.tab', { id: 'hub', label: '右栏', render: () => null });
        ctx.registerSlot('sidebar.right.pane.title', { id: 'hub-title', render: () => null });
        ctx.registerSlot('sidebar.right.tab.document', { id: 'doc', label: '文档', render: () => null });
        ctx.locale.register('ns', { zh: { hello: '你好 {name}' }, en: { hello: 'Hi {name}' } });
        ctx.modelDirectories.register({ id: 'lines', title: '线路模型', models: [{ id: 'm1', name: 'M1' }] });
        ctx.presets.register({ id: 'second', name: '第二预设', workbench: 'general' });
        ctx.planMode.register({ id: 'plan', label: '排障计划', onChange });
        ctx.codemode.register({
          id: 'probe',
          label: '线路探测',
          tools: ['probe_line'],
          run: async ({ input, sessionId }) => ({ input, sessionId, via: 'demo' }),
        });
        ctx.sidebarRight.openTab('hub', { props: { source: 'test' } });
      },
    });

    const snapshot = store.getSnapshot();
    expect(snapshot.contributions.map((item) => item.slot).sort()).toEqual([
      'conversation.input.model.options',
      'conversation.user.text',
      'plugins.item',
      'sidebar.right.pane.tab',
      'sidebar.right.pane.title',
      'sidebar.right.tab.document',
      'tool.call.toolview',
    ]);
    expect(snapshot.contributions.find((item) => item.slot === 'tool.call.toolview')?.tool).toBe('probe_line');
    expect(snapshot.modelDirectories).toHaveLength(1);
    expect(snapshot.modelDirectories[0]?.models[0]?.id).toBe('m1');
    expect(snapshot.presets.map((preset) => preset.key).sort()).toEqual([
      'plugin:demo:doctor',
      'plugin:demo:second',
    ]);
    expect(snapshot.widgets.map((widget) => widget.key)).toEqual(['plugin:demo:overview']);
    expect(snapshot.planModes).toHaveLength(1);
    expect(snapshot.codemodes).toHaveLength(1);
    expect(snapshot.openedTabs['plugin:demo:hub']).toEqual({ source: 'test' });
    expect(events).toEqual([
      { type: 'open', detail: { tab: 'plugin:demo:hub', props: { source: 'test' } } },
    ]);

    expect(captured).not.toBeNull();
    const ctx = captured as unknown as PluginContext;
    expect(ctx.locale.t('ns', 'hello', { name: '线路' })).toBe('你好 线路');
    expect(ctx.codemode.list()).toHaveLength(1);
    await expect(ctx.api.skills()).resolves.toEqual({ roots: [], skills: [], warnings: [], skipped: [] });

    store.setActiveSession('session-1');
    store.notifyPlanMode(true);
    expect(onChange).toHaveBeenCalledWith(true, { sessionId: 'session-1' });
    await expect(store.runCodemode('demo', 'probe', { id: 'longcat' })).resolves.toEqual({
      input: { id: 'longcat' },
      sessionId: 'session-1',
      via: 'demo',
    });

    // Without an active session the workspace bridge refuses instead of guessing.
    store.setActiveSession('');
    expect(() => ctx.remote.workspaceFiles.list()).toThrow('no active session');

    ctx.sidebarRight.closeTab('hub');
    expect(events.at(-1)).toEqual({ type: 'close', detail: { tab: 'plugin:demo:hub' } });

    // A single slot disposer removes only that contribution.
    (disposeSlot as unknown as () => void)();
    expect(store.getSnapshot().contributions.some((item) => item.slot === 'plugins.item')).toBe(false);

    await store.sync(api, []);
    const cleared = store.getSnapshot();
    expect(cleared.contributions).toEqual([]);
    expect(cleared.modelDirectories).toEqual([]);
    expect(cleared.presets).toEqual([]);
    expect(cleared.widgets).toEqual([]);
    expect(cleared.planModes).toEqual([]);
    expect(cleared.codemodes).toEqual([]);
    expect(cleared.openedTabs).toEqual({});

    store.notifyPlanMode(false);
    expect(onChange).toHaveBeenCalledTimes(1);
    window.removeEventListener('h-agent:open-dock-tab', onOpen);
    window.removeEventListener('h-agent:close-dock-tab', onClose);
  });

  it('revisions native client module and stylesheet urls, with a v1 fallback', () => {
    const current = {
      id: 'demo',
      version: '2.0.0',
      client: { entry: 'client.js', css: 'client.css', revision: 'r2' },
    };
    expect(clientAssetRevision(current)).toBe('r2');
    expect(clientAssetUrl('http://127.0.0.1:1', current, 'client.js')).toBe(
      'http://127.0.0.1:1/api/periphery/client/demo/client.js?v=r2',
    );
    expect(clientAssetUrl('http://127.0.0.1:1', current, 'client.css')).toBe(
      'http://127.0.0.1:1/api/periphery/client/demo/client.css?v=r2',
    );
    // Old v1 manifests have no client revision and still load through version fallback.
    const legacy = { id: 'legacy', version: '1.0.0', client: { entry: 'client.js' } };
    expect(clientAssetRevision(legacy)).toBe('1.0.0');
    expect(clientAssetUrl('http://127.0.0.1:1', legacy, 'client.js')).toBe(
      'http://127.0.0.1:1/api/periphery/client/legacy/client.js?v=1.0.0',
    );
    const unversioned = { id: 'bare', client: { entry: 'client.js' } };
    expect(clientAssetUrl('http://127.0.0.1:1', unversioned, 'client.js')).toBe(
      'http://127.0.0.1:1/api/periphery/client/bare/client.js',
    );
  });

  it('unloads the previous generation when a same-entry client revision changes', async () => {
    const store = new PluginRuntimeStore();
    const api = fakeApi();
    let disposed = 0;
    await store.registerModule(
      {
        id: 'demo',
        name: 'Demo',
        client: { entry: 'client.js', css: 'client.css', revision: 'r1' },
      },
      api,
      {
        activate(ctx) {
          ctx.registerSlot('plugins.item', { id: 'row', render: () => null });
          ctx.presets.register({ id: 'doctor', name: '排障', workbench: 'coding' });
          ctx.effect(() => () => {
            disposed += 1;
          });
        },
      },
    );
    expect(store.getSnapshot().contributions).toHaveLength(1);
    expect(store.getSnapshot().presets).toHaveLength(1);

    // Same id, same entry/css paths, new install revision: the old module's
    // contributions must be revoked before the replacement URL is attempted.
    await store.sync(api, [
      {
        id: 'demo',
        name: 'Demo',
        version: '1.0.0',
        source: 'process',
        status: 'ready',
        enabled: true,
        description: '',
        client: { entry: 'client.js', css: 'client.css', revision: 'r2' },
      },
    ]);
    expect(disposed).toBe(1);
    expect(store.getSnapshot().contributions).toEqual([]);
    expect(store.getSnapshot().presets).toEqual([]);
  });

  it('tracks DSH-style ctx.effect disposers and removes every contribution when disabled', async () => {
    const store = new PluginRuntimeStore();
    const api = fakeApi();
    let cleaned = 0;
    let effectResult: string | undefined;
    await store.registerModule({ id: 'demo', name: 'Demo' }, api, {
      activate(ctx) {
        ctx.effect(() => {
          ctx.registerSlot('plugins.item', { id: 'row', render: () => null });
          ctx.locale.register('ns', { zh: { title: '演示' } });
          ctx.presets.register({ id: 'doctor', name: '排障', workbench: 'coding' });
          return () => {
            cleaned += 1;
          };
        }, 'register-ui');
        effectResult = ctx.effect(() => 'effect-value');
        ctx.effect(() => {
          ctx.sidebarRight.openTab('hub');
        });
        ctx.sidebarRight.openTab('hub', { props: { source: 'effect' } });
      },
    });
    expect(effectResult).toBe('effect-value');
    expect(store.getSnapshot().contributions).toHaveLength(1);
    expect(store.getSnapshot().presets).toHaveLength(1);
    expect(store.getSnapshot().openedTabs['plugin:demo:hub']).toEqual({ source: 'effect' });

    // 目录里该插件已停用：sync 必须卸载并撤销所有贡献，不再保留任何入口。
    await store.sync(api, [
      {
        id: 'demo',
        name: 'Demo',
        source: 'process',
        status: 'ready',
        enabled: false,
        description: '',
        client: { entry: 'client.js' },
      },
    ]);
    expect(cleaned).toBe(1);
    const snapshot = store.getSnapshot();
    expect(snapshot.contributions).toEqual([]);
    expect(snapshot.presets).toEqual([]);
    expect(snapshot.openedTabs).toEqual({});
  });
});