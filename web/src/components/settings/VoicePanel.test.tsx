import { afterEach, describe, expect, it, vi } from 'vitest';
import { interact, mount, typeInto, waitFor, type Mounted } from '../../test/render';

const api = vi.hoisted(() => ({
  getVoiceStatus: vi.fn(),
  saveVoicePreferences: vi.fn(),
  prepareVoiceProvider: vi.fn(),
  cancelVoicePrepare: vi.fn(),
  upsertVoiceProvider: vi.fn(),
  deleteVoiceProvider: vi.fn(),
  synthesizeVoice: vi.fn(),
}));

vi.mock('../../api/control/periphery', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../api/control/periphery')>();
  return {
    ...actual,
    getVoiceStatus: api.getVoiceStatus,
    saveVoicePreferences: api.saveVoicePreferences,
    prepareVoiceProvider: api.prepareVoiceProvider,
    cancelVoicePrepare: api.cancelVoicePrepare,
    upsertVoiceProvider: api.upsertVoiceProvider,
    deleteVoiceProvider: api.deleteVoiceProvider,
    synthesizeVoice: api.synthesizeVoice,
  };
});

import { parseVoiceStatus, type VoiceStatus } from '../../api/control/periphery';
import { VoicePanel } from './VoicePanel';

let live: Mounted | null = null;

