import { afterEach, describe, expect, it, vi } from 'vitest';
import { interact, mount, waitFor, type Mounted } from '../../test/render';

const api = vi.hoisted(() => ({
  getVoiceStatus: vi.fn(),
  synthesizeVoice: vi.fn(),
}));

vi.mock('../../api/control/periphery', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../api/control/periphery')>();
  return {
    ...actual,
    getVoiceStatus: api.getVoiceStatus,
    synthesizeVoice: api.synthesizeVoice,
  };
});

import { parseVoiceStatus, type VoiceStatus } from '../../api/control/periphery';
import { bytesToBase64 } from '../../audio/wav';
import { ReadAloudButton } from './ReadAloudButton';

let live: Mounted | null = null;

class FakeSource {
  buffer: unknown = null;
  onended: (() => void) | null = null;
  connect(): void {}
  disconnect(): void {}
  stop(): void {
    this.onended?.();
  }
  start(): void {
    setTimeout(() => this.onended?.(), 1);
  }
}

class FakeAudioContext {
  state = 'running';
  destination = {};
  private readonly startedAt = Date.now();
  get currentTime(): number {
    return 100 + (Date.now() - this.startedAt) / 1000;
  }
  createBuffer(_channels: number, length: number, sampleRate: number) {
    return {
      duration: length / sampleRate,
      getChannelData: () => new Float32Array(length),
    };
  }
  createBufferSource(): FakeSource {
    return new FakeSource();
  }
  resume(): Promise<void> {
    return Promise.resolve();
  }
  close(): Promise<void> {
    return Promise.resolve();
  }
}

function voiceStatus(overrides: { ready?: boolean; reason?: string; maxCharacters?: number } = {}): VoiceStatus {
  const ready = overrides.ready ?? true;
  return parseVoiceStatus({
    configured: true,
    maxBytes: 8192,
    accepts: ['audio/wav'],
    tempDir: '',
    stt: {
      preference: 'auto',
      language: 'auto',
      autoOrder: [],
      selection: { mode: 'auto', providerId: 'deepseek-asr', language: 'auto', effectiveLanguage: 'auto', ready },
      providers: [],
    },
    tts: {
      preference: 'auto',
      selected: 'deepseek-tts',
      mode: 'auto',
      ready,
      ...(overrides.reason !== undefined ? { reason: overrides.reason } : {}),
      voice: 'stella',
      autoOrder: [],
      providers: [
        {
          id: 'deepseek-tts',
          name: 'DeepSeek TTS',
          kind: 'deepseek-tts',
          location: 'cloud',
          enabled: true,
          availability: ready ? { phase: 'ready' } : { phase: 'unavailable', reason: overrides.reason ?? 'sign-in-required' },
          audio: { encoding: 'pcm-s16le', sampleRate: 16000 },
          maxCharacters: overrides.maxCharacters ?? 5000,
          voices: ['stella', 'tide'],
          voice: 'stella',
          config: {},
        },
      ],
    },
  });
}

function pcmAudioBase64(samples: number[]): string {
  const pcm = new Int16Array(samples);
  return bytesToBase64(new Uint8Array(pcm.buffer));
}

afterEach(() => {
  live?.unmount();
  live = null;
  api.getVoiceStatus.mockReset();
  api.synthesizeVoice.mockReset();
  vi.unstubAllGlobals();
});

describe('ReadAloudButton', () => {
  it('explains when no TTS provider is ready and does not synthesize', async () => {
    api.getVoiceStatus.mockResolvedValue(voiceStatus({ ready: false, reason: 'sign-in-required' }));
    live = mount(<ReadAloudButton text="Hello **world**" />);
    const button = live.container.querySelector<HTMLButtonElement>('[data-testid="read-aloud-button"]');
    expect(button).not.toBeNull();
    interact(() => button?.click());
    await waitFor(() => live!.container.querySelector('[role="alert"]') !== null);
    expect(api.synthesizeVoice).not.toHaveBeenCalled();
    expect(live.container.querySelector('[role="alert"]')?.textContent ?? '').not.toBe('');
  });

  it('segments long text and synthesizes each segment with the chosen voice', async () => {
    vi.stubGlobal('AudioContext', FakeAudioContext);
    api.getVoiceStatus.mockResolvedValue(voiceStatus({ maxCharacters: 9 }));
    api.synthesizeVoice.mockResolvedValue({
      audioBase64: pcmAudioBase64([100, -100, 200, -200]),
      sampleRate: 16000,
      providerId: 'deepseek-tts',
      voice: 'stella',
      bytes: 8,
      characters: 5,
    });
    live = mount(<ReadAloudButton text="第一句话内容。第二句话内容。第三句话内容。" />);
    const button = live.container.querySelector<HTMLButtonElement>('[data-testid="read-aloud-button"]');
    interact(() => button?.click());
    await waitFor(() => api.synthesizeVoice.mock.calls.length === 3, 4000);
    const texts = api.synthesizeVoice.mock.calls.map((call) => (call[0] as { text: string }).text);
    expect(texts).toEqual(['第一句话内容。', '第二句话内容。', '第三句话内容。']);
    expect(api.synthesizeVoice.mock.calls[0]?.[0]).toMatchObject({ voice: 'stella' });
    await waitFor(() => live!.container.querySelector('[data-testid="read-aloud-button"]')?.getAttribute('aria-pressed') === 'false', 4000);
  });

  it('stopping early prevents later segments from being requested', async () => {
    let resolveFirst: ((value: unknown) => void) | null = null;
    api.getVoiceStatus.mockResolvedValue(voiceStatus({ maxCharacters: 9 }));
    api.synthesizeVoice.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveFirst = resolve;
        }),
    );
    live = mount(<ReadAloudButton text="第一句话内容。第二句话内容。第三句话内容。" />);
    const button = live.container.querySelector<HTMLButtonElement>('[data-testid="read-aloud-button"]');
    interact(() => button?.click());
    await waitFor(() => api.synthesizeVoice.mock.calls.length === 1 && button?.getAttribute('aria-pressed') === 'true');
    interact(() => button?.click());
    expect(button?.getAttribute('aria-pressed')).toBe('false');
    (resolveFirst as ((value: unknown) => void) | null)?.({
      audioBase64: pcmAudioBase64([1, 2]),
      sampleRate: 16000,
      providerId: 'deepseek-tts',
      voice: 'stella',
      bytes: 4,
      characters: 5,
    });
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(api.synthesizeVoice).toHaveBeenCalledTimes(1);
    expect(button?.getAttribute('aria-pressed')).toBe('false');
  });
});