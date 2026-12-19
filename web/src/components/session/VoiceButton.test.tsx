import { afterEach, describe, expect, it, vi } from 'vitest';
import { interact, mount, waitFor, type Mounted } from '../../test/render';

const api = vi.hoisted(() => ({
  getVoiceStatus: vi.fn(),
  transcribeVoice: vi.fn(),
}));

vi.mock('../../api/control/periphery', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../api/control/periphery')>();
  return {
    ...actual,
    getVoiceStatus: api.getVoiceStatus,
    transcribeVoice: api.transcribeVoice,
  };
});

import { VoiceButton } from './VoiceButton';

let live: Mounted | null = null;

class FakeRecorder {
  state = 'inactive';
  mimeType = 'audio/webm';
  ondataavailable: ((event: { data: Blob }) => void) | null = null;
  onstop: (() => void) | null = null;
  onerror: (() => void) | null = null;
  start(): void {
    this.state = 'recording';
  }
  stop(): void {
    this.state = 'inactive';
    this.ondataavailable?.({ data: new Blob(['abc'], { type: 'audio/webm' }) });
    this.onstop?.();
  }
}

afterEach(() => {
  live?.unmount();
  live = null;
  api.getVoiceStatus.mockReset();
  api.transcribeVoice.mockReset();
  vi.unstubAllGlobals();
});

describe('VoiceButton', () => {
  it('stays disabled when the local ASR command is not configured', async () => {
    api.getVoiceStatus.mockResolvedValue({ configured: false, hint: 'set H_AGENT_ASR_CMD', maxBytes: 8, accepts: [], tempDir: '' });
    live = mount(<VoiceButton onText={vi.fn()} />);
    await waitFor(() => live!.container.querySelector('[data-testid="voice-button"]') !== null);
    const button = live.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]');
    expect(button?.disabled).toBe(true);
    expect(button?.title).toContain('H_AGENT_ASR_CMD');
  });

  it('records, transcribes, and hands the text back', async () => {
    api.getVoiceStatus.mockResolvedValue({ configured: true, maxBytes: 1024, accepts: ['audio/webm'], tempDir: '' });
    api.transcribeVoice.mockResolvedValue('hello voice');
    vi.stubGlobal('MediaRecorder', FakeRecorder);
    Object.defineProperty(navigator, 'mediaDevices', {
      configurable: true,
      value: { getUserMedia: vi.fn(async () => ({ getTracks: () => [{ stop: vi.fn() }] })) },
    });
    const onText = vi.fn();
    live = mount(<VoiceButton onText={onText} />);
    await waitFor(() => {
      const button = live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]');
      return button !== null && !button.disabled;
    }, 10000);

    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]')?.click();
    });
    await waitFor(() => live!.container.querySelector('[data-testid="voice-button-cancel"]') !== null, 10000);
    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]')?.click();
    });
    await waitFor(() => onText.mock.calls.length > 0, 10000);

    expect(api.transcribeVoice).toHaveBeenCalledWith(expect.any(String), 'audio/webm');
    expect(onText).toHaveBeenCalledWith('hello voice');
  });

  it('discards the clip when cancelled', async () => {
    api.getVoiceStatus.mockResolvedValue({ configured: true, maxBytes: 1024, accepts: [], tempDir: '' });
    vi.stubGlobal('MediaRecorder', FakeRecorder);
    Object.defineProperty(navigator, 'mediaDevices', {
      configurable: true,
      value: { getUserMedia: vi.fn(async () => ({ getTracks: () => [{ stop: vi.fn() }] })) },
    });
    const onText = vi.fn();
    live = mount(<VoiceButton onText={onText} />);
    await waitFor(() => {
      const button = live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]');
      return button !== null && !button.disabled;
    }, 10000);
    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]')?.click();
    });
    await waitFor(() => live!.container.querySelector('[data-testid="voice-button-cancel"]') !== null, 10000);
    interact(() => {
      live?.container.querySelector<HTMLButtonElement>('[data-testid="voice-button-cancel"]')?.click();
    });
    await waitFor(() => live!.container.querySelector('[data-testid="voice-button-cancel"]') === null, 10000);
    expect(api.transcribeVoice).not.toHaveBeenCalled();
    expect(onText).not.toHaveBeenCalled();
  });

  it('converts a recording to a canonical 16 kHz WAV before uploading', async () => {
    api.getVoiceStatus.mockResolvedValue({ configured: true, maxBytes: 1024, accepts: ['audio/wav'], tempDir: '' });
    api.transcribeVoice.mockResolvedValue('canonical');
    vi.stubGlobal('MediaRecorder', FakeRecorder);
    class FakeAudioContext {
      async decodeAudioData() {
        return {
          numberOfChannels: 1,
          length: 2,
          sampleRate: 32000,
          getChannelData: () => new Float32Array([0, 0.5]),
        };
      }
      close() {
        return Promise.resolve();
      }
    }
    class FakeOfflineAudioContext {
      destination = {};
      constructor(_channels: number, _length: number, _rate: number) {}
      createBuffer(_channels: number, length: number) {
        return { copyToChannel: () => undefined, data: new Float32Array(length) };
      }
      createBufferSource() {
        return { buffer: null, connect: () => undefined, start: () => undefined };
      }
      async startRendering() {
        return { getChannelData: () => new Float32Array([0, 0.5]) };
      }
    }
    vi.stubGlobal('AudioContext', FakeAudioContext);
    vi.stubGlobal('OfflineAudioContext', FakeOfflineAudioContext);
    Object.defineProperty(navigator, 'mediaDevices', {
      configurable: true,
      value: { getUserMedia: vi.fn(async () => ({ getTracks: () => [{ stop: vi.fn() }] })) },
    });
    const onText = vi.fn();
    live = mount(<VoiceButton onText={onText} />);
    await waitFor(() => {
      const button = live!.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]');
      return button !== null && !button.disabled;
    }, 10000);
    interact(() => live?.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]')?.click());
    await waitFor(() => live!.container.querySelector('[data-testid="voice-button-cancel"]') !== null, 10000);
    interact(() => live?.container.querySelector<HTMLButtonElement>('[data-testid="voice-button"]')?.click());
    await waitFor(() => onText.mock.calls.length > 0, 10000);
    expect(onText).toHaveBeenCalledWith('canonical');
    expect(api.transcribeVoice).toHaveBeenCalledWith(expect.any(String), 'audio/wav');
    const encoded = api.transcribeVoice.mock.calls[0]?.[0] as string;
    expect(atob(encoded).slice(0, 4)).toBe('RIFF');
  });
});