function choose(element: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set;
  interact(() => {
    setter?.call(element, value);
    element.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

function buildStatus(overrides: { phase?: string; completedBytes?: number; totalBytes?: number; availabilityReason?: string } = {}): VoiceStatus {
  const phase = overrides.phase ?? 'unprepared';
  const reason = overrides.availabilityReason ?? 'preparation-required';
  return parseVoiceStatus({
    configured: true,
    maxBytes: 8_388_608,
    accepts: ['audio/wav'],
    tempDir: '/tmp/voice',
    stt: {
      preference: 'auto',
      language: 'auto',
      autoOrder: ['deepseek-asr', 'sensevoice-local'],
      selection: { mode: 'auto', providerId: 'deepseek-asr', language: 'auto', effectiveLanguage: 'auto', ready: true },
      providers: [
        {
          id: 'deepseek-asr',
          name: 'DeepSeek ASR',
          kind: 'deepseek-asr',
          location: 'cloud',
          enabled: true,
          languages: ['auto', 'zh'],
          availability: { phase: 'ready' },
          preparation: { phase: 'unavailable', steps: [] },
          capabilities: { maxBytes: 8_388_608, maxDurationSeconds: 120, timeoutMs: 30_000, streaming: false, sendsCanonicalWave: true },
          config: { apiKeySet: true, apiKeyEnvEffective: 'DEEPSEEK_API_KEY', apiKeyEnvSet: false, model: 'deepseek-asr' },
          downloadSources: [],
        },
        {
          id: 'sensevoice-local',
          name: 'SenseVoice (local)',
          kind: 'sensevoice-local',
          location: 'host-local',
          enabled: true,
          languages: ['auto', 'zh', 'en', 'ja', 'ko', 'yue'],
          availability: { phase: 'unavailable', reason },
          preparation: {
            phase,
            completedBytes: overrides.completedBytes ?? 0,
            totalBytes: overrides.totalBytes ?? 0,
            steps: ['check', 'model', 'vad', 'verify'],
          },
          capabilities: { maxBytes: 8_388_608, maxDurationSeconds: 120, timeoutMs: 30_000, streaming: false, sendsCanonicalWave: true },
          config: { commandEffective: 'sherpa-onnx-offline --tokens={tokens} --sense-voice-model={model} {input}' },
          downloadSources: ['https://huggingface.co', 'https://hf-mirror.com'],
          setupEstimate: { recommendedDiskBytes: 241357257, expectedMemoryBytes: 536870912, minimumMinutes: 2, maximumMinutes: 15 },
        },
      ],
    },
    tts: {
      preference: 'auto',
      selected: 'deepseek-tts',
      mode: 'auto',
      ready: true,
      voice: 'stella',
      autoOrder: ['deepseek-tts', 'openai-tts'],
      providers: [
        {
          id: 'deepseek-tts',
          name: 'DeepSeek TTS',
          kind: 'deepseek-tts',
          location: 'cloud',
          enabled: true,
          availability: { phase: 'ready' },
          audio: { encoding: 'pcm-s16le', sampleRate: 24000 },
          maxCharacters: 5000,
          voices: ['stella', 'tide'],
          voice: 'stella',
          config: { apiKeySet: true, apiKeyEnvEffective: 'DEEPSEEK_API_KEY', apiKeyEnvSet: false },
        },
        {
          id: 'openai-tts',
          name: 'OpenAI TTS',
          kind: 'openai-tts',
          location: 'cloud',
          enabled: true,
          availability: { phase: 'ready' },
          audio: { encoding: 'pcm-s16le', sampleRate: 24000 },
          maxCharacters: 4000,
          voices: ['alloy', 'nova'],
          voice: 'alloy',
          config: { apiKeySet: true, apiKeyEnvEffective: 'OPENAI_API_KEY', apiKeyEnvSet: false },
        },
      ],
    },
  });
}

afterEach(() => {
  live?.unmount();
  live = null;
  api.getVoiceStatus.mockReset();
  api.saveVoicePreferences.mockReset();
  api.prepareVoiceProvider.mockReset();
  api.cancelVoicePrepare.mockReset();
  api.upsertVoiceProvider.mockReset();
  api.deleteVoiceProvider.mockReset();
  api.synthesizeVoice.mockReset();
});

describe('VoicePanel', () => {
  it('renders multiple cloud/local providers and saves STT/TTS preferences', async () => {
    const status = buildStatus();
    api.getVoiceStatus.mockResolvedValue(status);
    api.saveVoicePreferences.mockResolvedValue(status);
    live = mount(<VoicePanel />);
    await waitFor(() => live!.container.querySelector('[data-testid="voice-stt-preference"]') !== null);
    expect(live.container.querySelectorAll('[data-testid^="voice-stt-provider-"]').length).toBe(2);
    expect(live.container.querySelectorAll('[data-testid^="voice-tts-provider-"]').length).toBe(2);
    expect(live.container.querySelector('[data-testid="voice-stt-summary"], [data-testid="voice-summary"]')?.textContent ?? '').not.toBe('');

    choose(live.container.querySelector<HTMLSelectElement>('[data-testid="voice-stt-preference"]')!, 'sensevoice-local');
    choose(live.container.querySelector<HTMLSelectElement>('[data-testid="voice-stt-language"]')!, 'zh');
    choose(live.container.querySelector<HTMLSelectElement>('[data-testid="voice-tts-preference"]')!, 'openai-tts');
    await waitFor(() => (live!.container.querySelector<HTMLSelectElement>('[data-testid="voice-tts-voice"]')?.value ?? '') === 'alloy');
    interact(() => live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-save-preferences"]')?.click());
    await waitFor(() => api.saveVoicePreferences.mock.calls.length === 1);
    expect(api.saveVoicePreferences.mock.calls[0]?.[0]).toEqual({
      stt: { providerId: 'sensevoice-local', language: 'zh' },
      tts: { providerId: 'openai-tts', voice: 'alloy' },
    });
    await waitFor(() => live!.container.querySelector('[data-testid="voice-panel-message"]') !== null);
  });

  it('downloads and cancels local SenseVoice preparation with the selected source', async () => {
    const initial = buildStatus();
    const downloading = buildStatus({ phase: 'downloading', completedBytes: 50, totalBytes: 100, availabilityReason: 'preparation-required' });
    const cancelled = buildStatus({ phase: 'cancelled' });
    api.getVoiceStatus
      .mockResolvedValueOnce(initial)
      .mockResolvedValueOnce(downloading)
      .mockResolvedValue(cancelled);
    api.prepareVoiceProvider.mockResolvedValue({ phase: 'checking', completedBytes: 0, totalBytes: 0, steps: ['check'] });
    api.cancelVoicePrepare.mockResolvedValue({ phase: 'cancelled', completedBytes: 0, totalBytes: 0, steps: [] });
    live = mount(<VoicePanel />);
    await waitFor(() => live!.container.querySelector('[data-testid="voice-prepare-sensevoice-local"]') !== null);
    const sourceSelect = live.container.querySelector<HTMLSelectElement>('[data-testid="voice-preparation-sensevoice-local"] select')!;
    choose(sourceSelect, 'https://hf-mirror.com');
    interact(() => live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-prepare-sensevoice-local"]')?.click());
    await waitFor(() => api.prepareVoiceProvider.mock.calls.length === 1);
    expect(api.prepareVoiceProvider.mock.calls[0]).toEqual(['sensevoice-local', 'https://hf-mirror.com']);
    await waitFor(() => live!.container.querySelector('[data-testid="voice-cancel-prepare-sensevoice-local"]') !== null);
    const phaseText = live.container.querySelector('[data-testid="voice-prep-phase-sensevoice-local"]')?.textContent ?? '';
    expect(phaseText).toContain('50');
    interact(() => live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-cancel-prepare-sensevoice-local"]')?.click());
    await waitFor(() => api.cancelVoicePrepare.mock.calls.length === 1);
    expect(api.cancelVoicePrepare.mock.calls[0]).toEqual(['sensevoice-local']);
    await waitFor(() => live!.container.querySelector('[data-testid="voice-cancel-prepare-sensevoice-local"]') === null);
  });

  it('validates provider id and saves a custom cloud provider', async () => {
    const status = buildStatus();
    api.getVoiceStatus.mockResolvedValue(status);
    api.upsertVoiceProvider.mockResolvedValue(status);
    live = mount(<VoicePanel />);
    await waitFor(() => live!.container.querySelector('[data-testid="voice-add-stt"]') !== null);
    interact(() => live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-add-stt"]')?.click());
    await waitFor(() => live!.container.querySelector('[data-testid="voice-provider-editor"]') !== null);
    typeInto(live.container.querySelector<HTMLInputElement>('[data-testid="voice-provider-id"]')!, 'auto');
    interact(() => live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-provider-save"]')?.click());
    await waitFor(() => live!.container.querySelector('[data-testid="voice-provider-editor"] [role="alert"]') !== null);
    expect(api.upsertVoiceProvider).not.toHaveBeenCalled();

    typeInto(live.container.querySelector<HTMLInputElement>('[data-testid="voice-provider-id"]')!, 'my-cloud');
    typeInto(live.container.querySelector<HTMLInputElement>('[data-testid="voice-provider-base-url"]')!, 'https://speech.example/v1');
    typeInto(live.container.querySelector<HTMLInputElement>('[data-testid="voice-provider-api-key"]')!, 'sk-secret');
    interact(() => live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-provider-save"]')?.click());
    await waitFor(() => api.upsertVoiceProvider.mock.calls.length === 1);
    const [scope, id, payload] = api.upsertVoiceProvider.mock.calls[0] as [string, string, Record<string, unknown>];
    expect(scope).toBe('stt');
    expect(id).toBe('my-cloud');
    expect(payload).toMatchObject({
      kind: 'openai-transcription',
      enabled: true,
      baseUrl: 'https://speech.example/v1',
      apiKey: 'sk-secret',
      languages: ['auto', 'zh', 'en'],
    });
    await waitFor(() => live!.container.querySelector('[data-testid="voice-provider-editor"]') === null);
  });
});