// 设置页：偏好、配置、扩展与系统各面板的拆分，以及通用、模型、工作台、插件、诊断与维护。
//
// 几条测试是「钉钉子」而不是「记快照」：
//   * 字号三行必须可以改，改了要调 themeStore().setFontSize、要落盘、要写到
//     <html> 的 --h-agent-font-size-* 上——否则放了控件却改不动像素，就是在骗人。
//   * 沙箱那一节里不许有任何能改策略的控件。这是安全边界，不是外观偏好，所以用
//     遍历整节 DOM 的方式断言，而不是去点某几个按钮。
//   * 版本读不到时是「—」，不是协议版本号，也不是空。
//   * 未选中的节不挂载子组件：打开设置时不能同时发能力、诊断、索引三条读。
//
// CSS 在 jsdom 里不生效（vite 只把 .css 映射成空模块），所以这里不测量像素；
// 像素那一半由 web/src/styles/base/typography.css 的选择器负责，文件名与选择器清单
// 在那一节里也写在屏幕上了。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SettingsPage } from './SettingsPage';
import {
  FONT_SIZE_VARS,
  THEME_STORAGE_KEY,
  applyTheme,
  themeStore,
} from '../../state/preferences/theme';
import { PREFERENCES_STORAGE_KEY, preferencesStore } from '../../state/preferences/preferences';
import { agentPresetsStore } from '../../state/presets/agentPresets';
import { setLocale } from '../../i18n';
import type { PluginInfo, WorkbenchInfo } from '../../api/core/types';
import { AgentClient } from '../../api/core/client';
import { setWorkbenchesClient } from '../../api/workspace/workbenches';
import { interact, mount, typeInto, waitFor, type Mounted } from '../../test/render';

let live: Mounted | null = null;
const stubs: Array<() => void> = [];

beforeEach(() => {
  themeStore().reset();
  preferencesStore().reset();
  agentPresetsStore().reset();
});

afterEach(() => {
  live?.unmount();
  live = null;
  while (stubs.length > 0) {
    const restore = stubs.pop();
    restore?.();
  }
  vi.restoreAllMocks();
  themeStore().reset();
  preferencesStore().reset();
  agentPresetsStore().reset();
  void setLocale('zh');
  localStorage.clear();
});

/** 装上 /healthz 与 /api/capabilities 的假应答。返回调用计数，测试用来验证重试。 */
function stubServer(
  options: {
    health?: () => Promise<Response>;
    capabilities?: () => Promise<Response>;
    providers?: () => Promise<Response>;
    plugins?: () => Promise<Response>;
    usage?: () => Promise<Response>;
    pluginToggle?: (name: string, enabled: boolean) => Promise<Response>;
  } = {},
): { calls: string[] } {
  const calls: string[] = [];
  const original = globalThis.fetch;
  globalThis.fetch = ((input: RequestInfo | URL) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    calls.push(url);
    if (url.includes('/healthz')) {
      return options.health === undefined
        ? Promise.resolve(jsonResponse({ status: 'ok', protocol: 1, version: '0.4.0', uptimeMs: 1 }))
        : options.health();
    }
    if (url.includes('/api/capabilities')) {
      return options.capabilities === undefined
        ? Promise.resolve(jsonResponse({ skills: [{ name: 'office', detail: '文档读写', active: true }] }))
        : options.capabilities();
    }
    if (url.endsWith('/api/skills')) {
      return Promise.resolve(
        jsonResponse({
          roots: ['C:\\skills'],
          skills: [
            {
              name: 'office',
              description: '文档读写',
              root: 'C:\\skills',
              dir: 'C:\\skills\\office',
              path: 'C:\\skills\\office\\SKILL.md',
              enabled: true,
            },
          ],
        }),
      );
    }
    if (url.endsWith('/api/mcp')) {
      return Promise.resolve(jsonResponse({ servers: [] }));
    }
    if (url.includes('/api/usage')) {
      return options.usage === undefined ? Promise.resolve(jsonResponse({})) : options.usage();
    }
    if (url.includes('/api/plugins/')) {
      const match = url.match(/\/api\/plugins\/([^/]+)\/(enable|disable)$/);
      if (match !== null) {
        const name = decodeURIComponent(match[1] ?? '');
        const enabled = match[2] === 'enable';
        return options.pluginToggle === undefined
          ? Promise.resolve(jsonResponse({ name, enabled, message: 'updated' }))
          : options.pluginToggle(name, enabled);
      }
    }
    if (url.endsWith('/api/plugins')) {
      return options.plugins === undefined
        ? Promise.resolve(jsonResponse({ plugins: [] }))
        : options.plugins();
    }
    if (url.endsWith('/api/providers')) {
      return options.providers === undefined
        ? Promise.resolve(
            jsonResponse({
              available: true,
              provider: 'anthropic',
              label: 'Claude subscription',
              model: 'claude-sonnet-4',
              api: 'anthropic',
              endpoint: 'api.anthropic.com',
              auth: 'oauth',
              credential: 'token-file',
              lines: [
                {
                  id: 'anthropic',
                  label: 'Claude subscription',
                  api: 'anthropic',
                  endpoint: 'api.anthropic.com',
                  auth: 'oauth',
                  active: true,
                  accounts: [{ id: '', label: '默认', active: true }],
                },
              ],
              fallback: [],
            }),
          )
        : options.providers();
    }
    return Promise.resolve(jsonResponse({}));
  }) as typeof fetch;
  // Workbenches helpers cache one AgentClient for the whole module; give each
  // test a client bound to this test's stub instead of the first test's fetch.
  setWorkbenchesClient(new AgentClient({ token: '', fetchImpl: globalThis.fetch }));
  stubs.push(() => {
    setWorkbenchesClient(null);
  });
  stubs.push(() => {
    globalThis.fetch = original;
  });
  return { calls };
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function button(container: HTMLElement, testId: string): HTMLButtonElement {
  const element = container.querySelector<HTMLButtonElement>(`[data-testid="${testId}"]`);
  if (element === null) throw new Error('missing ' + testId);
  return element;
}

function presetCard(container: HTMLElement, id: string): HTMLElement {
  const element = container.querySelector<HTMLElement>(
    `[data-testid="settings-preset-card"][data-preset-id="${id}"]`,
  );
  if (element === null) throw new Error('missing preset card ' + id);
  return element;
}

function openSection(container: HTMLElement, id: string): void {
  interact(() => {
    button(container, `settings-nav-${id}`).click();
  });
}

function pack(partial: Partial<WorkbenchInfo> & { slug: string }): WorkbenchInfo {
  return {
    name: partial.slug,
    description: '一句描述',
    emoji: '🧰',
    dock: 'files',
    tabs: ['editor'],
    tools: ['fs_read'],
    deny: [],
    skills: [],
    experts: [],
    builtin: true,
    path: 'D:\\h\\workbenches\\' + partial.slug + '.md',
    ...partial,
  };
}

