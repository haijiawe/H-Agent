import { afterEach, describe, expect, it, vi } from 'vitest';
import { ProviderSection, type ProviderWriter } from './ProviderSection';
import type { ProviderDefaultsRequest, ProviderReport } from '../../api/providers/providers';
import { flush, interact, mount, typeInto, type Mounted } from '../../test/render';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
});

function report(overrides: Partial<ProviderReport> = {}): ProviderReport {
  return {
    available: true,
    provider: 'anthropic',
    account: '',
    accountSeparated: true,
    label: 'Claude subscription',
    model: 'claude-sonnet-4',
    api: 'anthropic',
    endpoint: 'api.anthropic.com',
    auth: 'oauth',
    credential: 'token-file',
    contextWindowTokens: 200000,
    maxOutputTokens: 8192,
    defaults: {
      temperature: null,
      topP: null,
      maxOutputTokens: 0,
      reasoningEffort: '',
    },
    fallback: [],
    lines: [
      {
        id: 'anthropic',
        label: 'Claude subscription',
        api: 'anthropic',
        endpoint: 'api.anthropic.com',
        auth: 'oauth',
        active: true,
        accounts: [
          { id: '', label: '默认', active: true },
          { id: 'work', label: 'work', active: false },
        ],
      },
      {
        id: 'glm-coding-plan-key',
        label: 'GLM Coding Plan (key)',
        api: 'openai',
        endpoint: 'open.bigmodel.cn',
        auth: 'api-key',
        active: false,
        accounts: [{ id: '', label: '默认', active: false }],
      },
    ],
    note: 'snapshot',
    ...overrides,
  };
}

function writer(overrides: Partial<ProviderWriter> = {}): ProviderWriter {
  return {
    selectProvider: vi.fn(async (provider: string, model: string, account: string) => ({
      provider,
      account,
      label: 'line',
      model,
      restartRequired: true,
      message: 'written; restart',
    })),
    selectModel: vi.fn(async (model: string) => ({
      model,
      runtime: true,
      message: 'switched',
    })),
    setProviderKey: vi.fn(
      async (provider: string, _key: string, model: string, account: string) => ({
        provider,
        account,
        label: 'line',
        model,
        restartRequired: true,
        message: 'key written; restart',
      }),
    ),
    startProviderOAuth: vi.fn(async (provider: string, account: string) => ({
      id: 'login-1',
      provider,
      account,
      state: 'starting',
    })),
    providerOAuthStatus: vi.fn(async () => ({
      id: 'login-1',
      provider: 'anthropic',
      account: '',
      state: 'waiting',
      url: 'https://example.test/authorize',
      code: 'ABCD',
      message: 'waiting',
    })),
    probeProvider: vi.fn(async (provider: string, model: string, account: string) => ({
      ok: true,
      provider,
      account,
      model,
      status: 200,
      latencyMs: 12,
      message: '线路已响应',
    })),
    saveProviderDefaults: vi.fn(async (request: ProviderDefaultsRequest) => ({
      provider: 'openai',
      model: request.model,
      defaults: {
        temperature: request.temperature,
        topP: request.topP,
        maxOutputTokens: request.maxOutputTokens,
        reasoningEffort: request.reasoningEffort,
      },
      restartRequired: true,
      message: 'saved; restart',
    })),
    customProviders: vi.fn(async () => ({
      providers: [],
      restartRequired: true,
      message: 'loaded',
    })),
    saveCustomProvider: vi.fn(async () => ({
      providers: [],
      restartRequired: true,
      message: 'saved',
    })),
    deleteCustomProvider: vi.fn(async () => ({
      providers: [],
      restartRequired: true,
      message: 'deleted',
    })),
    ...overrides,
  };
}

function text(container: HTMLElement): string {
  return container.textContent ?? '';
}

