// 20 毫秒/200 毫秒帧式播放 PCM16（WebAudio），供朗读与试听共用。
//
// 每 200 ms 一帧排队，让浏览器在长文本合成期间就能开始发声；停止时立即
// 断开所有已排队帧，调用方的取消标记会阻止继续请求后续文本段。

const FRAME_MS = 200;

function audioContextCtor(): typeof AudioContext | undefined {
  if (typeof window === 'undefined') return undefined;
  const scoped = window as typeof window & { webkitAudioContext?: typeof AudioContext };
  return scoped.AudioContext ?? scoped.webkitAudioContext;
}

export class PcmPlayer {
  private context: AudioContext | null = null;
  private sources = new Set<AudioBufferSourceNode>();
  private nextTime = 0;

  private ensureContext(): AudioContext | null {
    if (this.context !== null) return this.context;
    const Ctor = audioContextCtor();
    if (Ctor === undefined) return null;
    try {
      this.context = new Ctor();
      return this.context;
    } catch {
      return null;
    }
  }

  /** 入队一段 PCM16（小端样本已解成 Int16Array）；无法播放时返回 false。 */
  enqueue(pcm: Int16Array, sampleRate: number): boolean {
    const context = this.ensureContext();
    if (context === null || pcm.length === 0 || sampleRate <= 0) return context !== null;
    if (context.state === 'suspended') {
      void context.resume().catch(() => undefined);
    }
    const frameSamples = Math.max(1, Math.round((sampleRate * FRAME_MS) / 1000));
    for (let offset = 0; offset < pcm.length; offset += frameSamples) {
      const chunk = pcm.subarray(offset, Math.min(pcm.length, offset + frameSamples));
      const buffer = context.createBuffer(1, chunk.length, sampleRate);
      const data = buffer.getChannelData(0);
      for (let index = 0; index < chunk.length; index += 1) {
        data[index] = (chunk[index] ?? 0) / 0x8000;
      }
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(context.destination);
      const startAt = Math.max(context.currentTime + 0.03, this.nextTime);
      source.start(startAt);
      this.nextTime = startAt + buffer.duration;
      this.sources.add(source);
      source.onended = () => {
        this.sources.delete(source);
      };
    }
    return true;
  }

  /** 等待已排队音频播放结束；`cancelled` 为真时立刻返回。 */
  async waitForEnd(cancelled: () => boolean): Promise<void> {
    while (!cancelled()) {
      const context = this.context;
      if (context === null) return;
      if (this.sources.size === 0 && context.currentTime >= this.nextTime - 0.02) return;
      await new Promise<void>((resolve) => {
        setTimeout(resolve, 80);
      });
    }
  }

  /** 立即停止播放并清空队列。 */
  stop(): void {
    for (const source of this.sources) {
      try {
        source.onended = null;
        source.stop();
        source.disconnect();
      } catch {
        // 已结束或尚未开始的帧停止失败不影响清理。
      }
    }
    this.sources.clear();
    this.nextTime = 0;
  }

  close(): void {
    this.stop();
    if (this.context !== null) {
      void this.context.close().catch(() => undefined);
      this.context = null;
    }
  }
}

/** 播放一小段 PCM 并等待播完，返回是否成功创建音频上下文。 */
export async function playPcmOnce(
  pcm: Int16Array,
  sampleRate: number,
  cancelled: () => boolean = () => false,
): Promise<boolean> {
  const player = new PcmPlayer();
  const ok = player.enqueue(pcm, sampleRate);
  if (!ok) {
    player.close();
    return false;
  }
  await player.waitForEnd(cancelled);
  player.close();
  return true;
}