describe('SettingsPage appearance', () => {
  it('checks the saved preference and leaves the other three unchecked', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(button(container, 'theme-system').getAttribute('aria-checked')).toBe('true');
    expect(button(container, 'theme-light').getAttribute('aria-checked')).toBe('false');
    expect(button(container, 'theme-dark').getAttribute('aria-checked')).toBe('false');
    expect(button(container, 'theme-anime').getAttribute('aria-checked')).toBe('false');
  });

  it('picking dark writes the attribute and persists the preference', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    interact(() => {
      button(container, 'theme-dark').click();
    });
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(themeStore().get().preference).toBe('dark');
    expect(localStorage.getItem(THEME_STORAGE_KEY)).not.toBeNull();
    expect(button(container, 'theme-dark').getAttribute('aria-checked')).toBe('true');
  });

  it('picking anime writes the fixed theme attribute and persists it', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    interact(() => {
      button(container, 'theme-anime').click();
    });
    expect(document.documentElement.dataset.theme).toBe('anime');
    expect(themeStore().get().preference).toBe('anime');
    expect(JSON.parse(localStorage.getItem(THEME_STORAGE_KEY) ?? '{}').preference).toBe('anime');
    expect(button(container, 'theme-anime').getAttribute('aria-checked')).toBe('true');
    expect(button(container, 'theme-system').getAttribute('aria-checked')).toBe('false');
  });

  it('the three font rows are enabled and show the current px next to the default', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    for (const role of ['text', 'code', 'terminal']) {
      const input = container.querySelector<HTMLInputElement>(`[data-testid="font-${role}"]`);
      expect(input).not.toBeNull();
      expect(input?.disabled).toBe(false);
      expect(input?.readOnly).toBe(false);
      expect(input?.min).toBe('10');
      expect(input?.max).toBe('22');
      expect(container.querySelector(`[data-testid="font-slider-${role}"]`)).not.toBeNull();
      expect(container.querySelector(`[data-testid="font-value-${role}"]`)?.textContent).toBe(
        String(themeStore().get().fontSizes[role as 'text' | 'code' | 'terminal']),
      );
    }
    // 那一节不再说「还没接进组件」——那句话现在是假的。
    expect(container.textContent ?? '').not.toContain('字号还没接进组件');
  });

  it('the English font rows end with an English period, not a Chinese full stop', async () => {
    // The English table is a dynamic chunk now, so switching is async.
    await setLocale('en');
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    const row = container.querySelector('[data-testid="font-row-text"]');
    expect(row?.textContent ?? '').toContain('Currently 14px, default 14px.');
    // 「default 14px。」是这轮真机截图抓到的：句子由中文词条拼成，句号却是
    // 组件里写死的全角字符，英文界面也会带上它。
    expect(row?.textContent ?? '').not.toContain('。');
  });

  it('typing a new size calls setFontSize, persists it, and reaches the <html> variable', async () => {
    stubServer();
    applyTheme(themeStore().get(), { document });
    const spies: Array<ReturnType<typeof vi.spyOn>> = [];
    const store = themeStore();
    spies.push(vi.spyOn(store, 'setFontSize'));
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);

    const input = container.querySelector<HTMLInputElement>('[data-testid="font-text"]');
    if (input === null) throw new Error('missing font-text');
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      setter?.call(input, '18');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });

    expect(spies[0]).toHaveBeenCalledWith('text', 18);
    expect(themeStore().get().fontSizes.text).toBe(18);
    const saved = JSON.parse(localStorage.getItem(THEME_STORAGE_KEY) ?? '{}') as {
      fontSizes?: { text?: number };
    };
    expect(saved.fontSizes?.text).toBe(18);
    // main.tsx 的启动 store 订阅的是同一个实例，所以变量真的落到了 <html> 上。
    expect(document.documentElement.style.getPropertyValue(FONT_SIZE_VARS.text)).toBe('18px');
    expect(container.querySelector('[data-testid="font-value-text"]')?.textContent).toBe('18');
  });

  it('the slider works too, and clamps to 10..22', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    const slider = container.querySelector<HTMLInputElement>('[data-testid="font-slider-code"]');
    if (slider === null) throw new Error('missing font-slider-code');
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      setter?.call(slider, '15');
      slider.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(themeStore().get().fontSizes.code).toBe(15);

    const input = container.querySelector<HTMLInputElement>('[data-testid="font-terminal"]');
    if (input === null) throw new Error('missing font-terminal');
    interact(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
      setter?.call(input, '99');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(themeStore().get().fontSizes.terminal).toBe(22);
  });

  it('a per-row reset puts that role back to its own default', async () => {
    stubServer();
    themeStore().setFontSize('code', 20);
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(button(container, 'font-reset-code').disabled).toBe(false);
    interact(() => {
      button(container, 'font-reset-code').click();
    });
    // 代码角色的默认是 11px，不是正文的 14px。
    expect(themeStore().get().fontSizes.code).toBe(11);
    expect(button(container, 'font-reset-code').disabled).toBe(true);
  });
});

describe('SettingsPage working preferences', () => {
  it('motion strength persists and reaches the html dataset', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(button(container, 'motion-full').getAttribute('aria-checked')).toBe('true');
    interact(() => {
      button(container, 'motion-reduced').click();
    });
    expect(themeStore().get().motion).toBe('reduced');
    expect(document.documentElement.dataset.motion).toBe('reduced');
    expect(JSON.parse(localStorage.getItem(THEME_STORAGE_KEY) ?? '{}').motion).toBe('reduced');
    expect(button(container, 'motion-reduced').getAttribute('aria-checked')).toBe('true');
  });

  it('Enter-while-busy and link opening persist as local preferences', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    interact(() => {
      button(container, 'busy-enter-queue').click();
      button(container, 'link-opening-sidebar').click();
    });
    const prefs = preferencesStore().getSnapshot();
    expect(prefs.busyEnter).toBe('queue');
    expect(prefs.linkOpening).toBe('sidebar');
    expect(JSON.parse(localStorage.getItem(PREFERENCES_STORAGE_KEY) ?? '{}').busyEnter).toBe('queue');
    expect(container.textContent).toContain('点击链接时在右栏打开内置浏览器');
    expect(container.textContent).not.toContain('settings.linkOpening.');
  });

  it('keeps only approval and workspace in new-session defaults', async () => {
    stubServer();
    live = mount(
      <SettingsPage
        onBack={() => undefined}
        approvals={['never', 'web', 'always']}
        defaultApprove="web"
      />,
    );
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    // 工作台和模型只由「智能体预设」管理，不能在第二处重复配置。
    expect(container.querySelector('[data-testid="default-workbench"]')).toBeNull();
    expect(container.querySelector('[data-testid="default-model"]')).toBeNull();

    const approve = container.querySelector<HTMLSelectElement>('[data-testid="default-approve"]');
    if (approve === null) throw new Error('missing default approval');
    interact(() => {
      approve.value = 'always';
      approve.dispatchEvent(new Event('change', { bubbles: true }));
    });
    interact(() => {
      const remember = container.querySelector<HTMLInputElement>('[data-testid="remember-workspace"]');
      if (remember === null) throw new Error('missing remember workspace');
      remember.click();
    });
    expect(preferencesStore().getSnapshot().newSession.approve).toBe('always');
    expect(preferencesStore().getSnapshot().newSession.rememberWorkspace).toBe(true);
  });

  it('opens the existing shortcut reference when the host provides one', async () => {
    stubServer();
    const open = vi.fn();
    live = mount(<SettingsPage onBack={() => undefined} onOpenShortcuts={open} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    interact(() => {
      button(container, 'settings-open-shortcuts').click();
    });
    expect(open).toHaveBeenCalledTimes(1);
  });
});

