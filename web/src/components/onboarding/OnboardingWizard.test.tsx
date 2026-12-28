import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OnboardingWizard } from './OnboardingWizard';
import type {
  ProviderReport,
} from '../../api/providers/providers';
import type {
  WizardClient,
  WizardSmoke,
  WizardState,
  WizardWorkspaceCheck,
} from '../../api/onboarding/wizard';
import { flush, interact, mount, typeInto, waitFor, type Mounted } from '../../test/render';

let live: Mounted | null = null;

afterEach(() => {
  live?.unmount();
  live = null;
  vi.unstubAllGlobals();
});

beforeEach(() => {
  localStorage.clear();
});

function emptyState(overrides: Partial<WizardState> = {}): WizardState {
  return {
    ready: false,
    providerReady: false,
    providerAvailable: false,
    provider: '',
    label: '',
    model: '',
    auth: 'api-key',
    credential: 'missing',
    workspace: '',
    workspaceExists: false,
    workspaceWritable: false,
    advice: [{ code: 'missing_provider', message: '' }],
    ...overrides,
  };
}

function readyState(): WizardState {
  return emptyState({
    ready: true,
    providerReady: true,
    providerAvailable: true,
    provider: 'openai',
    label: 'Line',
    model: 'gpt',
    credential: 'token-file',
    advice: [],
  });
}

/** Credential is in place, but the workspace has not been accepted yet, so the wizard continues. */
function configuredState(): WizardState {
  return emptyState({
    ready: false,
    providerReady: true,
    providerAvailable: true,
    provider: 'openai',
    label: 'Line',
    model: 'gpt',
    credential: 'token-file',
    advice: [],
  });
}

function emptyReport(): ProviderReport {
  return {
    available: false,
    provider: '',
    account: '',
    accountSeparated: false,
    label: '',
    model: '',
    api: '',
    endpoint: '',
    auth: '',
    credential: 'missing',
    contextWindowTokens: 0,
    maxOutputTokens: 0,
    defaults: { temperature: null, topP: null, maxOutputTokens: 0, reasoningEffort: '' },
    fallback: [],
    lines: [],
    note: '',
  };
}

function writableWorkspace(): WizardWorkspaceCheck {
  return { path: 'C:\\work\\repo', exists: true, writable: true, advice: [] };
}

function smokeReply(overrides: Partial<WizardSmoke> = {}): WizardSmoke {
  return {
    ran: true,
    ok: true,
    reason: 'ok',
    status: 200,
    latencyMs: 5,
    message: '',
    advice: null,
    ...overrides,
  };
}

function makeClient(options: {
  state?: WizardState;
  report?: ProviderReport;
  workspace?: WizardWorkspaceCheck;
  smoke?: WizardSmoke;
  rejectState?: boolean;
}): WizardClient {
  return {
    wizardState: vi.fn(async () => {
      if (options.rejectState) throw new Error('no route');
      return options.state ?? emptyState();
    }),
    providers: vi.fn(async () => options.report ?? emptyReport()),
    wizardCheckWorkspace: vi.fn(async () => options.workspace ?? writableWorkspace()),
    wizardSmoke: vi.fn(async () => options.smoke ?? smokeReply()),
    selectProvider: vi.fn(async () => ({
      provider: '', account: '', label: '', model: '', restartRequired: true, message: 'written',
    })),
    setProviderKey: vi.fn(async () => ({
      provider: '', account: '', label: '', model: '', restartRequired: true, message: 'written',
    })),
    startProviderOAuth: vi.fn(async () => ({ id: 'login-1', provider: '', account: '', state: 'waiting' })),
    providerOAuthStatus: vi.fn(async () => ({
      id: '', provider: '', account: '', state: 'waiting', url: '', code: '', message: '',
    })),
    probeProvider: vi.fn(async () => ({
      ok: true, provider: '', account: '', model: '', status: 200, latencyMs: 1, message: '',
    })),
  };
}

type Spy = ReturnType<typeof vi.fn>;

function spy(fn: unknown): Spy {
  return fn as Spy;
}

function render(client: WizardClient): Mounted {
  const view = mount(<OnboardingWizard client={client} />);
  live = view;
  return view;
}

const text = (view: Mounted) => view.container.textContent ?? '';

