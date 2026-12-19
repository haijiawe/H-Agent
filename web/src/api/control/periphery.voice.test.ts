import { describe, expect, it } from 'vitest';
import { AgentClient } from '../core/client';
import {
  cancelVoicePrepare,
  deleteVoiceProvider,
  getVoiceStatus,
  parseVoiceStatus,
  prepareVoiceProvider,
  saveVoicePreferences,
  synthesizeVoice,
  transcribeVoice,
  upsertVoiceProvider,
} from './periphery';

function fakeClient(payloads: unknown[], calls: Array<{ url: string; method: string; body?: string }>): AgentClient {
  let index = 0;
  const fetchImpl = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    calls.push({
      url: String(input),
      method: init?.method ?? 'GET',
      ...(typeof init?.body === 'string' ? { body: init.body } : {}),
    });
    const value = payloads[Math.min(index, payloads.length - 1)];
    index += 1;
    return new Response(JSON.stringify(value), {
      status: 200,
      headers: { 'Content-Type': 'application/json' },
    });
  };
  return new AgentClient({
    baseUrl: 'http://example.test',
    token: 't',
    fetchImpl: fetchImpl as unknown as typeof fetch,
  });
}

describe('voice provider status parsing', () => {
  it('parses STT/TTS provider rosters, preparation progress and selection', () => {
    const parsed = parseVoiceStatus({
      configured: true,
      maxBytes: 8192,
      accepts: ['audio/wav'],
      tempDir: '/tmp/voice',
      stt: {
        preference: 'auto',
        language: 'zh',
        autoOrder: ['deepseek-asr', 'sensevoice-local'],
        selection: {
          mode: 'auto',
          providerId: 'deepseek-asr',
          language: 'zh',
          effectiveLanguage: 'auto',
          ready: true,
        },
        providers: [
          {
            id: 'deepseek-asr',
            name: 'DeepSeek ASR',
            kind: 'deepseek-asr',
            location: 'cloud',
            enabled: true,
            languages: ['auto'],
            availability: { phase: 'ready' },
            preparation: { phase: 'unavailable', steps: [] },
            capabilities: { maxBytes: 8388608, maxDurationSeconds: 120, timeoutMs: 30000, streaming: false, sendsCanonicalWave: true },
            config: { apiKeySet: true },
            downloadSources: [],
          },
          {
            id: 'sensevoice-local',
            name: 'SenseVoice',
            kind: 'sensevoice-local',
            location: 'host-local',
            enabled: true,
            languages: ['auto', 'zh', 'en'],
            availability: { phase: 'unavailable', reason: 'preparation-required' },
            preparation: {
              phase: 'downloading',
              resource: 'model.int8.onnx',
              completedBytes: 50,
              totalBytes: 100,
              step: 'model',
              steps: ['check', 'model', 'vad', 'verify'],
            },
            capabilities: { maxBytes: 8388608, maxDurationSeconds: 120, timeoutMs: 30000, streaming: false, sendsCanonicalWave: true },
            config: {},
            downloadSources: ['https://huggingface.co', 'https://hf-mirror.com'],
            setupEstimate: { recommendedDiskBytes: 241357257, expectedMemoryBytes: 536870912, minimumMinutes: 2, maximumMinutes: 15 },
          },
        ],
      },
      tts: {
        preference: 'auto',
        selected: 'deepseek-tts',
        mode: 'auto',
        ready: false,
        reason: 'sign-in-required',
        voice: 'stella',
        autoOrder: ['deepseek-tts'],
        providers: [
          {
            id: 'deepseek-tts',
            name: 'DeepSeek TTS',
            kind: 'deepseek-tts',
            location: 'cloud',
            enabled: true,
            availability: { phase: 'unavailable', reason: 'sign-in-required' },
            audio: { encoding: 'pcm-s16le', sampleRate: 24000 },
            maxCharacters: 5000,
            voices: ['stella', 'tide'],
            voice: 'stella',
            config: {},
          },
        ],
      },
    });
    expect(parsed.configured).toBe(true);
    expect(parsed.stt?.selection.providerId).toBe('deepseek-asr');
    expect(parsed.stt?.providers[1]).toMatchObject({
      id: 'sensevoice-local',
      location: 'host-local',
      setupEstimate: { recommendedDiskBytes: 241357257 },
      preparation: { phase: 'downloading', completedBytes: 50, totalBytes: 100, step: 'model' },
    });
    expect(parsed.stt?.providers[1]?.downloadSources).toEqual(['https://huggingface.co', 'https://hf-mirror.com']);
    expect(parsed.tts?.providers[0]).toMatchObject({
      id: 'deepseek-tts',
      availability: { phase: 'unavailable', reason: 'sign-in-required' },
      audio: { encoding: 'pcm-s16le', sampleRate: 24000 },
      voices: ['stella', 'tide'],
    });
    expect(parsed.tts?.ready).toBe(false);
  });
});

