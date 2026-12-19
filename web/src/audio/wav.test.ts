import { describe, expect, it } from 'vitest';
import {
  bytesToBase64,
  decodePcm16Base64,
  encodePcm16Wav,
  floatToPcm16,
  mixBufferToMono,
  resampleLinear,
} from './wav';

describe('canonical WAV helpers', () => {
  it('wraps PCM16 in a 16 kHz mono WAV header', () => {
    const pcm = new Uint8Array([1, 0, 2, 0, 3, 0]);
    const wav = encodePcm16Wav(pcm, 16_000);
    const view = new DataView(wav.buffer);
    expect(wav.length).toBe(44 + pcm.length);
    expect(String.fromCharCode(...wav.subarray(0, 4))).toBe('RIFF');
    expect(String.fromCharCode(...wav.subarray(8, 12))).toBe('WAVE');
    expect(view.getUint32(24, true)).toBe(16_000);
    expect(view.getUint32(28, true)).toBe(32_000);
    expect(view.getUint16(20, true)).toBe(1);
    expect(view.getUint16(22, true)).toBe(1);
    expect(view.getUint16(34, true)).toBe(16);
    expect(view.getUint32(40, true)).toBe(pcm.length);
    expect(Array.from(wav.subarray(44))).toEqual([1, 0, 2, 0, 3, 0]);
  });

  it('clamps float samples when converting to signed PCM16', () => {
    const bytes = floatToPcm16(new Float32Array([-1, 1, 0, 2, -2]));
    const view = new DataView(bytes.buffer);
    expect(view.getInt16(0, true)).toBe(-32768);
    expect(view.getInt16(2, true)).toBe(32767);
    expect(view.getInt16(4, true)).toBe(0);
    expect(view.getInt16(6, true)).toBe(32767);
    expect(view.getInt16(8, true)).toBe(-32768);
  });

  it('mixes channels to mono and resamples length deterministically', () => {
    const fake = {
      numberOfChannels: 2,
      length: 4,
      getChannelData: (channel: number) => (channel === 0 ? new Float32Array([1, 1, 0, 0]) : new Float32Array([0, 1, 0, 1])),
    } as unknown as AudioBuffer;
    expect(Array.from(mixBufferToMono(fake))).toEqual([0.5, 1, 0, 0.5]);
    const resampled = resampleLinear(new Float32Array([0, 1, 0, 1, 0, 1, 0, 1]), 32_000, 16_000);
    expect(resampled.length).toBe(4);
    expect(resampled[0]).toBe(0);
  });

  it('round-trips PCM16 through base64', () => {
    const source = new Int16Array([-32768, -1, 0, 1, 32767, 1234]);
    const bytes = new Uint8Array(source.buffer.slice(0));
    const decoded = decodePcm16Base64(bytesToBase64(bytes));
    expect(Array.from(decoded)).toEqual(Array.from(source));
  });
});