describe('SettingsPage section tabs', () => {
  it('has the independent capability panels and shows only the selected panel', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    const nav = container.querySelector<HTMLElement>('[data-testid="settings-nav"]');
    expect(nav?.getAttribute('role')).toBe('tablist');
    expect(
      [...container.querySelectorAll('[role="tab"]')].map((tab) => tab.getAttribute('data-section')),
    ).toEqual([
      'general',
      'models',
      'workbenches',
      'skills',
      'mcp',
      'plugins',
      'market',
      'periphery',
      'developer',
      'overview',
      'usage',
      'maintenance',
    ]);

    const generalTab = button(container, 'settings-nav-general');
    const modelsTab = button(container, 'settings-nav-models');
    expect(generalTab.getAttribute('aria-selected')).toBe('true');
    expect(modelsTab.getAttribute('aria-selected')).toBe('false');
    expect(container.querySelector('#settings-general')?.hasAttribute('hidden')).toBe(false);
    expect(container.querySelector('#settings-models')?.hasAttribute('hidden')).toBe(true);

    openSection(container, 'models');
    await waitFor(() => container.querySelector('[data-testid="settings-provider"]') !== null);

    expect(modelsTab.getAttribute('aria-selected')).toBe('true');
    expect(generalTab.getAttribute('aria-selected')).toBe('false');
    expect(container.querySelector('#settings-general')?.hasAttribute('hidden')).toBe(true);
    expect(container.querySelector('#settings-models')?.hasAttribute('hidden')).toBe(false);
  });

  it('moves with arrow keys, Home and End, and keeps focus on the tab', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    const nav = container.querySelector<HTMLElement>('[data-testid="settings-nav"]');
    if (nav === null) throw new Error('missing settings nav');

    interact(() => {
      nav.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    });
    expect(button(container, 'settings-nav-models').getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement?.id).toBe('settings-tab-models');

    interact(() => {
      nav.dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true }));
    });
    expect(button(container, 'settings-nav-maintenance').getAttribute('aria-selected')).toBe('true');
    expect(container.querySelector('#settings-maintenance')?.hasAttribute('hidden')).toBe(false);

    interact(() => {
      nav.dispatchEvent(new KeyboardEvent('keydown', { key: 'Home', bubbles: true }));
    });
    expect(button(container, 'settings-nav-general').getAttribute('aria-selected')).toBe('true');
    expect(container.querySelector('#settings-general')?.hasAttribute('hidden')).toBe(false);
  });

  it('reads the cross-session usage overview only after the usage section is opened', async () => {
    const { calls } = stubServer({
      usage: () =>
        Promise.resolve(
          jsonResponse({
            sessions: 2,
            unreadable: [],
            truncated: false,
            omitted: 0,
            limit: 20,
            totals: {
              turns: 4,
              reportedMessages: 3,
              inputTokens: 1200,
              outputTokens: 300,
              cacheReadTokens: 0,
              cacheWriteTokens: 0,
              compactions: 0,
            },
            models: [
              {
                model: 'claude-sonnet-4',
                sessions: 2,
                turns: 4,
                reportedMessages: 3,
                inputTokens: 1200,
                outputTokens: 300,
                cacheReadTokens: 0,
                cacheWriteTokens: 0,
              },
            ],
            rows: [
              {
                session: 's_usage',
                model: 'claude-sonnet-4',
                turns: 4,
                reportedMessages: 3,
                inputTokens: 1200,
                outputTokens: 300,
                cacheReadTokens: 0,
                cacheWriteTokens: 0,
                contextTokens: 1500,
                compactions: 0,
              },
            ],
          }),
        ),
    });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(calls.some((url) => url.includes('/api/usage'))).toBe(false);

    openSection(container, 'usage');
    await waitFor(() => container.querySelector('[data-testid="settings-usage-summary"]') !== null);

    expect(calls.some((url) => url.includes('/api/usage'))).toBe(true);
    expect(button(container, 'settings-nav-usage').getAttribute('aria-selected')).toBe('true');
    expect(container.querySelector('[data-testid="settings-usage-models"]')?.textContent).toContain(
      'claude-sonnet-4',
    );
    expect(container.querySelector('[data-testid="settings-usage-rows"]')?.textContent).toContain('s_usage');
  });
});

