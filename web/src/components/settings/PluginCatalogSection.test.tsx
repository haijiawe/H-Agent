// 插件停用对齐 DSH 卸载语义：旧 contributes.ui 静态面板入口和已打开层都要一起撤销。
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { flush, interact, mount, typeInto, waitFor } from '../../test/render';
import type { PluginInfo } from '../../api/core/types';

async function settle(predicate: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 40; attempt += 1) {
    await flush();
    if (predicate()) return;
  }
  throw new Error('component did not settle');
}

const mocks = vi.hoisted(() => ({
  pluginCatalog: vi.fn(),
  reloadPluginCatalog: vi.fn(),
  setPluginEnabled: vi.fn(),
  callPluginTool: vi.fn(),
  importPlugin: vi.fn(),
}));

vi.mock('../../api/workspace/workbenches', () => ({
  pluginCatalog: mocks.pluginCatalog,
  reloadPluginCatalog: mocks.reloadPluginCatalog,
  setPluginEnabled: mocks.setPluginEnabled,
  callPluginTool: mocks.callPluginTool,
  importPlugin: mocks.importPlugin,
}));

import { PluginCatalogSection } from './PluginCatalogSection';

const enabledPlugin: PluginInfo = {
  id: 'demo-plugin',
  name: '演示插件',
  source: 'process',
  status: 'ready',
  enabled: true,
  description: '旧静态面板示例',
  version: '1.0.0',
  ui: { entry: 'index.html', title: '演示面板' },
};