describe('voice provider api calls', () => {
  it('uses the voice provider routes and includes explicit options', async () => {
    const calls: Array<{ url: string; method: string; body?: string }> = [];
    const statusPayload = { configured: false, maxBytes: 1, accepts: [], tempDir: '' };
    const preparationPayload = { providerId: 'sensevoice-local', preparation: { phase: 'checking', steps: ['check'] } };
    const client = fakeClient([
      statusPayload,
      statusPayload,
      statusPayload,
      statusPayload,
      statusPayload,
      preparationPayload,
      { providerId: 'sensevoice-local', preparation: { phase: 'cancelled', steps: [] } },
      { text: 'hello' },
      { audioBase64: 'AAA=', sampleRate: 24000, providerId: 'deepseek-tts', voice: 'stella', bytes: 2, characters: 5 },
    ], calls);

    await getVoiceStatus(client);
    await saveVoicePreferences({ stt: { providerId: 'auto', language: 'zh' }, tts: { providerId: 'openai-tts', voice: 'nova' } }, client);
    await upsertVoiceProvider('stt', 'my-cloud', { kind: 'openai-transcription', baseUrl: 'https://speech.example/v1', apiKey: 'sk' }, client);
    await deleteVoiceProvider('tts', 'openai-tts', client);
    await prepareVoiceProvider('sensevoice-local', 'https://hf-mirror.com', client);
    await cancelVoicePrepare('sensevoice-local', client);
    await transcribeVoice('AAA=', 'audio/wav', { providerId: 'my-cloud', language: 'en' }, client);
    await synthesizeVoice({ text: 'hello', providerId: 'deepseek-tts', voice: 'stella' }, client);

    expect(calls.map((call) => `${call.method} ${call.url.replace('http://example.test', '')}`)).toEqual([
      'GET /api/periphery/voice',
      'PUT /api/periphery/voice/preferences',
      'PUT /api/periphery/voice/providers/stt/my-cloud',
      'DELETE /api/periphery/voice/providers/tts/openai-tts',
      'POST /api/periphery/voice/stt/prepare',
      'POST /api/periphery/voice/stt/cancel',
      'POST /api/periphery/voice/transcribe',
      'POST /api/periphery/voice/tts',
    ]);
    expect(JSON.parse(calls[1]?.body ?? '{}')).toEqual({
      stt: { providerId: 'auto', language: 'zh' },
      tts: { providerId: 'openai-tts', voice: 'nova' },
    });
    expect(JSON.parse(calls[2]?.body ?? '{}')).toMatchObject({ kind: 'openai-transcription', apiKey: 'sk' });
    expect(JSON.parse(calls[4]?.body ?? '{}')).toEqual({ providerId: 'sensevoice-local', downloadSource: 'https://hf-mirror.com' });
    expect(JSON.parse(calls[6]?.body ?? '{}')).toMatchObject({ providerId: 'my-cloud', language: 'en' });
    expect(JSON.parse(calls[7]?.body ?? '{}')).toEqual({ text: 'hello', providerId: 'deepseek-tts', voice: 'stella' });
  });
});