describe('OnboardingWizard', () => {
  it('hides itself when the process is already ready', async () => {
    const client = makeClient({ state: readyState() });
    const view = render(client);
    await waitFor(() => spy(client.wizardState).mock.calls.length === 1);
    await flush();
    expect(view.container.querySelector('[data-testid="wizard"]')).toBeNull();
  });

  it('degrades to nothing when the state route fails', async () => {
    const client = makeClient({ rejectState: true });
    const view = render(client);
    await flush();
    expect(view.container.querySelector('[data-testid="wizard"]')).toBeNull();
  });

  it('hides itself when a provider is already configured before the first run', async () => {
    const client = makeClient({ state: configuredState() });
    const view = render(client);
    await waitFor(() => spy(client.wizardState).mock.calls.length === 1);
    await flush();
    expect(view.container.querySelector('[data-testid="wizard"]')).toBeNull();
  });

  it('shows the provider step for an empty install with the next action disabled', async () => {
    const client = makeClient({ state: emptyState() });
    const view = render(client);
    await waitFor(() => view.container.querySelector('[data-testid="wizard-step-provider"]') !== null);
    const next = view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-next"]');
    expect(next).not.toBeNull();
    expect(next?.disabled).toBe(true);
  });

  it('walks provider, workspace and smoke to the result when checks pass', async () => {
    const client = makeClient({ state: emptyState() });
    let calls = 0;
    spy(client.wizardState).mockImplementation(async () => {
      calls += 1;
      return calls === 1 ? emptyState() : configuredState();
    });
    const view = render(client);
    await waitFor(() => view.container.querySelector('[data-testid="wizard-key-input"]') !== null);
    const key = view.container.querySelector<HTMLInputElement>('[data-testid="wizard-key-input"]');
    typeInto(key as HTMLInputElement, 'sk-test');
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-save-key"]')?.click());
    await waitFor(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-next"]')?.disabled === false);

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-next"]')?.click());
    await waitFor(() => view.container.querySelector('[data-testid="wizard-step-workspace"]') !== null);

    const input = view.container.querySelector<HTMLInputElement>('[data-testid="wizard-workspace-input"]');
    expect(input).not.toBeNull();
    typeInto(input as HTMLInputElement, 'C:\\work\\repo');
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-workspace-check"]')?.click());
    await waitFor(() => spy(client.wizardCheckWorkspace).mock.calls.length > 0);

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-next"]')?.click());
    await waitFor(() => view.container.querySelector('[data-testid="wizard-step-smoke"]') !== null);

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-smoke-run"]')?.click());
    await waitFor(() => view.container.querySelector('[data-testid="wizard-step-result"]') !== null);
    expect(text(view)).toContain('全部就绪');
  });

  it('shows the typed fix-it advice and a retry when the smoke request fails', async () => {
    const failing = smokeReply({
      ran: true,
      ok: false,
      reason: 'model_not_found',
      status: 404,
      message: 'model not found',
      advice: { code: 'model_not_found', message: 'model not found' },
    });
    const client = makeClient({ state: emptyState(), smoke: failing });
    let calls = 0;
    spy(client.wizardState).mockImplementation(async () => {
      calls += 1;
      return calls === 1 ? emptyState() : configuredState();
    });
    const view = render(client);
    await waitFor(() => view.container.querySelector('[data-testid="wizard-key-input"]') !== null);
    const key = view.container.querySelector<HTMLInputElement>('[data-testid="wizard-key-input"]');
    typeInto(key as HTMLInputElement, 'sk-test');
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-save-key"]')?.click());
    await waitFor(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-next"]')?.disabled === false);

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-next"]')?.click());
    await waitFor(() => view.container.querySelector('[data-testid="wizard-step-workspace"]') !== null);
    const input = view.container.querySelector<HTMLInputElement>('[data-testid="wizard-workspace-input"]');
    typeInto(input as HTMLInputElement, 'C:\\work\\repo');
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-workspace-check"]')?.click());
    await waitFor(() => spy(client.wizardCheckWorkspace).mock.calls.length > 0);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-next"]')?.click());
    await waitFor(() => view.container.querySelector('[data-testid="wizard-step-smoke"]') !== null);

    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-smoke-run"]')?.click());
    await waitFor(() => view.container.querySelector('[data-testid="wizard-advice"]') !== null);
    expect(text(view)).toContain('模型名不对');

    // Retry calls the smoke endpoint again instead of reusing the old failure.
    spy(client.wizardSmoke).mockClear();
    const runAgain = view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-smoke-run"]');
    expect(runAgain).not.toBeNull();
    interact(() => runAgain?.click());
    await waitFor(() => spy(client.wizardSmoke).mock.calls.length === 1);
  });

  it('skipping marks the wizard dismissed and hides it', async () => {
    const client = makeClient({ state: emptyState() });
    const view = render(client);
    await waitFor(() => view.container.querySelector('[data-testid="wizard-skip"]') !== null);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-skip"]')?.click());
    await flush();
    expect(view.container.querySelector('[data-testid="wizard"]')).toBeNull();
    expect(localStorage.getItem('h-agent.wizard-dismissed')).toBe('1');
  });

  it('the close button also dismisses the wizard', async () => {
    const client = makeClient({ state: emptyState() });
    const view = render(client);
    await waitFor(() => view.container.querySelector('[data-testid="wizard-close"]') !== null);
    interact(() => view.container.querySelector<HTMLButtonElement>('[data-testid="wizard-close"]')?.click());
    await flush();
    expect(view.container.querySelector('[data-testid="wizard"]')).toBeNull();
  });
});