describe('SettingsPage agent presets', () => {
  it('creates, defaults, edits and deletes a local workbench + model pair', async () => {
    stubServer();
    const packs = [
      pack({ slug: 'general', name: '通用' }),
      pack({ slug: 'writing', name: '写作', builtin: false }),
      pack({ slug: 'coding', name: '编程' }),
    ];
    live = mount(<SettingsPage packs={packs} onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);

    openSection(container, 'workbenches');
    await waitFor(() => button(container, 'settings-preset-new') !== null);
    expect(container.querySelector('[data-testid="settings-presets-empty"]')).not.toBeNull();

    // 第一枚：新建后自动成为默认。
    interact(() => button(container, 'settings-preset-new').click());
    typeInto(container.querySelector<HTMLInputElement>('[data-testid="settings-preset-name"]')!, '写长篇');
    typeInto(
      container.querySelector<HTMLInputElement>('[data-testid="settings-preset-description"]')!,
      '连载小说',
    );
    interact(() => {
      const select = container.querySelector<HTMLSelectElement>('[data-testid="settings-preset-workbench"]');
      if (select === null) throw new Error('missing workbench select');
      select.value = 'writing';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    typeInto(container.querySelector<HTMLInputElement>('[data-testid="settings-preset-model"]')!, 'deepseek-v4');
    interact(() => button(container, 'settings-preset-save').click());

    const first = agentPresetsStore().getSnapshot().presets[0];
    expect(first).toMatchObject({
      name: '写长篇',
      description: '连载小说',
      workbench: 'writing',
      model: 'deepseek-v4',
    });
    expect(agentPresetsStore().getSnapshot().defaultId).toBe(first?.id);
    expect(presetCard(container, first!.id).textContent).toContain('写长篇');
    expect(presetCard(container, first!.id).textContent).toContain('默认');
    expect(presetCard(container, first!.id).textContent).toContain('deepseek-v4');

    // 第二枚：默认仍是第一枚，随后手动把默认挪过去。
    interact(() => button(container, 'settings-preset-new').click());
    typeInto(container.querySelector<HTMLInputElement>('[data-testid="settings-preset-name"]')!, '写代码');
    interact(() => {
      const select = container.querySelector<HTMLSelectElement>('[data-testid="settings-preset-workbench"]');
      if (select === null) throw new Error('missing workbench select');
      select.value = 'coding';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    interact(() => button(container, 'settings-preset-save').click());

    const second = agentPresetsStore().getSnapshot().presets[1];
    expect(agentPresetsStore().getSnapshot().defaultId).toBe(first?.id);
    interact(() => {
      const setDefault = container.querySelector<HTMLButtonElement>(
        `[data-testid="settings-preset-default"][data-preset-id="${second!.id}"]`,
      );
      if (setDefault === null) throw new Error('missing set-default button');
      setDefault.click();
    });
    expect(agentPresetsStore().getSnapshot().defaultId).toBe(second?.id);
    expect(presetCard(container, second!.id).textContent).toContain('默认');

    // 编辑第一枚：只改名字，工作台与模型保留。
    interact(() => {
      const edit = container.querySelector<HTMLButtonElement>(
        `[data-testid="settings-preset-edit"][data-preset-id="${first!.id}"]`,
      );
      if (edit === null) throw new Error('missing edit button');
      edit.click();
    });
    typeInto(container.querySelector<HTMLInputElement>('[data-testid="settings-preset-name"]')!, '写长篇小说');
    interact(() => button(container, 'settings-preset-save').click());
    expect(agentPresetsStore().getSnapshot().presets[0]).toMatchObject({
      name: '写长篇小说',
      workbench: 'writing',
      model: 'deepseek-v4',
    });

    // 删除第二枚：先点删除，再点确认；默认回到第一枚。
    interact(() => {
      const remove = container.querySelector<HTMLButtonElement>(
        `[data-testid="settings-preset-delete"][data-preset-id="${second!.id}"]`,
      );
      if (remove === null) throw new Error('missing delete button');
      remove.click();
    });
    interact(() => {
      const confirm = container.querySelector<HTMLButtonElement>(
        `[data-testid="settings-preset-confirm-delete"][data-preset-id="${second!.id}"]`,
      );
      if (confirm === null) throw new Error('missing confirm delete button');
      confirm.click();
    });
    expect(agentPresetsStore().getSnapshot().presets).toHaveLength(1);
    expect(agentPresetsStore().getSnapshot().defaultId).toBe(first?.id);
    expect(container.querySelector(`[data-preset-id="${second!.id}"]`)).toBeNull();
  });

  it('filters the saved list and duplicates a preset without changing the default', async () => {
    stubServer();
    const store = agentPresetsStore();
    const longform = store.create({
      name: '写长篇',
      description: '章节节奏',
      workbench: 'general',
      model: 'auto/hy4flash-free',
    });
    const review = store.create({
      name: '代码审查',
      description: '风险和回归',
      workbench: 'coding',
      model: '',
    });
    store.setDefault(review!.id);
    live = mount(
      <SettingsPage
        packs={[pack({ slug: 'general', name: '通用' }), pack({ slug: 'coding', name: '编程' })]}
        onBack={() => undefined}
      />,
    );
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'workbenches');
    await waitFor(() => container.querySelector('[data-testid="settings-preset-search"]') !== null);

    typeInto(container.querySelector<HTMLInputElement>('[data-testid="settings-preset-search"]')!, '代码');
    expect(container.querySelectorAll('[data-testid="settings-preset-card"]')).toHaveLength(1);
    expect(container.querySelector('[data-testid="settings-preset-card"]')?.textContent).toContain('代码审查');

    typeInto(container.querySelector<HTMLInputElement>('[data-testid="settings-preset-search"]')!, '没有这个');
    expect(container.querySelector('[data-testid="settings-presets-no-match"]')).not.toBeNull();
    interact(() => button(container, 'settings-presets-clear-search').click());
    expect(container.querySelectorAll('[data-testid="settings-preset-card"]')).toHaveLength(2);

    interact(() => {
      const duplicate = container.querySelector<HTMLButtonElement>(
        `[data-testid="settings-preset-duplicate"][data-preset-id="${longform!.id}"]`,
      );
      if (duplicate === null) throw new Error('missing duplicate button');
      duplicate.click();
    });
    expect(store.getSnapshot().presets).toHaveLength(3);
    expect(store.getSnapshot().presets.some((preset) => preset.name.includes('写长篇'))).toBe(true);
    expect(store.getSnapshot().defaultId).toBe(review?.id);
  });
});

describe('SettingsPage model line', () => {
  it('reads the provider snapshot only after the section is opened', async () => {
    const server = stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(server.calls.some((url) => url.endsWith('/api/providers'))).toBe(false);

    interact(() => {
      button(container, 'settings-nav-models').click();
    });
    await waitFor(() => container.querySelector('[data-testid="settings-provider"]') !== null);
    expect(server.calls.some((url) => url.endsWith('/api/providers'))).toBe(true);
    expect(container.textContent).toContain('Claude subscription');
    expect(container.textContent).toContain('api.anthropic.com');
    expect(container.textContent).toContain('令牌文件');
  });
});

describe('SettingsPage dialog', () => {
  it('renders a modal dialog with close and done actions', async () => {
    stubServer();
    const onBack = vi.fn();
    const trigger = document.createElement('button');
    trigger.textContent = 'open settings';
    document.body.append(trigger);
    trigger.focus();
    live = mount(<SettingsPage onBack={onBack} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);

    const dialog = container.querySelector<HTMLElement>('[role="dialog"]');
    expect(dialog?.getAttribute('aria-modal')).toBe('true');
    expect(dialog?.getAttribute('aria-labelledby')).toBe('settings-dialog-title');
    expect(container.querySelector('#settings-dialog-title')?.textContent).toBe('设置');
    expect(button(container, 'settings-close').getAttribute('aria-label')).toBe('关闭');
    expect(document.activeElement?.id).toBe('settings-tab-general');

    interact(() => {
      button(container, 'settings-close').click();
    });
    expect(onBack).toHaveBeenCalledTimes(1);

    interact(() => {
      button(container, 'settings-done').click();
    });
    expect(onBack).toHaveBeenCalledTimes(2);

    live.unmount();
    live = null;
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  it('closes on Escape and on the backdrop, but not on a click inside the dialog', async () => {
    stubServer();
    const onBack = vi.fn();
    live = mount(<SettingsPage onBack={onBack} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);

    const layer = container.querySelector<HTMLElement>('[data-testid="settings-page"]');
    const dialog = container.querySelector<HTMLElement>('[role="dialog"]');
    if (layer === null || dialog === null) throw new Error('missing settings dialog');
    interact(() => {
      dialog.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    });
    expect(onBack).not.toHaveBeenCalled();

    interact(() => {
      layer.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    });
    expect(onBack).toHaveBeenCalledTimes(1);

    interact(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    });
    expect(onBack).toHaveBeenCalledTimes(2);
  });
});

describe('SettingsPage process detail', () => {
  it('renders three cards that say what each actually shows, with standard checked', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(button(container, 'process-standard').getAttribute('aria-checked')).toBe('true');
    expect(button(container, 'process-brief').getAttribute('aria-checked')).toBe('false');
    const text = container.textContent ?? '';
    expect(text).toContain('只留对话正文');
    expect(text).toContain('轮结束页脚');
    expect(text).toContain('全部摊开');
  });

  it('picking a card calls setProcess, persists it, and moves the highlight', async () => {
    stubServer();
    const spy = vi.spyOn(preferencesStore(), 'setProcess');
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    interact(() => {
      button(container, 'process-verbose').click();
    });
    expect(spy).toHaveBeenCalledWith('verbose');
    expect(preferencesStore().getSnapshot().process).toBe('verbose');
    expect(JSON.parse(localStorage.getItem(PREFERENCES_STORAGE_KEY) ?? '{}').process).toBe('verbose');
    expect(button(container, 'process-verbose').getAttribute('aria-checked')).toBe('true');
    expect(button(container, 'process-standard').getAttribute('aria-checked')).toBe('false');
  });
});

describe('SettingsPage workbenches', () => {
  it('lists builtin and custom packs with slug, dock, tabs, tool count and deny', async () => {
    stubServer();
    live = mount(
      <SettingsPage
        onBack={() => undefined}
        packs={[
          pack({ slug: 'general', name: '通用', emoji: '🧭', tools: ['*'], deny: ['shell'] }),
          pack({ slug: 'chat', name: '对话' }),
          pack({
            slug: 'writing',
            name: '写作',
            builtin: false,
            emoji: '✍️',
            dock: 'manuscript',
            tabs: ['editor', 'preview'],
            tools: ['fs_read', 'fs_write'],
            deny: [],
          }),
        ]}
      />,
    );
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'workbenches');
    await waitFor(() => container.querySelector('[data-testid="settings-packs"]') !== null);
    const cards = [...container.querySelectorAll('[data-testid="settings-pack"]')];
    expect(cards.length).toBe(2);
    expect(cards[0]?.getAttribute('data-slug')).toBe('general');
    expect(cards[0]?.textContent).toContain('通用');
    expect(cards[0]?.textContent).toContain('全部内置工具（*）');
    expect(cards[0]?.textContent).toContain('禁止 shell');
    expect(cards[0]?.querySelector('[data-testid="settings-pack-kind"]')?.textContent).toBe('内置');
    expect(cards[1]?.getAttribute('data-slug')).toBe('writing');
    expect(cards[1]?.textContent).toContain('manuscript');
    expect(cards[1]?.textContent).toContain('editor、preview');
    expect(cards[1]?.textContent).toContain('2 个：fs_read、fs_write');
    expect(cards[1]?.querySelector('[data-testid="settings-pack-kind"]')?.textContent).toBe('自定义');
    const hidden = container.querySelector('[data-testid="settings-packs-hidden"]');
    expect(hidden?.textContent).toContain('1 个内置工作台');
    expect(hidden?.textContent).toContain('chat');
    expect(container.textContent ?? '').toContain('提示词正文不在这里发布');
    expect(container.textContent ?? '').toContain('切换工作台在会话头部做');
    expect(container.textContent ?? '').toContain('这里是清单，不是开关');
    // 清单里的卡是 <article>，不是按钮：点它不会切换任何包。
    expect(container.querySelector('[data-testid="settings-packs"] button')).toBeNull();
  });

  it('says 还没读到清单 for an empty list instead of claiming the server has none', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} packs={[]} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'workbenches');
    const empty = container.querySelector('[data-testid="settings-packs-empty"]');
    expect(empty?.textContent).toContain('还没读到清单');
    // 空清单不等于「服务器上没有」——那句话只能在服务器真的答了零个时说。
    expect(container.textContent ?? '').not.toContain('这个服务器没有内置工作台');
  });

  it('draws an unreadable supplied list as a failure with a retry, not as an empty server', async () => {
    stubServer();
    let retried = 0;
    live = mount(
      <SettingsPage
        onBack={() => undefined}
        packs={[]}
        packsError="Failed to fetch"
        onRetryPacks={() => {
          retried += 1;
        }}
      />,
    );
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'workbenches');
    const box = container.querySelector('[data-testid="settings-packs-error"]');
    expect(box?.textContent).toContain('读不到工作台清单');
    expect(box?.textContent).toContain('Failed to fetch');
    // 空清单 + 原因不是「一个都没有」：不许出现那句话，也不许画空态。
    expect(container.textContent ?? '').not.toContain('这个服务器没有内置工作台');
    expect(container.querySelector('[data-testid="settings-packs-empty"]')).toBeNull();
    button(container, 'settings-packs-retry').click();
    expect(retried).toBe(1);
  });

  it('reads the catalog itself when packs are not passed, and offers a retry on failure', async () => {
    let attempt = 0;
    stubServer();
    const original = globalThis.fetch;
    globalThis.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (url.includes('/api/workbenches')) {
        attempt += 1;
        return attempt === 1
          ? Promise.resolve(jsonResponse({ error: { code: 'boom', message: '磁盘读不出来' } }, 500))
          : Promise.resolve(jsonResponse({ workbenches: [pack({ slug: 'general', name: '通用' })] }));
      }
      return original(input, init);
    }) as typeof fetch;

    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'workbenches');
    await waitFor(() => container.querySelector('[data-testid="settings-packs-error"]') !== null);
    expect(container.querySelector('[data-testid="settings-packs-error"]')?.textContent).toContain('磁盘读不出来');
    interact(() => {
      button(container, 'settings-packs-retry').click();
    });
    await waitFor(() => container.querySelectorAll('[data-testid="settings-pack"]').length === 1);
    expect(attempt).toBe(2);
    expect(container.querySelector('[data-testid="settings-pack"]')?.textContent).toContain('通用');
  });
});

