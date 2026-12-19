// 浏览器录音 → 规范 WAV（16 kHz、单声道、PCM16）与 PCM 播放辅助。
//
// 云端转写与本地 SenseVoice 都只接受同一种规范录音；这里在离开发送前完成
// 解码、混单声道、重采样与 WAV 封装，避免服务端猜容器格式。浏览器没有
// WebAudio 时返回 null，由调用方决定是否退回原始录音（仅外部命令 Provider
// 能接受任意字节）。

export const CANONICAL_SAMPLE_RATE = 16_000;

/** 将有符号 16-bit PCM 样本（小端）包进 44 字节 WAV 头。 */
export function encodePcm16Wav(pcm: Uint8Array, sampleRate: number): Uint8Array {
  const dataLength = pcm.length - (pcm.length % 2);
  const out = new Uint8Array(44 + dataLength);
  const view = new DataView(out.buffer);
  const writeAscii = (offset: number, value: string) => {
    for (let index = 0; index < value.length; index += 1) {
      out[offset + index] = value.charCodeAt(index);
    }
  };
  writeAscii(0, 'RIFF');
  view.setUint32(4, 36 + dataLength, true);
  writeAscii(8, 'WAVE');
  writeAscii(12, 'fmt ');
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  writeAscii(36, 'data');
  view.setUint32(40, dataLength, true);
  out.set(pcm.subarray(0, dataLength), 44);
  return out;
}

/** Float32 [-1, 1] → 有符号 16-bit PCM 小端字节。 */
export function floatToPcm16(samples: Float32Array): Uint8Array {
  const out = new Uint8Array(samples.length * 2);
  const view = new DataView(out.buffer);
  for (let index = 0; index < samples.length; index += 1) {
    const value = Math.max(-1, Math.min(1, samples[index] ?? 0));
    const int16 = value < 0 ? Math.round(value * 0x8000) : Math.round(value * 0x7fff);
    view.setInt16(index * 2, Math.max(-0x8000, Math.min(0x7fff, int16)), true);
  }
  return out;
}

/** 把 AudioBuffer 混成单声道 Float32（各声道等权平均）。 */
export function mixBufferToMono(buffer: AudioBuffer): Float32Array {
  const channels = buffer.numberOfChannels;
  const length = buffer.length;
  const mono = new Float32Array(length);
  for (let channel = 0; channel < channels; channel += 1) {
    const data = buffer.getChannelData(channel);
    for (let index = 0; index < length; index += 1) {
      mono[index] = (mono[index] ?? 0) + (data[index] ?? 0);
    }
  }
  if (channels > 1) {
    for (let index = 0; index < length; index += 1) mono[index] = (mono[index] ?? 0) / channels;
  }
  return mono;
}

/** 线性插值重采样；浏览器有 OfflineAudioContext 时优先走它。 */
export function resampleLinear(samples: Float32Array, fromRate: number, toRate: number): Float32Array {
  if (fromRate === toRate || samples.length === 0) return samples;
  const ratio = fromRate / toRate;
  const length = Math.max(1, Math.floor(samples.length / ratio));
  const out = new Float32Array(length);
  for (let index = 0; index < length; index += 1) {
    const position = index * ratio;
    const left = Math.floor(position);
    const right = Math.min(samples.length - 1, left + 1);
    const fraction = position - left;
    out[index] = (samples[left] ?? 0) * (1 - fraction) + (samples[right] ?? 0) * fraction;
  }
  return out;
}

function audioContextCtor(): typeof AudioContext | undefined {
  if (typeof window === 'undefined') return undefined;
  const scoped = window as typeof window & { webkitAudioContext?: typeof AudioContext };
  return scoped.AudioContext ?? scoped.webkitAudioContext;
}

function offlineContextCtor(): typeof OfflineAudioContext | undefined {
  if (typeof window === 'undefined') return undefined;
  const scoped = window as typeof window & { webkitOfflineAudioContext?: typeof OfflineAudioContext };
  return scoped.OfflineAudioContext ?? scoped.webkitOfflineAudioContext;
}

async function decodeToMono(blob: Blob): Promise<{ mono: Float32Array; sampleRate: number } | null> {
  const Ctx = audioContextCtor();
  if (Ctx === undefined) return null;
  try {
    const bytes = await blob.arrayBuffer();
    const context = new Ctx();
    try {
      const decoded = await context.decodeAudioData(bytes.slice(0));
      return { mono: mixBufferToMono(decoded), sampleRate: decoded.sampleRate };
    } finally {
      void context.close().catch(() => undefined);
    }
  } catch {
    return null;
  }
}

async function resampleTo16k(mono: Float32Array, fromRate: number): Promise<Float32Array> {
  if (fromRate === CANONICAL_SAMPLE_RATE) return mono;
  const Offline = offlineContextCtor();
  if (Offline !== undefined && mono.length > 0) {
    try {
      const frames = Math.max(1, Math.ceil((mono.length / fromRate) * CANONICAL_SAMPLE_RATE));
      const context = new Offline(1, frames, CANONICAL_SAMPLE_RATE);
      const buffer = context.createBuffer(1, mono.length, fromRate);
      const copy = new Float32Array(mono.length);
      copy.set(mono);
      buffer.copyToChannel(copy, 0);
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(context.destination);
      source.start(0);
      const rendered = await context.startRendering();
      return rendered.getChannelData(0).slice();
    } catch {
      // Fall through to the deterministic linear resampler.
    }
  }
  return resampleLinear(mono, fromRate, CANONICAL_SAMPLE_RATE);
}

/** 把媒体容器录音解成 16 kHz 单声道 PCM16 WAV 字节。 */
export async function blobToCanonicalWav(blob: Blob): Promise<Uint8Array | null> {
  const decoded = await decodeToMono(blob);
  if (decoded === null || decoded.mono.length === 0) return null;
  const mono = await resampleTo16k(decoded.mono, decoded.sampleRate);
  return encodePcm16Wav(floatToPcm16(mono), CANONICAL_SAMPLE_RATE);
}

/** 字节 → base64（分块避免参数栈溢出）。 */
export function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunk = 0x2000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    const slice = bytes.subarray(offset, Math.min(bytes.length, offset + chunk));
    for (let index = 0; index < slice.length; index += 1) {
      binary += String.fromCharCode(slice[index] ?? 0);
    }
  }
  return btoa(binary);
}

/** base64 → Int16Array（小端 PCM），奇数长度时丢弃最后一个半样本。 */
export function decodePcm16Base64(encoded: string): Int16Array {
  const binary = atob(encoded);
  const frames = Math.floor(binary.length / 2);
  const out = new Int16Array(frames);
  for (let index = 0; index < frames; index += 1) {
    const low = binary.charCodeAt(index * 2);
    const high = binary.charCodeAt(index * 2 + 1);
    const value = (low | (high << 8)) & 0xffff;
    out[index] = value >= 0x8000 ? value - 0x10000 : value;
  }
  return out;
}