describe('PluginCatalogSection 停用清理', () => {
  beforeEach(() => {
    mocks.pluginCatalog.mockReset();
    mocks.setPluginEnabled.mockReset();
    mocks.reloadPluginCatalog.mockReset();
    mocks.callPluginTool.mockReset();
    mocks.importPlugin.mockReset();
  });

  it('removes the legacy ui entry and closes an open panel after disabling the plugin', async () => {
    mocks.pluginCatalog
      .mockResolvedValueOnce({ plugins: [enabledPlugin] })
      .mockResolvedValue({ plugins: [{ ...enabledPlugin, enabled: false }] });
    mocks.setPluginEnabled.mockResolvedValue(undefined);

    const view = mount(<PluginCatalogSection />);
    const row = () => view.container.querySelector<HTMLElement>('[data-testid="settings-plugin-card"][data-plugin="demo-plugin"]');
    await settle(() => row() !== null);
    expect(row()?.getAttribute('data-has-panel')).toBe('true');
    expect(view.container.textContent).toContain('打开面板');

    interact(() => row()?.click());
    expect(view.container.querySelector('[data-testid="settings-plugin-panel-layer"]')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="settings-plugin-panel"]')).not.toBeNull();

    const toggle = view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-toggle-demo-plugin"]');
    if (toggle === null) throw new Error('missing plugin toggle');
    interact(() => toggle.click());
    await settle(() =>
      view.container.querySelector('[data-testid="settings-plugin-panel-layer"]') === null &&
      view.container.querySelector('[data-testid="settings-plugin-toggle-demo-plugin"]')?.getAttribute('aria-checked') === 'false',
    );
    expect(mocks.setPluginEnabled).toHaveBeenCalledWith('demo-plugin', false);
    expect(view.container.querySelector('[data-testid="settings-plugin-panel-layer"]')).toBeNull();
    expect(row()?.getAttribute('data-has-panel')).toBeNull();
    expect(row()?.getAttribute('role')).toBeNull();
    expect(view.container.textContent).not.toContain('打开面板');
    expect(row()?.textContent).not.toContain('界面面板');
    view.unmount();
  });

  it('reloads an open iframe when the panel asset revision changes', async () => {
    const first = {
      ...enabledPlugin,
      ui: { entry: 'index.html', title: '演示面板', revision: 'rev-1' },
    };
    const second = {
      ...enabledPlugin,
      ui: { entry: 'index.html', title: '演示面板', revision: 'rev-2' },
    };
    mocks.pluginCatalog
      .mockResolvedValueOnce({ plugins: [first] })
      .mockResolvedValue({ plugins: [second] });

    const view = mount(<PluginCatalogSection panelPollMs={15} />);
    const row = () => view.container.querySelector<HTMLElement>('[data-testid="settings-plugin-card"][data-plugin="demo-plugin"]');
    await settle(() => row() !== null);
    interact(() => row()?.click());
    const frame = () => view.container.querySelector<HTMLIFrameElement>('[data-testid="settings-plugin-panel"] iframe');
    expect(frame()?.getAttribute('src')).toContain('rev-1');

    await waitFor(() => (frame()?.getAttribute('src') ?? '').includes('rev-2'));
    expect(frame()?.getAttribute('src')).toContain('?rev=rev-2');
    view.unmount();
  });

  it('inspects a local plugin package, shows declared permissions, and requires native UI trust before installing', async () => {
    mocks.pluginCatalog.mockResolvedValue({ plugins: [enabledPlugin] });
    const preview = {
      name: 'local-native',
      version: '1.2.3',
      description: 'native panel package',
      pluginDir: 'C:/plugins/local-native',
      dryRun: true,
      partial: false,
      nativeUi: true,
      permissions: ['read_prompt', 'network'],
      files: ['skills/demo-skill/SKILL.md'],
      filesTruncated: false,
      prompts: [
        {
          kind: 'skill',
          name: 'demo-skill',
          source: 'skills/demo-skill/SKILL.md',
          text: 'Follow the checklist.',
          truncated: false,
        },
      ],
      promptsTruncated: false,
      skills: ['demo-skill'],
      experts: [],
      mcpServers: [],
      warnings: ['local file copied'],
      skipped: [],
    };
    mocks.importPlugin
      .mockResolvedValueOnce(preview)
      .mockResolvedValueOnce({ ...preview, dryRun: false });

    const view = mount(<PluginCatalogSection />);
    const toggle = () => view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-install-toggle"]');
    await settle(() => toggle() !== null);
    interact(() => toggle()?.click());
    const pathInput = view.container.querySelector<HTMLInputElement>('[data-testid="settings-plugin-install-path"]');
    if (pathInput === null) throw new Error('missing install path input');
    typeInto(pathInput, 'C:/src/local-native');
    const previewButton = view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-install-preview"]');
    if (previewButton === null) throw new Error('missing preview button');
    interact(() => previewButton.click());
    await settle(() => view.container.querySelector('[data-testid="settings-plugin-install-preview-result"]') !== null);
    expect(mocks.importPlugin).toHaveBeenNthCalledWith(1, {
      path: 'C:/src/local-native',
      force: false,
      dryRun: true,
    });
    expect(view.container.querySelector('[data-testid="settings-plugin-install-permissions"]')?.textContent)
      .toContain('read_prompt, network');
    expect(view.container.querySelector('[data-testid="settings-plugin-install-files"]')?.textContent)
      .toContain('skills/demo-skill/SKILL.md');
    const previewPrompt = view.container.querySelector('[data-testid="settings-plugin-install-prompt"]');
    expect(previewPrompt?.textContent).toContain('技能提示词 · demo-skill');
    expect(previewPrompt?.querySelector('pre')?.textContent).toBe('Follow the checklist.');

    const submit = () => view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-install-submit"]');
    expect(submit()?.disabled).toBe(true);
    const trust = view.container.querySelector<HTMLInputElement>('[data-testid="settings-plugin-install-trust"]');
    if (trust === null) throw new Error('missing native UI trust checkbox');
    interact(() => trust.click());
    expect(submit()?.disabled).toBe(false);
    interact(() => submit()?.click());
    await settle(() => view.container.querySelector('[data-testid="settings-plugin-install-notice"]') !== null);
    expect(mocks.importPlugin).toHaveBeenNthCalledWith(2, {
      path: 'C:/src/local-native',
      force: false,
      dryRun: false,
      trustNativeUi: true,
    });
    expect(view.container.textContent).toContain('已安装插件：local-native 1.2.3');
    view.unmount();
  });

  it('never exposes the legacy ui entry for a plugin that is already disabled', async () => {
    mocks.pluginCatalog.mockResolvedValue({ plugins: [{ ...enabledPlugin, enabled: false }] });
    const view = mount(<PluginCatalogSection />);
    const row = () => view.container.querySelector<HTMLElement>('[data-testid="settings-plugin-card"][data-plugin="demo-plugin"]');
    await settle(() => row() !== null);
    expect(row()?.getAttribute('data-has-panel')).toBeNull();
    expect(view.container.textContent).not.toContain('打开面板');
    interact(() => row()?.click());
    expect(view.container.querySelector('[data-testid="settings-plugin-panel-layer"]')).toBeNull();
    view.unmount();
  });
});

