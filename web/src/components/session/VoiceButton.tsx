// 输入框语音按钮：录音 → 规范 WAV（16 kHz 单声道 PCM16）→
// /api/periphery/voice/transcribe → 追加草稿。
//
// 能力状态先查 /api/periphery/voice（包含 Provider 列表与当前选择）；没有就绪
// Provider 或浏览器不支持 MediaRecorder 时按钮禁用并给出提示，不假装可用。
// 迟到结果（切会话/组件卸载/取消）不会写回草稿；插入被拒绝时转写文本仍留在
// 本组件的错误提示旁，供用户手动复制或重试。
import { useEffect, useRef, useState } from 'react';
import { t as ui } from '../../i18n';
import {
  getVoiceStatus,
  transcribeVoice,
  type VoiceStatus,
} from '../../api/control/periphery';
import { blobToCanonicalWav, bytesToBase64, CANONICAL_SAMPLE_RATE } from '../../audio/wav';
import { voiceErrorText } from '../../audio/voiceErrors';

type VoiceState = 'idle' | 'recording' | 'transcribing';

export interface VoiceButtonProps {
  onText: (text: string) => void;
  disabled?: boolean;
  className?: string;
}

function blobToBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result ?? '');
      const comma = result.indexOf(',');
      resolve(comma >= 0 ? result.slice(comma + 1) : result);
    };
    reader.onerror = () => reject(new Error('audio read failed'));
    reader.readAsDataURL(blob);
  });
}

function formatSeconds(value: number): string {
  const minutes = Math.floor(value / 60);
  const seconds = value % 60;
  return `${String(minutes).padStart(2, '0')}:${String(seconds).padStart(2, '0')}`;
}

function MicIcon({ recording }: { recording: boolean }) {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden focusable="false">
      <rect x="5.5" y="1.5" width="5" height="8" rx="2.5" fill={recording ? 'currentColor' : 'none'} stroke="currentColor" strokeWidth="1.4" />
      <path d="M3.5 7.5a4.5 4.5 0 0 0 9 0M8 12v2.5M5.5 14.5h5" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
    </svg>
  );
}

