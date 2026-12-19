// 助手消息朗读按钮：Markdown → 朗读文本 → 分段请求 TTS → WebAudio 逐帧播放。
//
// 首次点击才查询语音状态，不对每个历史消息轮询；合成或播放期间再次点击会立即
// 停止，并且取消标记保证后续文本段不再发请求。朗读不激活会话，也不写事件。
import { useEffect, useMemo, useRef, useState } from 'react';
import { t as ui } from '../../i18n';
import { getVoiceStatus, synthesizeVoice } from '../../api/control/periphery';
import { decodePcm16Base64 } from '../../audio/wav';
import { PcmPlayer } from '../../audio/player';
import { segmentSpeech, speechText } from '../../audio/speech';
import { voiceErrorText } from '../../audio/voiceErrors';

type ReadState = 'idle' | 'loading' | 'playing';

export interface ReadAloudButtonProps {
  text: string;
  className?: string;
}

function SpeakerIcon({ active }: { active: boolean }) {
  return (
    <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden focusable="false">
      <path d="M2 6h2.5L8 3v10L4.5 10H2z" fill={active ? 'currentColor' : 'none'} stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" />
      {active ? (
        <path d="M10.2 5.4a3.6 3.6 0 0 1 0 5.2M12 3.8a6 6 0 0 1 0 8.4" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
      ) : (
        <path d="M10.4 5.6a3.2 3.2 0 0 1 0 4.8" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
      )}
    </svg>
  );
}

export function ReadAloudButton({ text, className }: ReadAloudButtonProps) {
  const [state, setState] = useState<ReadState>('idle');
  const [error, setError] = useState<string | null>(null);
  const generationRef = useRef(0);
  const playerRef = useRef<PcmPlayer | null>(null);
  const speech = useMemo(() => speechText(text), [text]);

  useEffect(
    () => () => {
      generationRef.current += 1;
      playerRef.current?.close();
      playerRef.current = null;
    },
    [],
  );

  if (speech.trim() === '') return null;

  const stop = () => {
    generationRef.current += 1;
    playerRef.current?.stop();
    playerRef.current = null;
    setState('idle');
  };

  const start = async () => {
    if (state !== 'idle') {
      stop();
      return;
    }
    setError(null);
    setState('loading');
    const generation = generationRef.current + 1;
    generationRef.current = generation;
    const stale = () => generation !== generationRef.current;
    try {
      const status = await getVoiceStatus();
      if (stale()) return;
      if (status.tts === undefined || !status.tts.ready) {
        const reason = status.tts?.reason;
        setState('idle');
        if (reason === 'sign-in-required') setError(ui('settings.voice.errorSignIn'));
        else if (reason === 'runtime-required') setError(ui('settings.voice.errorRuntime'));
        else if (reason === 'failed') setError(status.tts?.message ?? ui('readAloud.notReady'));
        else setError(ui('readAloud.notReady'));
        return;
      }
      const selected = status.tts.providers.find((provider) => provider.id === status.tts?.selected);
      const maxCharacters = selected?.maxCharacters !== undefined && selected.maxCharacters > 0
        ? selected.maxCharacters
        : 5000;
      const segments = segmentSpeech(speech, { maxCharacters });
      if (segments.length === 0) {
        setState('idle');
        return;
      }
      const player = new PcmPlayer();
      playerRef.current = player;
      setState('playing');
      for (const segment of segments) {
        if (stale()) return;
        const answer = await synthesizeVoice({
          text: segment.text,
          ...(status.tts.voice !== '' ? { voice: status.tts.voice } : {}),
        });
        if (stale()) return;
        const pcm = decodePcm16Base64(answer.audioBase64);
        if (pcm.length === 0) throw new Error(ui('readAloud.failed'));
        if (!player.enqueue(pcm, answer.sampleRate)) throw new Error(ui('readAloud.unsupported'));
      }
      await player.waitForEnd(stale);
      if (stale()) return;
      player.close();
      playerRef.current = null;
      setState('idle');
    } catch (err) {
      if (stale()) return;
      playerRef.current?.stop();
      playerRef.current = null;
      setState('idle');
      setError(voiceErrorText(err, 'readAloud.failed'));
    }
  };

  const active = state !== 'idle';
  const label = state === 'idle'
    ? ui('readAloud.label')
    : state === 'loading'
      ? ui('readAloud.loading')
      : ui('readAloud.stop');

  return (
    <span className={['read-aloud-wrap', className].filter(Boolean).join(' ')} data-testid="read-aloud-wrap">
      <button
        type="button"
        className={['read-aloud-button', active ? 'is-active' : ''].filter(Boolean).join(' ')}
        data-testid="read-aloud-button"
        aria-label={label}
        aria-pressed={active}
        title={label}
        onClick={() => {
          void start();
        }}
      >
        <SpeakerIcon active={active} />
        <span>{label}</span>
        {state === 'playing' ? <span className="read-aloud-eq" aria-hidden><i /><i /><i /></span> : null}
      </button>
      {error !== null ? (
        <span className="read-aloud-error" role="alert">{error}</span>
      ) : null}
    </span>
  );
}