const nativeUiPlugin: PluginInfo = {
  id: 'native-plugin',
  name: '原生界面插件',
  source: 'process',
  status: 'ready',
  enabled: false,
  description: '原生 UI 示例',
  version: '2.0.0',
  client: { entry: 'index.js', revision: 'rev-native' },
};

describe('PluginCatalogSection 原生 UI 高信任确认', () => {
  beforeEach(() => {
    mocks.pluginCatalog.mockReset();
    mocks.setPluginEnabled.mockReset();
    mocks.reloadPluginCatalog.mockReset();
    mocks.callPluginTool.mockReset();
    mocks.importPlugin.mockReset();
  });

  it('shows the native UI trust badge and requires explicit confirmation before enabling', async () => {
    mocks.pluginCatalog
      .mockResolvedValueOnce({ plugins: [nativeUiPlugin] })
      .mockResolvedValue({ plugins: [{ ...nativeUiPlugin, enabled: true }] });
    mocks.setPluginEnabled.mockResolvedValue(undefined);

    const view = mount(<PluginCatalogSection />);
    const row = () => view.container.querySelector<HTMLElement>('[data-testid="settings-plugin-card"][data-plugin="native-plugin"]');
    await settle(() => row() !== null);
    expect(view.container.querySelector('[data-testid="settings-plugin-native-ui-native-plugin"]')).not.toBeNull();

    const toggle = view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-toggle-native-plugin"]');
    if (toggle === null) throw new Error('missing plugin toggle');
    interact(() => toggle.click());
    const dialog = () => view.container.querySelector<HTMLElement>('[data-testid="settings-plugin-native-confirm"]');
    expect(dialog()?.getAttribute('role')).toBe('alertdialog');
    expect(dialog()?.textContent).toContain('不受 iframe 沙箱隔离');
    expect(mocks.setPluginEnabled).not.toHaveBeenCalled();

    const cancel = view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-native-confirm-cancel"]');
    if (cancel === null) throw new Error('missing cancel button');
    interact(() => cancel.click());
    expect(dialog()).toBeNull();
    expect(mocks.setPluginEnabled).not.toHaveBeenCalled();

    interact(() => toggle.click());
    const confirm = view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-native-confirm-confirm"]');
    if (confirm === null) throw new Error('missing confirm button');
    interact(() => confirm.click());
    await settle(() =>
      view.container.querySelector('[data-testid="settings-plugin-toggle-native-plugin"]')?.getAttribute('aria-checked') === 'true',
    );
    expect(mocks.setPluginEnabled).toHaveBeenCalledWith('native-plugin', true, true);
    expect(view.container.querySelector('[data-testid="settings-plugin-native-confirm"]')).toBeNull();
    view.unmount();
  });

  it('keeps the dialog closed when a native UI failure is reported by the server', async () => {
    mocks.pluginCatalog.mockResolvedValue({ plugins: [nativeUiPlugin] });
    mocks.setPluginEnabled.mockRejectedValue(new Error('trustNativeUi required'));
    const view = mount(<PluginCatalogSection />);
    const toggle = () => view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-toggle-native-plugin"]');
    await settle(() => toggle() !== null);
    interact(() => toggle()?.click());
    const confirm = view.container.querySelector<HTMLButtonElement>('[data-testid="settings-plugin-native-confirm-confirm"]');
    if (confirm === null) throw new Error('missing confirm button');
    interact(() => confirm.click());
    await settle(() => view.container.textContent?.includes('trustNativeUi required') === true);
    expect(view.container.querySelector('[data-testid="settings-plugin-error"]')?.textContent).toContain('trustNativeUi required');
    expect(toggle()?.getAttribute('aria-checked')).toBe('false');
    view.unmount();
  });
});