describe('ProviderSection', () => {
  it('names the running line, its credential source and its fallbacks', () => {
    live = mount(
      <ProviderSection
        report={report({
          fallback: [
            {
              name: 'backup',
              provider: 'openai',
              model: '',
              endpoint: 'api.openai.com',
              auth: 'api-key',
              credential: 'environment',
            },
          ],
        })}
        loading={false}
        error={null}
        onRetry={() => undefined}
      />,
    );
    const body = text(live.container);
    expect(body).toContain('Claude subscription');
    expect(body).toContain('claude-sonnet-4');
    expect(body).toContain('api.anthropic.com');
    expect(body).toContain('令牌文件');
    expect(body).toContain('200,000');
    expect(body).toContain('backup');
    expect(body).toContain('继承主线路');
    expect(body).toContain('没有提供写入口');
    expect(body).not.toContain('secret');
  });

  it('renders the built-in catalogue and switches an inactive line', async () => {
    const api = writer();
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        writer={api}
        onRetry={() => undefined}
      />,
    );
    const body = text(live.container);
    expect(body).toContain('内置线路');
    expect(body).toContain('当前');
    const activeCard = live.container.querySelector(
      '[data-testid="settings-provider-line-anthropic"]',
    );
    expect(activeCard?.classList.contains('is-active')).toBe(true);
    expect(activeCard?.querySelector('.settings-provider-line-facts')?.textContent).toContain(
      'api.anthropic.com',
    );
    expect(live.container.querySelector('.settings-provider-block .settings-list')).toBeNull();
    const button = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-switch-glm-coding-plan-key"]',
    );
    expect(button).not.toBeNull();
    interact(() => {
      button?.click();
    });
    await flush();
    expect(api.selectProvider).toHaveBeenCalledWith(
      'glm-coding-plan-key',
      'claude-sonnet-4',
      '',
    );
    expect(text(live.container)).toContain('written; restart');
  });

  it('writes an API key once, clears the field, and never renders the key', async () => {
    const api = writer();
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        writer={api}
        onRetry={() => undefined}
      />,
    );
    const configure = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-configure-glm-coding-plan-key"]',
    );
    expect(configure).not.toBeNull();
    interact(() => {
      configure?.click();
    });
    await flush();
    const input = live.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-provider-setup-key"]',
    );
    expect(input).not.toBeNull();
    if (input === null) return;
    typeInto(input, 'sk-test-secret');
    const submit = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-setup-save"]',
    );
    expect(submit).not.toBeNull();
    interact(() => {
      submit?.click();
    });
    await flush();
    expect(api.setProviderKey).toHaveBeenCalledWith(
      'glm-coding-plan-key',
      'sk-test-secret',
      'claude-sonnet-4',
      '',
    );
    expect(text(live.container)).not.toContain('sk-test-secret');
    expect(text(live.container)).toContain('key written; restart');
  });

  it('starts a browser login and renders the URL and user code, never a token', async () => {
    const api = writer();
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        writer={api}
        onRetry={() => undefined}
      />,
    );
    const login = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-oauth-anthropic"]',
    );
    expect(login).not.toBeNull();
    interact(() => {
      login?.click();
    });
    await flush();
    expect(api.startProviderOAuth).toHaveBeenCalledWith('anthropic', '');
    expect(text(live.container)).toContain('等待浏览器授权');
    expect(text(live.container)).toContain('打开授权页');
    expect(text(live.container)).toContain('ABCD');
    expect(text(live.container)).not.toContain('accessToken');
  });

  it('switches a stored named account and writes a key under a typed account', async () => {
    const api = writer();
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        writer={api}
        onRetry={() => undefined}
      />,
    );
    const account = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-account-anthropic-work"]',
    );
    expect(account).not.toBeNull();
    interact(() => {
      account?.click();
    });
    await flush();
    expect(api.selectProvider).toHaveBeenCalledWith('anthropic', 'claude-sonnet-4', 'work');

    interact(() => {
      live?.container
        .querySelector<HTMLButtonElement>(
          '[data-testid="settings-provider-configure-glm-coding-plan-key"]',
        )
        ?.click();
    });
    await flush();
    const keyAccount = live?.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-provider-setup-account"]',
    );
    const key = live?.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-provider-setup-key"]',
    );
    expect(keyAccount).not.toBeNull();
    expect(key).not.toBeNull();
    if (keyAccount === null || key === undefined || key === null) return;
    typeInto(keyAccount, 'team-b');
    typeInto(key, 'sk-account-key');
    interact(() => {
      live?.container
        .querySelector<HTMLButtonElement>('[data-testid="settings-provider-setup-save"]')
        ?.click();
    });
    await flush();
    expect(api.setProviderKey).toHaveBeenCalledWith(
      'glm-coding-plan-key',
      'sk-account-key',
      'claude-sonnet-4',
      'team-b',
    );
    expect(text(live.container)).not.toContain('sk-account-key');
  });

  it('probes the current line and reports status and latency without a credential', async () => {
    const api = writer();
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        writer={api}
        onRetry={() => undefined}
      />,
    );
    const probe = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-probe"]',
    );
    expect(probe).not.toBeNull();
    interact(() => {
      probe?.click();
    });
    await flush();
    expect(api.probeProvider).toHaveBeenCalledWith('', 'claude-sonnet-4', '');
    const result = live.container.querySelector('[data-testid="settings-provider-probe-result"]');
    expect(result?.textContent).toContain('线路已响应');
    expect(result?.textContent).toContain('HTTP 200');
    expect(result?.textContent).toContain('12 ms');
    expect(text(live.container)).not.toContain('token');
  });

  it('says the server has no snapshot instead of drawing an empty line', () => {
    live = mount(
      <ProviderSection
        report={report({ available: false, provider: '', label: '', lines: [] })}
        loading={false}
        error={null}
        onRetry={() => undefined}
      />,
    );
    expect(text(live.container)).toContain('没有提供线路快照');
    expect(live.container.querySelector('[data-testid="settings-provider"]')).toBeNull();
  });

  it('offers a retry when the request failed and there is no report', () => {
    const retry = vi.fn();
    live = mount(
      <ProviderSection report={null} loading={false} error="network down" onRetry={retry} />,
    );
    expect(text(live.container)).toContain('network down');
    const button = live.container.querySelector<HTMLButtonElement>('button');
    expect(button).not.toBeNull();
    interact(() => {
      button?.click();
    });
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it('fetches the live upstream catalog, shows declared metadata and fills a model', async () => {
    const api = writer();
    const catalog = vi.fn(async () => ({
      ok: true,
      provider: 'anthropic',
      account: '',
      status: 200,
      latencyMs: 42,
      message: '已从上游获取 2 个模型',
      truncated: false,
      models: [
        {
          id: 'claude-sonnet-4',
          name: 'Claude Sonnet 4',
          contextWindowTokens: 200000,
          maxOutputTokens: 8192,
          reasoning: true,
          reasoningEfforts: ['low', 'high'],
          capabilities: ['tools', 'vision', 'reasoning'],
          configured: true,
        },
        {
          id: 'claude-haiku-3',
          name: '',
          contextWindowTokens: 0,
          maxOutputTokens: 0,
          reasoning: false,
          reasoningEfforts: [],
          capabilities: [],
          configured: false,
        },
      ],
    }));
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        writer={api}
        catalog={catalog}
        onRetry={() => undefined}
      />,
    );
    const fetch = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-catalog"]',
    );
    expect(fetch).not.toBeNull();
    interact(() => {
      fetch?.click();
    });
    await flush();
    expect(catalog).toHaveBeenCalledWith('anthropic', '');
    const body = text(live.container);
    expect(body).toContain('已从上游获取 2 个模型');
    expect(body).toContain('claude-sonnet-4');
    expect(body).toContain('200,000');
    expect(body).toContain('8,192');
    expect(body).toContain('工具调用');
    expect(body).toContain('low');
    expect(body).toContain('能力未声明');

    const pick = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-catalog-model-claude-haiku-3"] button',
    );
    expect(pick).not.toBeNull();
    interact(() => {
      pick?.click();
    });
    const input = live.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-provider-model"]',
    );
    expect(input?.value).toBe('claude-haiku-3');
    expect(text(live.container)).toContain('已把 claude-haiku-3 填入下方模型框');
  });

  it('browses another line or account read-only without reusing the running model state', async () => {
    const catalog = vi.fn(async (provider: string, account: string) => ({
      ok: true,
      provider,
      account,
      status: 200,
      latencyMs: 18,
      message: `${provider}/${account} 1 个模型`,
      truncated: false,
      models: [
        {
          id: provider === 'glm-coding-plan-key' ? 'glm-4.6' : 'claude-sonnet-4',
          name: '',
          contextWindowTokens: 128000,
          maxOutputTokens: 4096,
          reasoning: false,
          reasoningEfforts: [],
          capabilities: ['tools'],
          configured: true,
        },
      ],
    }));
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        writer={writer()}
        catalog={catalog}
        onRetry={() => undefined}
      />,
    );
    const target = live.container.querySelector<HTMLSelectElement>(
      '[data-testid="settings-provider-catalog-target"]',
    );
    expect(target).not.toBeNull();
    expect(Array.from(target?.options ?? []).map((option) => option.textContent)).toEqual([
      'Claude subscription · 默认凭据',
      'Claude subscription · work',
      'GLM Coding Plan (key) · 默认凭据',
    ]);

    const fetch = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-catalog"]',
    );
    interact(() => {
      fetch?.click();
    });
    await flush();
    expect(catalog).toHaveBeenLastCalledWith('anthropic', '');
    expect(
      live.container.querySelector('[data-testid="settings-provider-catalog-summary"]'),
    ).not.toBeNull();

    const glm = Array.from(target?.options ?? []).find((option) =>
      (option.textContent ?? '').includes('GLM Coding Plan'),
    );
    expect(glm).toBeDefined();
    interact(() => {
      if (target !== null && glm !== undefined) {
        target.value = glm.value;
        target.dispatchEvent(new Event('change', { bubbles: true }));
      }
    });
    expect(
      live.container.querySelector('[data-testid="settings-provider-catalog-summary"]'),
    ).toBeNull();

    interact(() => {
      fetch?.click();
    });
    await flush();
    expect(catalog).toHaveBeenLastCalledWith('glm-coding-plan-key', '');
    const body = text(live.container);
    expect(body).toContain('glm-coding-plan-key/ 1 个模型');
    expect(body).toContain('glm-4.6');
    expect(body).toContain('非当前运行线路只读');
    expect(
      live.container.querySelector(
        '[data-testid="settings-provider-catalog-model-glm-4.6"] button',
      ),
    ).toBeNull();

    const work = Array.from(target?.options ?? []).find(
      (option) => option.textContent === 'Claude subscription · work',
    );
    expect(work).toBeDefined();
    interact(() => {
      if (target !== null && work !== undefined) {
        target.value = work.value;
        target.dispatchEvent(new Event('change', { bubbles: true }));
      }
    });
    interact(() => {
      fetch?.click();
    });
    await flush();
    expect(catalog).toHaveBeenLastCalledWith('anthropic', 'work');
    expect(text(live.container)).toContain('非当前运行线路只读');
    expect(
      live.container.querySelector(
        '[data-testid="settings-provider-catalog-model-claude-sonnet-4"] button',
      ),
    ).toBeNull();
  });

  it('applies a model on the running line without asking for a restart', async () => {
    const api = writer();
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        writer={api}
        onRetry={() => undefined}
      />,
    );
    const input = live.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-provider-model"]',
    );
    expect(input).not.toBeNull();
    typeInto(input as HTMLInputElement, 'claude-haiku-3');
    const apply = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-apply-model"]',
    );
    expect(apply).not.toBeNull();
    expect(apply?.disabled).toBe(false);
    interact(() => {
      apply?.click();
    });
    await flush();
    expect(api.selectModel).toHaveBeenCalledWith('claude-haiku-3');
    expect(text(live.container)).toContain('已切换到 claude-haiku-3；下一条消息生效。');
  });

  it('saves generation defaults with declared levels first and standard levels below', async () => {
    const api = writer();
    const catalog = vi.fn(async () => ({
      ok: true,
      provider: 'openai',
      account: '',
      status: 200,
      latencyMs: 5,
      message: '已从上游获取 1 个模型',
      truncated: false,
      models: [
        {
          id: 'gpt-test',
          name: '',
          contextWindowTokens: 100000,
          maxOutputTokens: 8000,
          reasoning: true,
          reasoningEfforts: ['low', 'high'],
          capabilities: ['tools', 'reasoning'],
          configured: true,
        },
      ],
    }));
    live = mount(
      <ProviderSection
        report={report({
          provider: 'openai',
          api: 'openai',
          model: 'gpt-test',
          label: 'OpenAI-compatible',
          defaults: {
            temperature: 0.2,
            topP: null,
            maxOutputTokens: 1024,
            reasoningEffort: '',
          },
        })}
        loading={false}
        error={null}
        writer={api}
        catalog={catalog}
        onRetry={() => undefined}
      />,
    );
    const fetch = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-catalog"]',
    );
    interact(() => {
      fetch?.click();
    });
    await flush();

    const temperature = live.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-provider-default-temperature"]',
    );
    const topP = live.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-provider-default-top-p"]',
    );
    const maxOutput = live.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-provider-default-max-output"]',
    );
    const reasoning = live.container.querySelector<HTMLSelectElement>(
      '[data-testid="settings-provider-default-reasoning"]',
    );
    expect(temperature?.value).toBe('0.2');
    expect(maxOutput?.value).toBe('1024');
    expect(reasoning?.disabled).toBe(false);
    expect(reasoning?.closest('label')?.querySelector('span')?.textContent).toBe(
      'Reasoning effort',
    );
    const reasoningLabels = Array.from(reasoning?.options ?? []).map((option) => option.textContent);
    expect(reasoningLabels).toEqual(
      expect.arrayContaining(['Provider default', 'Minimal', 'Low', 'Medium', 'High']),
    );
    expect(Array.from(reasoning?.options ?? []).map((option) => option.value)).toEqual([
      '',
      'low',
      'high',
      'minimal',
      'medium',
    ]);

    if (temperature !== null) typeInto(temperature, '0.5');
    if (topP !== null) typeInto(topP, '0.9');
    if (maxOutput !== null) typeInto(maxOutput, '2048');
    if (reasoning !== null) {
      interact(() => {
        reasoning.value = 'high';
        reasoning.dispatchEvent(new Event('change', { bubbles: true }));
      });
    }
    const save = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-default-save"]',
    );
    interact(() => {
      save?.click();
    });
    await flush();

    expect(api.saveProviderDefaults).toHaveBeenCalledWith({
      provider: '',
      model: 'gpt-test',
      temperature: 0.5,
      topP: 0.9,
      maxOutputTokens: 2048,
      reasoningEffort: 'high',
    });
    expect(text(live.container)).toContain('saved; restart');
    expect(temperature?.value).toBe('0.5');
    expect(topP?.value).toBe('0.9');
    expect(maxOutput?.value).toBe('2048');
    expect(reasoning?.value).toBe('high');

    const clear = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-default-clear"]',
    );
    interact(() => {
      clear?.click();
    });
    await flush();
    expect(api.saveProviderDefaults).toHaveBeenLastCalledWith({
      provider: '',
      model: 'gpt-test',
      temperature: null,
      topP: null,
      maxOutputTokens: 0,
      reasoningEffort: '',
    });
    expect(temperature?.value).toBe('');
    expect(maxOutput?.value).toBe('');
  });

  it('opens the reasoning select on a wire whose catalogue declares no levels', async () => {
    const catalog = vi.fn(async () => ({
      ok: true,
      provider: 'openai',
      account: '',
      status: 200,
      latencyMs: 5,
      message: 'fetched 1 model',
      truncated: false,
      models: [
        {
          id: 'deepseek-v4.1-flash',
          name: '',
          contextWindowTokens: 960000,
          maxOutputTokens: 64000,
          reasoning: true,
          reasoningEfforts: [],
          capabilities: ['tools', 'reasoning'],
          configured: true,
        },
      ],
    }));
    live = mount(
      <ProviderSection
        report={report({
          provider: 'openai',
          api: 'openai',
          model: 'deepseek-v4.1-flash',
          label: 'OpenAI-compatible',
        })}
        loading={false}
        error={null}
        writer={writer()}
        catalog={catalog}
        onRetry={() => undefined}
      />,
    );
    const fetch = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-provider-catalog"]',
    );
    interact(() => {
      fetch?.click();
    });
    await flush();

    const reasoning = live.container.querySelector<HTMLSelectElement>(
      '[data-testid="settings-provider-default-reasoning"]',
    );
    // A gateway that accepts the field but does not advertise levels must not
    // leave the operator with a disabled control.
    expect(reasoning?.disabled).toBe(false);
    expect(Array.from(reasoning?.options ?? []).map((option) => option.value)).toEqual([
      '',
      'minimal',
      'low',
      'medium',
      'high',
    ]);
    expect(text(live.container)).toContain('标准档位');
  });

  it('shows custom platforms as cards and activates one with its first model', async () => {
    const api = writer({
      customProviders: vi.fn(async () => ({
        providers: [
          {
            id: 'company-gateway',
            label: '公司网关',
            api: 'openai',
            baseUrl: 'https://gateway.example.com/v1',
            apiKeyEnv: '',
            models: [
              { id: 'deepseek-chat', name: 'DeepSeek Chat' },
              { id: 'deepseek-reasoner', name: '' },
            ],
            active: false,
            credential: 'missing',
          },
        ],
        restartRequired: true,
        message: 'loaded',
      })),
    });
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        onRetry={() => undefined}
        writer={api}
      />,
    );
    await flush();

    const card = live.container.querySelector('[data-testid="settings-custom-card-company-gateway"]');
    expect(card).not.toBeNull();
    expect(card?.textContent).toContain('公司网关');
    expect(card?.textContent).toContain('deepseek-chat');
    expect(card?.textContent).toContain('未发现凭据');

    const activate = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-custom-activate-company-gateway"]',
    );
    interact(() => {
      activate?.click();
    });
    await flush();
    expect(api.selectProvider).toHaveBeenCalledWith('company-gateway', 'deepseek-chat', '');

    const second = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-custom-model-company-gateway-deepseek-reasoner"]',
    );
    expect(second).not.toBeNull();
    interact(() => {
      second?.click();
    });
    await flush();
    expect(api.selectProvider).toHaveBeenLastCalledWith(
      'company-gateway',
      'deepseek-reasoner',
      '',
    );

    const probe = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-custom-probe-company-gateway"]',
    );
    expect(probe).not.toBeNull();
    interact(() => {
      probe?.click();
    });
    await flush();
    expect(api.probeProvider).toHaveBeenCalledWith('company-gateway', 'deepseek-chat', '');
    expect(text(live.container)).toContain('线路已响应');
    expect(text(live.container)).toContain('HTTP 200');
  });

  it('hot-switches a model on the active custom platform without re-selecting the line', async () => {
    const api = writer({
      customProviders: vi.fn(async () => ({
        providers: [
          {
            id: 'company-gateway',
            label: '公司网关',
            api: 'openai',
            baseUrl: 'https://gateway.example.com/v1',
            apiKeyEnv: '',
            models: [
              { id: 'deepseek-chat', name: 'DeepSeek Chat' },
              { id: 'deepseek-reasoner', name: '' },
            ],
            active: true,
            activeModel: 'deepseek-chat',
            credential: 'token-file',
          },
        ],
        restartRequired: true,
        message: 'loaded',
      })),
    });
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        onRetry={() => undefined}
        writer={api}
      />,
    );
    await flush();

    const chat = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-custom-model-company-gateway-deepseek-chat"]',
    );
    const reasoner = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-custom-model-company-gateway-deepseek-reasoner"]',
    );
    expect(chat?.getAttribute('aria-pressed')).toBe('true');
    expect(reasoner?.getAttribute('aria-pressed')).toBe('false');

    interact(() => {
      reasoner?.click();
    });
    await flush();
    expect(api.selectModel).toHaveBeenCalledWith('deepseek-reasoner');
    expect(api.selectProvider).not.toHaveBeenCalled();
  });

  it('fetches models from an unsaved custom form and only writes after save', async () => {
    const api = writer();
    const catalogDraft = vi.fn(async () => ({
      ok: true,
      provider: 'company-gateway',
      account: '',
      status: 200,
      latencyMs: 7,
      models: [
        {
          id: 'deepseek-chat',
          name: 'DeepSeek Chat',
          contextWindowTokens: 128000,
          maxOutputTokens: 8192,
          reasoning: false,
          reasoningEfforts: [],
          capabilities: ['tools'],
          configured: false,
        },
        {
          id: 'deepseek-reasoner',
          name: 'DeepSeek Reasoner',
          contextWindowTokens: 128000,
          maxOutputTokens: 8192,
          reasoning: true,
          reasoningEfforts: ['low', 'high'],
          capabilities: ['tools'],
          configured: false,
        },
      ],
      truncated: false,
      message: '已从上游获取 2 个模型',
    }));
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        onRetry={() => undefined}
        writer={api}
        catalogDraft={catalogDraft}
      />,
    );
    await flush();
    interact(() => {
      live?.container
        .querySelector<HTMLButtonElement>('[data-testid="settings-custom-add"]')
        ?.click();
    });
    await flush();
    expect(live.container.querySelectorAll('.settings-model-tab')).toHaveLength(2);
    const keyField = live.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-custom-key"]',
    )!;
    expect(keyField.type).toBe('password');
    interact(() => {
      live?.container
        .querySelector<HTMLButtonElement>('[data-testid="settings-custom-key-toggle"]')
        ?.click();
    });
    expect(keyField.type).toBe('text');
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-id"]')!,
      'company-gateway',
    );
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-label"]')!,
      '公司网关',
    );
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-base-url"]')!,
      'https://gateway.example.com/v1',
    );
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-key"]')!,
      'sk-draft-only',
    );
    interact(() => {
      live?.container
        .querySelector<HTMLButtonElement>('[data-testid="settings-custom-discover"]')
        ?.click();
    });
    await flush();

    expect(catalogDraft).toHaveBeenCalledWith({
      provider: 'company-gateway',
      api: 'openai',
      baseUrl: 'https://gateway.example.com/v1',
      apiKeyEnv: '',
      key: 'sk-draft-only',
    });
    expect(api.saveCustomProvider).not.toHaveBeenCalled();
    const picker = document.querySelector('[data-testid="settings-model-picker"]');
    expect(picker).not.toBeNull();
    interact(() => {
      picker
        ?.querySelector<HTMLInputElement>(
          '[data-testid="settings-model-picker-row-deepseek-reasoner"] input',
        )
        ?.click();
    });
    interact(() => {
      document
        .querySelector<HTMLButtonElement>('[data-testid="settings-model-picker-apply"]')
        ?.click();
    });
    await flush();

    const modelInput = live.container.querySelector<HTMLInputElement>(
      '[data-testid="settings-custom-model-id-0"]',
    );
    expect(modelInput?.value).toBe('deepseek-reasoner');
    expect(api.saveCustomProvider).not.toHaveBeenCalled();
    expect(text(live.container)).not.toContain('sk-draft-only');

    interact(() => {
      live?.container
        .querySelector<HTMLButtonElement>('[data-testid="settings-custom-save"]')
        ?.click();
    });
    await flush();
    expect(api.saveCustomProvider).toHaveBeenCalledWith({
      id: 'company-gateway',
      label: '公司网关',
      api: 'openai',
      baseUrl: 'https://gateway.example.com/v1',
      apiKeyEnv: '',
      models: [{ id: 'deepseek-reasoner', name: 'DeepSeek Reasoner' }],
    });
    expect(api.setProviderKey).toHaveBeenCalledWith(
      'company-gateway',
      'sk-draft-only',
      'deepseek-reasoner',
      '',
    );
  });

  it('refuses a new custom platform without an API key or environment reference', async () => {
    const api = writer();
    const view = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        onRetry={() => undefined}
        writer={api}
      />,
    );
    live = view;
    await flush();
    interact(() => {
      view.container.querySelector<HTMLButtonElement>('[data-testid="settings-custom-add"]')?.click();
    });
    await flush();
    typeInto(
      view.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-id"]')!,
      'company-gateway',
    );
    typeInto(
      view.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-label"]')!,
      '公司网关',
    );
    typeInto(
      view.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-base-url"]')!,
      'https://gateway.example.com/v1',
    );
    interact(() => {
      view.container
        .querySelector<HTMLButtonElement>('[data-testid="settings-custom-add-model"]')
        ?.click();
    });
    typeInto(
      view.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-model-id-0"]')!,
      'deepseek-chat',
    );
    interact(() => {
      view.container.querySelector<HTMLButtonElement>('[data-testid="settings-custom-save"]')?.click();
    });
    await flush();

    expect(api.saveCustomProvider).not.toHaveBeenCalled();
    expect(text(view.container)).toContain('凭据');
  });

  it('creates a custom platform and stores its key without keeping it in the form', async () => {
    const saved = {
      id: 'company-gateway',
      label: '公司网关',
      api: 'openai',
      baseUrl: 'https://gateway.example.com/v1',
      apiKeyEnv: '',
      models: [{ id: 'deepseek-chat', name: '' }],
      active: true,
      credential: 'token-file',
    };
    const api = writer({
      saveCustomProvider: vi.fn(async () => ({
        providers: [saved],
        restartRequired: true,
        message: 'saved',
      })),
    });
    live = mount(
      <ProviderSection
        report={report()}
        loading={false}
        error={null}
        onRetry={() => undefined}
        writer={api}
      />,
    );
    await flush();

    const add = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-custom-add"]',
    );
    interact(() => {
      add?.click();
    });
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-id"]')!,
      'company-gateway',
    );
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-label"]')!,
      '公司网关',
    );
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-base-url"]')!,
      'https://gateway.example.com/v1',
    );
    interact(() => {
      live?.container
        .querySelector<HTMLButtonElement>('[data-testid="settings-custom-add-model"]')
        ?.click();
    });
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-model-id-0"]')!,
      'deepseek-chat',
    );
    typeInto(
      live.container.querySelector<HTMLInputElement>('[data-testid="settings-custom-key"]')!,
      'custom-secret-key',
    );
    const save = live.container.querySelector<HTMLButtonElement>(
      '[data-testid="settings-custom-save"]',
    );
    interact(() => {
      save?.click();
    });
    await flush();

    expect(api.saveCustomProvider).toHaveBeenCalledWith({
      id: 'company-gateway',
      label: '公司网关',
      api: 'openai',
      baseUrl: 'https://gateway.example.com/v1',
      apiKeyEnv: '',
      models: [{ id: 'deepseek-chat', name: '' }],
    });
    expect(api.setProviderKey).toHaveBeenCalledWith(
      'company-gateway',
      'custom-secret-key',
      'deepseek-chat',
      '',
    );
    expect(live.container.querySelector('[data-testid="settings-custom-editor"]')).toBeNull();
    expect(text(live.container)).toContain('已保存并写入 key');
  });
});