describe('SettingsPage capabilities', () => {
  it('shows the plugin catalog as a compact list and opens a panel from its row', async () => {
    stubServer({
      plugins: () =>
        Promise.resolve(
          jsonResponse({
            plugins: [
              {
                id: 'subscription-hub',
                name: 'subscription-hub',
                source: 'process',
                status: 'ready',
                enabled: true,
                description: '订阅服务线路中心',
                version: '1.1.0',
                permissions: ['network', 'filesystem'],
                ui: { entry: 'index.html', title: '订阅服务' },
                path: 'C:\\Users\\MSUser\\.h-agent\\plugins\\subscription-hub',
              },
              {
                id: 'pm',
                name: 'pm',
                source: 'process',
                status: 'ready',
                enabled: false,
                description: '产品经理计算',
                version: '1.0.0',
              },
            ],
          }),
        ),
    });
    const onBack = vi.fn();
    live = mount(<SettingsPage onBack={onBack} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(button(container, 'settings-nav-plugins').textContent).toContain('插件');
    expect(button(container, 'settings-nav-plugins').textContent).not.toContain('能力总览');
    openSection(container, 'plugins');
    await waitFor(
      () => container.querySelector('[data-testid="settings-plugin-card"][data-plugin="subscription-hub"]') !== null,
    );
    // The Plugins panel is only the plugin list: market, capability snapshot and
    // integrations live on their own panels.
    const pluginsPanel = container.querySelector('#settings-plugins');
    expect(pluginsPanel?.querySelector('.settings-market')).toBeNull();
    expect(pluginsPanel?.querySelector('[data-testid="settings-capabilities"]')).toBeNull();
    expect(pluginsPanel?.querySelector('[data-testid="settings-periphery"]')).toBeNull();
    expect(button(container, 'settings-nav-overview').textContent).toContain('能力总览');
    expect(button(container, 'settings-nav-periphery').textContent).toContain('接入与扩展');
    const catalog = container.querySelector('[data-testid="settings-plugin-catalog"]');
    expect(catalog?.textContent).toContain('插件列表');
    expect(catalog?.querySelector('.settings-plugin-list')).not.toBeNull();
    expect(catalog?.querySelector('.settings-card-list')).toBeNull();
    expect(catalog?.querySelector('.settings-card')).toBeNull();

    const row = catalog?.querySelector<HTMLElement>(
      '[data-testid="settings-plugin-card"][data-plugin="subscription-hub"]',
    );
    expect(row?.getAttribute('role')).toBe('button');
    expect(row?.getAttribute('data-has-panel')).toBe('true');
    expect(row?.textContent).toContain('打开面板');
    const noPanel = catalog?.querySelector<HTMLElement>(
      '[data-testid="settings-plugin-card"][data-plugin="pm"]',
    );
    expect(noPanel?.getAttribute('role')).toBeNull();
    expect(noPanel?.textContent).not.toContain('打开面板');
    expect(container.querySelector('[data-testid="settings-ui-plugins"]')).toBeNull();
    expect(container.querySelectorAll('iframe')).toHaveLength(0);

    interact(() => {
      row?.click();
    });
    await waitFor(
      () => container.querySelector('[data-testid="settings-plugin-panel"]') !== null,
    );
    const panel = container.querySelector('[data-testid="settings-plugin-panel"]');
    expect(panel?.getAttribute('data-plugin')).toBe('subscription-hub');
    expect(container.querySelectorAll('iframe')).toHaveLength(1);
    const frame = panel?.querySelector('iframe');
    expect(frame?.getAttribute('src')).toBe('/api/periphery/ui/subscription-hub/index.html');
    expect(frame?.getAttribute('sandbox')).toBe('allow-scripts');

    interact(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    await waitFor(
      () => container.querySelector('[data-testid="settings-plugin-panel"]') === null,
    );
    expect(onBack).not.toHaveBeenCalled();
    expect(container.querySelector('#settings-plugins')?.hasAttribute('hidden')).toBe(false);
  });

  it('groups built-ins and external plugins into collapsible sections', async () => {
    stubServer({
      plugins: () =>
        Promise.resolve(
          jsonResponse({
            plugins: [
              {
                id: 'files',
                name: '文件工具',
                source: 'builtin',
                status: 'ready',
                enabled: true,
                description: '内置文件工具',
                version: '1.0.0',
              },
              {
                id: 'pm',
                name: 'pm',
                source: 'process',
                status: 'ready',
                enabled: true,
                description: '产品经理计算',
                version: '1.0.0',
              },
              {
                id: 'gallery',
                name: '画廊',
                source: 'market',
                status: 'ready',
                enabled: true,
                description: '市场安装',
              },
              {
                id: 'ui-kit',
                name: '界面套件',
                source: 'ui',
                status: 'ready',
                enabled: true,
                description: '界面插件',
              },
            ],
          }),
        ),
    });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'plugins');
    await waitFor(
      () =>
        container.querySelector(
          '[data-testid="settings-plugin-group"][data-group="external"]',
        ) !== null,
    );

    const groups = container.querySelectorAll<HTMLElement>(
      '[data-testid="settings-plugin-group"]',
    );
    expect(groups).toHaveLength(2);
    expect(groups[0]?.getAttribute('data-group')).toBe('builtin');
    expect(groups[1]?.getAttribute('data-group')).toBe('external');
    const builtinGroup = groups[0];
    const externalGroup = groups[1];
    expect(builtinGroup?.querySelectorAll('[data-testid="settings-plugin-card"]')).toHaveLength(1);
    expect(builtinGroup?.querySelector('[data-plugin="files"]')).not.toBeNull();
    expect(externalGroup?.querySelectorAll('[data-testid="settings-plugin-card"]')).toHaveLength(3);
    expect(externalGroup?.querySelector('[data-plugin="pm"]')).not.toBeNull();
    expect(externalGroup?.querySelector('[data-plugin="gallery"]')).not.toBeNull();
    expect(externalGroup?.querySelector('[data-plugin="ui-kit"]')).not.toBeNull();
    const groupingPmRow = externalGroup?.querySelector<HTMLElement>(
      '[data-testid="settings-plugin-card"][data-plugin="pm"]',
    );
    expect(groupingPmRow?.textContent).not.toContain('工具 —');
    expect(groupingPmRow?.querySelector('.settings-plugin-row-meta')).toBeNull();
    expect(
      builtinGroup?.querySelector('[data-testid="settings-plugin-card"][data-plugin="files"]')
        ?.textContent,
    ).not.toContain('v1.0.0');
    expect(
      externalGroup?.querySelector('[data-testid="settings-plugin-card"][data-plugin="pm"]')
        ?.textContent,
    ).toContain('v1.0.0');

    const builtinToggle = button(container, 'settings-plugin-group-toggle-builtin');
    const externalToggle = button(container, 'settings-plugin-group-toggle-external');
    expect(builtinToggle.textContent).toContain('内置插件');
    expect(builtinToggle.textContent).toContain('1');
    expect(externalToggle.textContent).toContain('外部插件');
    expect(externalToggle.textContent).toContain('3 个已安装');
    expect(builtinToggle.getAttribute('aria-expanded')).toBe('false');
    expect(externalToggle.getAttribute('aria-expanded')).toBe('true');
    expect(
      container.querySelector<HTMLElement>('[data-testid="settings-plugin-group-list-builtin"]')
        ?.hidden,
    ).toBe(true);
    expect(
      container.querySelector<HTMLElement>('[data-testid="settings-plugin-group-list-external"]')
        ?.hidden,
    ).toBe(false);

    interact(() => {
      builtinToggle.click();
    });
    expect(button(container, 'settings-plugin-group-toggle-builtin').getAttribute('aria-expanded')).toBe(
      'true',
    );
    expect(
      container.querySelector<HTMLElement>('[data-testid="settings-plugin-group-list-builtin"]')
        ?.hidden,
    ).toBe(false);
    expect(button(container, 'settings-plugin-group-toggle-external').getAttribute('aria-expanded')).toBe(
      'true',
    );
    expect(
      container
        .querySelector('[data-testid="settings-plugin-group-list-external"]')
        ?.hasAttribute('hidden'),
    ).toBe(false);

    interact(() => {
      button(container, 'settings-plugin-group-toggle-builtin').click();
    });
    expect(button(container, 'settings-plugin-group-toggle-builtin').getAttribute('aria-expanded')).toBe(
      'false',
    );
    expect(
      container
        .querySelector('[data-testid="settings-plugin-group-list-builtin"]')
        ?.hasAttribute('hidden'),
    ).toBe(true);
  });

  it('keeps plugin rows scannable with metadata counts instead of raw dumps', async () => {
    const pluginPath = 'C:\\Users\\MSUser\\.h-agent\\plugins\\pm';
    stubServer({
      plugins: () =>
        Promise.resolve(
          jsonResponse({
            plugins: [
              {
                id: 'pm',
                name: 'pm',
                source: 'process',
                status: 'ready',
                enabled: true,
                description: '产品经理计算',
                version: '1.0.0',
                tools: ['rice', 'ice', 'score'],
                permissions: ['spawn', 'network'],
                path: pluginPath,
              },
            ],
          }),
        ),
    });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'plugins');
    await waitFor(
      () =>
        container.querySelector('[data-testid="settings-plugin-card"][data-plugin="pm"]') !== null,
    );

    const row = container.querySelector<HTMLElement>(
      '[data-testid="settings-plugin-card"][data-plugin="pm"]',
    );
    expect(row?.textContent).toContain('pm');
    expect(row?.textContent).toContain('v1.0.0');
    expect(row?.textContent).toContain('产品经理计算');
    expect(row?.textContent).toContain('工具 3 个');
    expect(row?.textContent).toContain('权限 2 项');
    expect(row?.textContent).not.toContain('process');
    expect(row?.textContent).not.toContain('rice');
    expect(row?.textContent).not.toContain('spawn');
    expect(row?.textContent).not.toContain('C:\\Users\\MSUser');
    expect(
      [...(row?.querySelectorAll('code') ?? [])].some((code) => code.textContent === 'pm'),
    ).toBe(false);
    expect(row?.querySelector('.settings-plugin-row-tools')?.getAttribute('title')).toBe(
      'rice, ice, score',
    );
    expect(row?.querySelector('[title="spawn, network"]')).not.toBeNull();
    expect(row?.querySelector('.settings-plugin-row-name')?.getAttribute('title')).toBe(pluginPath);
  });

  it('shows the plugin homepage and starts a creator update session from the update action', async () => {
    const homepage = 'https://github.com/Aa728848/dsh-chatgpt-subscription';
    stubServer({
      plugins: () =>
        Promise.resolve(
          jsonResponse({
            plugins: [
              {
                id: 'subscription-hub',
                name: 'subscription-hub',
                source: 'process',
                status: 'ready',
                enabled: true,
                description: '订阅服务线路中心',
                version: '1.2.0',
                homepage,
                permissions: ['network', 'filesystem'],
                ui: { entry: 'index.html', title: '订阅服务' },
                path: 'C:\\Users\\MSUser\\.h-agent\\plugins\\subscription-hub',
              },
            ],
          }),
        ),
    });
    const onUpdatePlugin = vi.fn(async (_plugin: PluginInfo) => null);
    live = mount(
      <SettingsPage onBack={() => undefined} onUpdatePlugin={onUpdatePlugin} />,
    );
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'plugins');
    await waitFor(
      () => container.querySelector('[data-testid="settings-plugin-card"][data-plugin="subscription-hub"]') !== null,
    );

    const link = button(container, 'settings-plugin-homepage-subscription-hub');
    expect(link.getAttribute('href')).toBe(homepage);
    expect(link.getAttribute('target')).toBe('_blank');
    expect(link.getAttribute('rel')).toContain('noopener');

    const update = button(container, 'settings-plugin-update-subscription-hub');
    expect(update.textContent).toContain('更新');
    interact(() => {
      update.click();
    });
    await waitFor(() => onUpdatePlugin.mock.calls.length === 1);
    expect(onUpdatePlugin.mock.calls[0]?.[0]?.id).toBe('subscription-hub');
    expect(container.querySelector('[data-testid="settings-plugin-panel"]')).toBeNull();
  });

  it('toggles process plugins without opening their panel, and leaves built-ins switchless', async () => {
    let weatherEnabled = false;
    const calls = stubServer({
      plugins: () =>
        Promise.resolve(
          jsonResponse({
            plugins: [
              {
                id: 'files',
                name: '文件工具',
                source: 'builtin',
                status: 'ready',
                enabled: true,
                description: '内置文件工具',
              },
              {
                id: 'subscription-hub',
                name: 'subscription-hub',
                source: 'process',
                status: 'ready',
                enabled: weatherEnabled,
                description: '订阅服务线路中心',
                ui: { entry: 'index.html', title: '订阅服务' },
              },
            ],
          }),
        ),
      pluginToggle: (name, enabled) => {
        if (name === 'subscription-hub') weatherEnabled = enabled;
        return Promise.resolve(
          jsonResponse({ name, enabled, message: enabled ? 'enabled' : 'disabled' }),
        );
      },
    });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'plugins');
    await waitFor(
      () => container.querySelector('[data-testid="settings-plugin-toggle-subscription-hub"]') !== null,
    );

    const builtin = container.querySelector<HTMLElement>(
      '[data-testid="settings-plugin-card"][data-plugin="files"]',
    );
    expect(builtin).not.toBeNull();
    expect(builtin?.querySelector('[role="switch"]') ?? null).toBeNull();

    const row = container.querySelector<HTMLElement>(
      '[data-testid="settings-plugin-card"][data-plugin="subscription-hub"]',
    );
    const toggle = button(container, 'settings-plugin-toggle-subscription-hub');
    expect(row?.getAttribute('data-enabled')).toBe('false');
    expect(toggle.getAttribute('role')).toBe('switch');
    expect(toggle.getAttribute('aria-checked')).toBe('false');

    interact(() => {
      toggle.click();
    });
    await waitFor(
      () => button(container, 'settings-plugin-toggle-subscription-hub').getAttribute('aria-checked') === 'true',
    );
    expect(calls.calls.some((url) => url.endsWith('/api/plugins/subscription-hub/enable'))).toBe(true);
    expect(container.querySelector('[data-testid="settings-plugin-panel"]')).toBeNull();
    expect(
      row?.getAttribute('data-enabled'),
    ).toBe('true');

    interact(() => {
      button(container, 'settings-plugin-toggle-subscription-hub').click();
    });
    await waitFor(
      () => button(container, 'settings-plugin-toggle-subscription-hub').getAttribute('aria-checked') === 'false',
    );
    expect(calls.calls.some((url) => url.endsWith('/api/plugins/subscription-hub/disable'))).toBe(true);
    expect(container.querySelector('[data-testid="settings-plugin-panel"]')).toBeNull();
  });

  it('shows skills and experts from the report as read-only rows', async () => {
    stubServer({
      capabilities: () =>
        Promise.resolve(
          jsonResponse({
            skills: [{ name: 'office', detail: '文档读写', active: true }],
            experts: [{ name: 'reviewer', detail: '', active: false }],
          }),
        ),
    });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'overview');
    await waitFor(() => container.querySelector('[data-testid="settings-capabilities"]') !== null);
    const skills = container.querySelector('[data-testid="settings-skills"]');
    expect(skills?.textContent).toContain('office');
    expect(skills?.textContent).toContain('已提供');
    const experts = container.querySelector('[data-testid="settings-experts"]');
    expect(experts?.textContent).toContain('reviewer');
    expect(experts?.textContent).toContain('未提供');
    // 只读：这一节里没有 input，只有一个重试以外的按钮也不存在。
    expect(container.querySelector('[data-testid="settings-capabilities"] input')).toBeNull();

    // 筛选只改变视图，不改变报告，也不引入输入控件。
    interact(() => {
      button(container, 'settings-capabilities-filter-inactive').click();
    });
    const inactiveEntries = container.querySelectorAll('[data-testid="settings-capability-entry"]');
    expect(inactiveEntries).toHaveLength(1);
    expect(inactiveEntries[0]?.textContent).toContain('reviewer');
    expect(container.querySelector('[data-testid="settings-skills"]')?.textContent).toContain('当前筛选下没有条目');
    expect(container.querySelector('[data-testid="settings-capabilities"] input')).toBeNull();
  });

  it('says 读取中… while pending, then a failure with a retry — never an empty list', async () => {
    // 能力这一条读故意挂着不落地，才能停在「读取中」那一帧上看它写了什么。
    stubServer({ capabilities: () => new Promise<Response>(() => undefined) });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    openSection(container, 'overview');
    expect(container.querySelector('[data-testid="settings-capabilities-loading"]')?.textContent).toContain('读取中…');
    expect(container.querySelector('[data-testid="settings-capabilities"]')).toBeNull();
    live.unmount();

    // 换成必失败的服务器再挂一次：同一个组件此刻必须说「读不到」，而不是空着。
    stubServer({ capabilities: () => Promise.reject(new Error('连接被重置')) });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const second = live.container;
    openSection(second, 'overview');
    await waitFor(() => second.querySelector('[data-testid="settings-capabilities-error"]') !== null);
    expect(second.querySelector('[data-testid="settings-capabilities-error"]')?.textContent).toContain('连接被重置');
    expect(second.querySelector('[data-testid="settings-capabilities"]')).toBeNull();
    expect(second.querySelector('[data-testid="settings-capabilities-retry"]')).not.toBeNull();
  });

  it('says 未记录 for a group the report left empty', async () => {
    stubServer({ capabilities: () => Promise.resolve(jsonResponse({ skills: [], experts: [] })) });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    openSection(container, 'overview');
    await waitFor(() => container.querySelector('[data-testid="settings-capabilities"]') !== null);
    expect(container.querySelector('[data-testid="settings-skills"]')?.textContent).toContain('未记录');
  });

  it('splits plugins, market, integrations and the capability snapshot onto their own panels', async () => {
    stubServer({
      capabilities: () =>
        Promise.resolve(
          jsonResponse({
            skills: [{ name: 'office', detail: '文档读写', active: true }],
            mcp: [{ name: 'filesystem', detail: 'stdio · npx', active: true }],
          }),
        ),
    });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);

    openSection(container, 'skills');
    await waitFor(
      () => container.querySelector('#settings-skills [data-testid="settings-skills-summary"]') !== null,
    );
    const skills = container.querySelector('#settings-skills');
    // The runtime snapshot lives on the overview tab; this tab is only the disk editor.
    expect(skills?.querySelector('[data-testid="settings-capabilities"]')).toBeNull();
    expect(skills?.textContent).toContain('office');
    expect(skills?.textContent).not.toContain('filesystem');
    expect(container.querySelector('#settings-mcp')?.hasAttribute('hidden')).toBe(true);

    openSection(container, 'mcp');
    await waitFor(
      () => container.querySelector('#settings-mcp [data-testid="settings-mcp-summary"]') !== null,
    );
    const mcp = container.querySelector('#settings-mcp');
    expect(mcp?.querySelector('[data-testid="settings-capabilities"]')).toBeNull();
    expect(mcp?.textContent).not.toContain('office');

    openSection(container, 'market');
    await waitFor(() => container.querySelector('#settings-market .settings-market') !== null);
    const market = container.querySelector('#settings-market');
    expect(market?.querySelector('.settings-capability-block')).toBeNull();
    expect(market?.querySelector('[data-testid="settings-developer-nav"]')).toBeNull();
    expect(market?.textContent).toContain('插件市场');

    openSection(container, 'periphery');
    await waitFor(() => container.querySelector('#settings-periphery [data-testid="settings-periphery"]') !== null);
    const periphery = container.querySelector('#settings-periphery');
    expect(periphery?.textContent).toContain('接入与扩展');
    expect(periphery?.querySelector('[data-testid="settings-capabilities"]')).toBeNull();
    expect(periphery?.querySelector('[data-testid="settings-plugin-catalog"]')).toBeNull();

    openSection(container, 'overview');
    await waitFor(() => container.querySelector('#settings-overview [data-testid="settings-capabilities"]') !== null);
    const overview = container.querySelector('#settings-overview');
    expect(overview?.textContent).toContain('能力总览');
    expect(overview?.textContent).toContain('office');
    expect(overview?.textContent).toContain('filesystem');
    expect(overview?.querySelector('[data-testid="settings-periphery"]')).toBeNull();
  });
});