export function VoiceButton({ onText, disabled = false, className }: VoiceButtonProps) {
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [state, setState] = useState<VoiceState>('idle');
  const [seconds, setSeconds] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [rejectedText, setRejectedText] = useState<string | null>(null);
  const recorderRef = useRef<MediaRecorder | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const chunksRef = useRef<Blob[]>([]);
  const generationRef = useRef(0);
  const onTextRef = useRef(onText);
  onTextRef.current = onText;

  useEffect(() => {
    let cancelled = false;
    getVoiceStatus().then(
      (next) => {
        if (!cancelled) setStatus(next);
      },
      () => {
        if (!cancelled) setStatus(null);
      },
    );
    return () => {
      cancelled = true;
      generationRef.current += 1;
      const recorder = recorderRef.current;
      if (recorder !== null && recorder.state !== 'inactive') {
        recorder.stop();
      }
      streamRef.current?.getTracks().forEach((track) => track.stop());
      streamRef.current = null;
    };
  }, []);

  useEffect(() => {
    if (state !== 'recording') return undefined;
    const timer = window.setInterval(() => setSeconds((value) => value + 1), 1000);
    return () => window.clearInterval(timer);
  }, [state]);

  const stopStream = () => {
    streamRef.current?.getTracks().forEach((track) => track.stop());
    streamRef.current = null;
  };

  const selectedProvider = status?.stt?.providers.find(
    (provider) => provider.id === status.stt?.selection.providerId,
  );
  const byteLimit = (() => {
    const statusLimit = status?.maxBytes ?? 0;
    const providerLimit = selectedProvider?.capabilities.maxBytes ?? 0;
    if (statusLimit > 0 && providerLimit > 0) return Math.min(statusLimit, providerLimit);
    return statusLimit || providerLimit;
  })();
  const durationLimit = selectedProvider?.capabilities.maxDurationSeconds ?? 0;

  const submitClip = (blob: Blob, generation: number) => {
    setState('transcribing');
    setRejectedText(null);
    const finish = (text: string) => {
      if (generation !== generationRef.current) return;
      setState('idle');
      const trimmed = text.trim();
      if (trimmed === '') return;
      try {
        onTextRef.current(trimmed);
      } catch {
        setRejectedText(trimmed);
      }
    };
    const fail = (err: unknown) => {
      if (generation !== generationRef.current) return;
      setState('idle');
      setError(voiceErrorText(err, 'settings.voice.failed'));
    };
    void (async () => {
      let encoded = '';
      let mimeType = blob.type || 'audio/webm';
      try {
        const wav = await blobToCanonicalWav(blob);
        if (generation !== generationRef.current) return;
        if (wav !== null) {
          const durationSeconds =
            Math.max(0, wav.length - 44) / (CANONICAL_SAMPLE_RATE * 2);
          if (durationLimit > 0 && durationSeconds > durationLimit) {
            setState('idle');
            setError(ui('settings.voice.tooLong', { v1: String(Math.round(durationLimit)) }));
            return;
          }
          if (byteLimit > 0 && wav.length > byteLimit) {
            setState('idle');
            setError(ui('settings.voice.tooLarge', { v1: String(byteLimit) }));
            return;
          }
          encoded = bytesToBase64(wav);
          mimeType = 'audio/wav';
        } else {
          if (byteLimit > 0 && blob.size > byteLimit) {
            setState('idle');
            setError(ui('settings.voice.tooLarge', { v1: String(byteLimit) }));
            return;
          }
          encoded = await blobToBase64(blob);
        }
      } catch {
        if (generation !== generationRef.current) return;
        setState('idle');
        setError(ui('settings.voice.failed'));
        return;
      }
      if (generation !== generationRef.current) return;
      transcribeVoice(encoded, mimeType).then(finish, fail);
    })();
  };

  const start = async () => {
    setError(null);
    setRejectedText(null);
    if (!navigator.mediaDevices || typeof MediaRecorder === 'undefined') {
      setError(ui('settings.voice.unsupported'));
      return;
    }
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      streamRef.current = stream;
      const recorder = new MediaRecorder(stream);
      recorderRef.current = recorder;
      chunksRef.current = [];
      const generation = generationRef.current;
      recorder.ondataavailable = (event) => {
        if (event.data.size > 0) chunksRef.current.push(event.data);
      };
      recorder.onerror = () => {
        stopStream();
        if (generation !== generationRef.current) return;
        setState('idle');
        setError(ui('settings.voice.failed'));
      };
      recorder.onstop = () => {
        stopStream();
        if (generation !== generationRef.current) {
          setState('idle');
          return;
        }
        const mimeType = recorder.mimeType || 'audio/webm';
        const blob = new Blob(chunksRef.current, { type: mimeType });
        chunksRef.current = [];
        submitClip(blob, generation);
      };
      setState('recording');
      setSeconds(0);
      recorder.start();
    } catch {
      stopStream();
      setError(ui('settings.voice.permissionDenied'));
    }
  };

  const stop = () => {
    const recorder = recorderRef.current;
    if (recorder === null || recorder.state === 'inactive') return;
    setState('transcribing');
    recorder.stop();
  };

  const cancel = () => {
    generationRef.current += 1;
    const recorder = recorderRef.current;
    if (recorder !== null && recorder.state !== 'inactive') {
      recorder.stop();
    } else {
      setState('idle');
    }
  };

  const configured = status?.configured === true;
  const title = !configured
    ? (status?.hint ?? ui('settings.voice.notConfigured'))
    : state === 'recording'
      ? ui('settings.voice.stop')
      : ui('settings.voice.start');

  return (
    <span className={['voice-button-wrap', className].filter(Boolean).join(' ')} data-testid="voice-button-wrap">
      <button
        type="button"
        className={['composer-voice', state === 'recording' ? 'is-recording' : ''].filter(Boolean).join(' ')}
        data-testid="voice-button"
        aria-label={title}
        title={title}
        disabled={disabled || !configured || state === 'transcribing'}
        onClick={() => {
          if (state === 'recording') stop();
          else if (state === 'idle') void start();
        }}
      >
        <MicIcon recording={state === 'recording'} />
        {state === 'recording' ? <span className="voice-button-time">{formatSeconds(seconds)}</span> : null}
        {state === 'transcribing' ? <span className="voice-button-time">{ui('settings.voice.transcribing')}</span> : null}
      </button>
      {state === 'recording' ? (
        <button
          type="button"
          className="composer-voice-cancel"
          data-testid="voice-button-cancel"
          aria-label={ui('settings.voice.cancel')}
          title={ui('settings.voice.cancel')}
          onClick={cancel}
        >
          ×
        </button>
      ) : null}
      {error !== null ? (
        <span className="voice-button-error" role="alert">{error}</span>
      ) : null}
      {rejectedText !== null ? (
        <span className="voice-button-error" role="alert" data-testid="voice-button-rejected">
          {ui('settings.voice.insertRejected', { v1: rejectedText })}
        </span>
      ) : null}
    </span>
  );
}