describe('SettingsPage sandbox section', () => {
  it('has no control that could change the policy', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    // 先等 /healthz 落地：请求回来时组件还会 setState，不等它就会以 act 警告的形式
    // 漂到下一个用例里去（那警告本身不是失败，但会掩盖真正的问题）。
    await waitFor(() => live !== null && live.container.querySelector('[data-testid="settings-version"]') !== null);
    const section = live.container.querySelector('[data-testid="settings-sandbox-readonly"]');
    if (section === null) throw new Error('missing sandbox section');
    expect(section.querySelectorAll('input, select, textarea, button, [contenteditable]').length).toBe(0);
    // 不是「没找到」，而是整节确实没有任何可交互元素。
    expect(section.querySelectorAll('[tabindex], [role="button"], [role="switch"], [role="slider"]').length).toBe(0);
  });

  it('explains that --sandbox and --approve decide, and why a switch would be a backdoor', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    await waitFor(() => live !== null && live.container.querySelector('[data-testid="settings-version"]') !== null);
    const text = live.container.querySelector('[data-testid="settings-sandbox-readonly"]')?.textContent ?? '';
    expect(text).toContain('--sandbox');
    expect(text).toContain('--approve');
    expect(text).toContain('后门');
  });
});

describe('SettingsPage about', () => {
  it('shows the version /healthz reported', async () => {
    stubServer();
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(container.querySelector('[data-testid="settings-version"]')?.textContent).toContain('0.4.0');
  });

  it('shows 「—」 rather than inventing a version when /healthz fails', async () => {
    stubServer({ health: () => Promise.resolve(jsonResponse({}, 404)) });
    live = mount(<SettingsPage onBack={() => undefined} />);
    const { container } = live;
    // 两条读（能力、版本）是异步的：先等它们落地再断言，否则请求回来时的 setState
    // 会落到 act() 外面，在 stderr 里留警告并掩盖下一个真问题。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    // 等的是「读完」，不是「文本以 — 开头」：读取中的那句话里也有一个破折号。
    await waitFor(() => container.querySelector('[data-testid="settings-version"]') !== null);
    expect(container.querySelector('[data-testid="settings-version"]')?.textContent).toContain('—');
    expect(container.textContent ?? '').not.toContain('0.4.0');
    expect(container.textContent ?? '').toContain('这个项目做什么');
  });
});