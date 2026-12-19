// 设置 → 扩展与集成 → 语音：语音输入（STT）与朗读（TTS）的通用 Provider 管理。
//
// 云端 Provider 可增删、切换选择、填写 API Key 或环境变量；本地 SenseVoice
// 可管理模型下载源、查看下载进度/取消准备；外部命令模板保留 STT/TTS 两种。
// 所有写操作都经由 periphery API，状态快照不携带密钥，密钥输入框永远只写不读。
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import { t as ui } from '../../i18n';
import {
  cancelVoicePrepare,
  deleteVoiceProvider,
  getVoiceStatus,
  prepareVoiceProvider,
  saveVoicePreferences,
  synthesizeVoice,
  upsertVoiceProvider,
  type VoiceAvailability,
  type VoicePreparation,
  type VoiceScope,
  type VoiceStatus,
  type VoiceSttProvider,
  type VoiceTtsProvider,
} from '../../api/control/periphery';
import { decodePcm16Base64 } from '../../audio/wav';
import { playPcmOnce } from '../../audio/player';
import { voiceErrorText } from '../../audio/voiceErrors';

const ACTIVE_PHASES = new Set(['checking', 'downloading', 'loading', 'waking', 'cancelling']);
const COMMON_LANGUAGES = ['auto', 'zh', 'en', 'yue', 'ja', 'ko', 'fr', 'de', 'es', 'ru'];

function errorText(error: unknown): string {
  return voiceErrorText(error, 'settings.voice.failed');
}

function splitList(value: string): string[] {
  return value
    .split(/[,\n]/)
    .map((item) => item.trim())
    .filter((item) => item !== '');
}

function formatBytes(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return '0 B';
  if (value >= 1024 * 1024) return `${(value / (1024 * 1024)).toFixed(1)} MB`;
  if (value >= 1024) return `${(value / 1024).toFixed(1)} KB`;
  return `${value} B`;
}

function configString(config: Record<string, unknown>, key: string): string {
  const value = config[key];
  return typeof value === 'string' ? value : '';
}

function configBool(config: Record<string, unknown>, key: string): boolean {
  return config[key] === true;
}

function configNumber(config: Record<string, unknown>, key: string): string {
  const value = config[key];
  return typeof value === 'number' && Number.isFinite(value) ? String(value) : '';
}

function configList(config: Record<string, unknown>, key: string): string {
  const value = config[key];
  return Array.isArray(value)
    ? value.filter((item): item is string => typeof item === 'string').join(', ')
    : '';
}

function availabilityText(availability: VoiceAvailability, enabled = true): string {
  if (!enabled) return ui('settings.periphery.voice.providerDisabled');
  switch (availability.phase) {
    case 'ready':
      return ui('settings.periphery.voice.providerReady');
    case 'failed':
      return ui('settings.periphery.voice.providerFailed');
    default:
      break;
  }
  switch (availability.reason) {
    case 'sign-in-required':
      return ui('settings.periphery.voice.needsKey');
    case 'runtime-required':
      return ui('settings.periphery.voice.needsRuntime');
    case 'preparation-required':
      return ui('settings.periphery.voice.needsSetup');
    case 'disabled':
      return ui('settings.periphery.voice.providerDisabled');
    case 'not-found':
    case 'no-provider':
      return ui('settings.periphery.voice.providerUnavailable');
    default:
      return availability.reason !== undefined
        ? availability.reason
        : ui('settings.periphery.voice.providerUnavailable');
  }
}

function availabilityTone(availability: VoiceAvailability, enabled = true): string {
  if (!enabled) return 'is-muted';
  if (availability.phase === 'ready') return 'is-ok';
  if (availability.phase === 'failed') return 'is-error';
  if (availability.reason === 'sign-in-required' || availability.reason === 'runtime-required' || availability.reason === 'preparation-required') {
    return 'is-warn';
  }
  return 'is-muted';
}

function preparationText(preparation: VoicePreparation): string {
  const percent = preparation.totalBytes > 0
    ? Math.min(100, Math.round((preparation.completedBytes / preparation.totalBytes) * 100))
    : 0;
  switch (preparation.phase) {
    case 'ready':
      return ui('settings.periphery.voice.phaseReady');
    case 'unprepared':
      return ui('settings.periphery.voice.phaseUnprepared');
    case 'checking':
      return ui('settings.periphery.voice.phaseChecking');
    case 'downloading':
      return ui('settings.periphery.voice.phaseDownloading', { v1: String(percent) });
    case 'loading':
      return ui('settings.periphery.voice.phaseLoading');
    case 'waking':
      return ui('settings.periphery.voice.phaseWaking');
    case 'cancelling':
      return ui('settings.periphery.voice.phaseCancelling');
    case 'cancelled':
      return ui('settings.periphery.voice.phaseCancelled');
    case 'unavailable':
      return ui('settings.periphery.voice.phaseUnavailable');
    case 'failed':
      return ui('settings.periphery.voice.phaseFailed');
    default:
      return preparation.phase;
  }
}

function stepText(step: string): string {
  switch (step) {
    case 'check':
      return ui('settings.periphery.voice.stepCheck');
    case 'model':
      return ui('settings.periphery.voice.stepModel');
    case 'vad':
      return ui('settings.periphery.voice.stepVad');
    case 'verify':
      return ui('settings.periphery.voice.stepVerify');
    case 'load':
      return ui('settings.periphery.voice.stepLoad');
    default:
      return step;
  }
}

function keyStateText(config: Record<string, unknown>): string {
  const env = configString(config, 'apiKeyEnvEffective') || configString(config, 'apiKeyEnv');
  if (configBool(config, 'apiKeySet')) return ui('settings.periphery.voice.apiKeySet');
  if (env !== '' && configBool(config, 'apiKeyEnvSet')) {
    return ui('settings.periphery.voice.apiKeyEnvEffective', { v1: env });
  }
  if (env !== '') return ui('settings.periphery.voice.apiKeyEnvNotSet', { v1: env });
  return ui('settings.periphery.voice.apiKeyNotSet');
}

// ---- provider editor -------------------------------------------------------

interface ProviderDraft {
  id: string;
  kind: string;
  name: string;
  enabled: boolean;
  baseUrl: string;
  model: string;
  apiKey: string;
  apiKeyEnv: string;
  clearApiKey: boolean;
  languages: string;
  maxBytes: string;
  maxDurationSeconds: string;
  timeoutMs: string;
  voices: string;
  sampleRate: string;
  maxCharacters: string;
  command: string;
  precision: string;
  modelDirectory: string;
  vadModelPath: string;
  modelOrigins: string;
  threads: string;
}

const STT_KINDS = ['openai-transcription', 'deepseek-asr', 'sensevoice-local', 'command'];
const TTS_KINDS = ['openai-tts', 'deepseek-tts', 'command-tts'];

function defaultDraft(scope: VoiceScope): ProviderDraft {
  return {
    id: '',
    kind: scope === 'stt' ? 'openai-transcription' : 'openai-tts',
    name: '',
    enabled: true,
    baseUrl: '',
    model: '',
    apiKey: '',
    apiKeyEnv: '',
    clearApiKey: false,
    languages: 'auto, zh, en',
    maxBytes: '',
    maxDurationSeconds: '',
    timeoutMs: '',
    voices: scope === 'tts' ? 'alloy, nova' : '',
    sampleRate: '',
    maxCharacters: '',
    command: '',
    precision: 'int8',
    modelDirectory: '',
    vadModelPath: '',
    modelOrigins: '',
    threads: '',
  };
}

function draftFromProvider(
  id: string,
  provider: VoiceSttProvider | VoiceTtsProvider,
): ProviderDraft {
  const config = provider.config;
  const base = defaultDraft('stt');
  return {
    ...base,
    id,
    kind: provider.kind,
    name: provider.name,
    enabled: provider.enabled,
    baseUrl: configString(config, 'baseUrl'),
    model: configString(config, 'model'),
    apiKey: '',
    apiKeyEnv: configString(config, 'apiKeyEnv'),
    clearApiKey: false,
    languages: configList(config, 'languages'),
    maxBytes: configNumber(config, 'maxBytes'),
    maxDurationSeconds: configNumber(config, 'maxDurationSeconds'),
    timeoutMs: configNumber(config, 'timeoutMs'),
    voices: configList(config, 'voices'),
    sampleRate: configNumber(config, 'sampleRate'),
    maxCharacters: configNumber(config, 'maxCharacters'),
    command: configString(config, 'command'),
    precision: configString(config, 'precision') || 'int8',
    modelDirectory: configString(config, 'modelDirectory'),
    vadModelPath: configString(config, 'vadModelPath'),
    modelOrigins: configList(config, 'modelOrigins'),
    threads: configNumber(config, 'threads'),
  };
}

function numberOrUndefined(value: string): number | undefined {
  const trimmed = value.trim();
  if (trimmed === '') return undefined;
  const parsed = Number(trimmed);
  return Number.isFinite(parsed) ? parsed : undefined;
}

function buildProviderPayload(draft: ProviderDraft, scope: VoiceScope): Record<string, unknown> {
  const cloud = !['sensevoice-local', 'command', 'command-tts'].includes(draft.kind);
  const localCommand = draft.kind === 'command' || draft.kind === 'command-tts';
  const senseVoice = draft.kind === 'sensevoice-local';
  const payload: Record<string, unknown> = {
    kind: draft.kind,
    enabled: draft.enabled,
  };
  const name = draft.name.trim();
  if (name !== '') payload.name = name;
  if (cloud) {
    if (draft.baseUrl.trim() !== '') payload.baseUrl = draft.baseUrl.trim();
    if (draft.model.trim() !== '') payload.model = draft.model.trim();
    if (draft.apiKey.trim() !== '') payload.apiKey = draft.apiKey.trim();
    if (draft.apiKeyEnv.trim() !== '') payload.apiKeyEnv = draft.apiKeyEnv.trim();
    if (draft.clearApiKey) payload.clearApiKey = true;
    const timeout = numberOrUndefined(draft.timeoutMs);
    if (timeout !== undefined) payload.timeoutMs = timeout;
  }
  if (scope === 'stt') {
    const languages = splitList(draft.languages);
    if (languages.length > 0) payload.languages = languages;
    const maxBytes = numberOrUndefined(draft.maxBytes);
    if (maxBytes !== undefined) payload.maxBytes = maxBytes;
    const maxDuration = numberOrUndefined(draft.maxDurationSeconds);
    if (maxDuration !== undefined) payload.maxDurationSeconds = maxDuration;
  } else {
    const voices = splitList(draft.voices);
    if (voices.length > 0) payload.voices = voices;
    const maxCharacters = numberOrUndefined(draft.maxCharacters);
    if (maxCharacters !== undefined) payload.maxCharacters = maxCharacters;
    const sampleRate = numberOrUndefined(draft.sampleRate);
    if (sampleRate !== undefined) payload.sampleRate = sampleRate;
  }
  if (localCommand && draft.command.trim() !== '') payload.command = draft.command.trim();
  if (senseVoice) {
    payload.precision = draft.precision === 'fp32' ? 'fp32' : 'int8';
    if (draft.modelDirectory.trim() !== '') payload.modelDirectory = draft.modelDirectory.trim();
    if (draft.vadModelPath.trim() !== '') payload.vadModelPath = draft.vadModelPath.trim();
    const origins = splitList(draft.modelOrigins);
    if (origins.length > 0) payload.modelOrigins = origins;
    const threads = numberOrUndefined(draft.threads);
    if (threads !== undefined) payload.threads = threads;
  }
  return payload;
}

function ProviderEditor({
  scope,
  providerId,
  provider,
  onCancel,
  onSaved,
}: {
  scope: VoiceScope;
  providerId: string | null;
  provider: VoiceSttProvider | VoiceTtsProvider | null;
  onCancel: () => void;
  onSaved: (status: VoiceStatus) => void;
}) {
  const [draft, setDraft] = useState<ProviderDraft>(() =>
    providerId !== null && provider !== null ? draftFromProvider(providerId, provider) : defaultDraft(scope),
  );
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const editing = providerId !== null && provider !== null;
  const kinds = scope === 'stt' ? STT_KINDS : TTS_KINDS;
  const cloud = !['sensevoice-local', 'command', 'command-tts'].includes(draft.kind);
  const localCommand = draft.kind === 'command' || draft.kind === 'command-tts';
  const senseVoice = draft.kind === 'sensevoice-local';
  const keyConfigured = provider !== null && configBool(provider.config, 'apiKeySet');

  const update = <K extends keyof ProviderDraft>(key: K, value: ProviderDraft[K]) => {
    setDraft((current) => ({ ...current, [key]: value }));
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const id = draft.id.trim();
    if (!/^[A-Za-z0-9._-]{1,48}$/.test(id) || id === 'auto') {
      setError(ui('settings.periphery.voice.invalidId'));
      return;
    }
    setSaving(true);
    setError(null);
    upsertVoiceProvider(scope, id, buildProviderPayload(draft, scope)).then(
      (next) => {
        setSaving(false);
        onSaved(next);
      },
      (err: unknown) => {
        setSaving(false);
        setError(errorText(err));
      },
    );
  };

  return (
    <form className="settings-provider-defaults voice-provider-editor" onSubmit={submit} data-testid="voice-provider-editor">
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      <div className="settings-provider-defaults-grid">
        <label className="settings-provider-field">
          <span>{ui('settings.periphery.voice.providerId')}</span>
          <input
            className="settings-input settings-provider-text"
            data-testid="voice-provider-id"
            value={draft.id}
            disabled={editing}
            placeholder="my-provider"
            onChange={(event) => update('id', event.target.value)}
          />
        </label>
        <label className="settings-provider-field">
          <span>{ui('settings.periphery.voice.kind')}</span>
          <select
            className="settings-input settings-provider-text"
            data-testid="voice-provider-kind"
            value={draft.kind}
            onChange={(event) => update('kind', event.target.value)}
          >
            {kinds.map((kind) => (
              <option key={kind} value={kind}>{ui(`settings.periphery.voice.kind.${kind}`)}</option>
            ))}
          </select>
        </label>
        <label className="settings-provider-field">
          <span>{ui('settings.periphery.voice.name')}</span>
          <input
            className="settings-input settings-provider-text"
            value={draft.name}
            onChange={(event) => update('name', event.target.value)}
          />
        </label>
        <label className="settings-provider-field voice-checkbox-field">
          <span>{ui('settings.periphery.voice.enabled')}</span>
          <input
            type="checkbox"
            checked={draft.enabled}
            onChange={(event) => update('enabled', event.target.checked)}
          />
        </label>
        {cloud ? (
          <>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.baseUrl')}</span>
              <input
                className="settings-input settings-provider-text"
                data-testid="voice-provider-base-url"
                value={draft.baseUrl}
                placeholder={draft.kind.startsWith('deepseek') ? 'https://api.deepseek.com' : 'https://api.openai.com/v1'}
                onChange={(event) => update('baseUrl', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.model')}</span>
              <input
                className="settings-input settings-provider-text"
                value={draft.model}
                placeholder={scope === 'stt' ? 'whisper-1' : 'gpt-4o-mini-tts'}
                onChange={(event) => update('model', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.apiKey')}</span>
              <input
                className="settings-input settings-provider-text"
                data-testid="voice-provider-api-key"
                type="password"
                autoComplete="off"
                value={draft.apiKey}
                placeholder={keyConfigured ? ui('settings.periphery.voice.apiKeyPlaceholderKeep') : ui('settings.periphery.voice.apiKeyPlaceholderNew')}
                onChange={(event) => update('apiKey', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.apiKeyEnv')}</span>
              <input
                className="settings-input settings-provider-text"
                value={draft.apiKeyEnv}
                placeholder="DEEPSEEK_API_KEY"
                onChange={(event) => update('apiKeyEnv', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.timeoutMs')}</span>
              <input
                className="settings-input settings-provider-text"
                inputMode="numeric"
                value={draft.timeoutMs}
                onChange={(event) => update('timeoutMs', event.target.value)}
              />
            </label>
            {keyConfigured ? (
              <label className="settings-provider-field voice-checkbox-field">
                <span>{ui('settings.periphery.voice.clearKey')}</span>
                <input
                  type="checkbox"
                  checked={draft.clearApiKey}
                  onChange={(event) => update('clearApiKey', event.target.checked)}
                />
              </label>
            ) : null}
          </>
        ) : null}
        {scope === 'stt' ? (
          <>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.languages')}</span>
              <input
                className="settings-input settings-provider-text"
                value={draft.languages}
                onChange={(event) => update('languages', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.maxBytes')}</span>
              <input
                className="settings-input settings-provider-text"
                inputMode="numeric"
                value={draft.maxBytes}
                onChange={(event) => update('maxBytes', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.maxDuration')}</span>
              <input
                className="settings-input settings-provider-text"
                inputMode="numeric"
                value={draft.maxDurationSeconds}
                onChange={(event) => update('maxDurationSeconds', event.target.value)}
              />
            </label>
          </>
        ) : (
          <>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.voiceList')}</span>
              <input
                className="settings-input settings-provider-text"
                value={draft.voices}
                placeholder="alloy, nova, shimmer"
                onChange={(event) => update('voices', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.maxCharacters')}</span>
              <input
                className="settings-input settings-provider-text"
                inputMode="numeric"
                value={draft.maxCharacters}
                onChange={(event) => update('maxCharacters', event.target.value)}
              />
            </label>
            {localCommand ? (
              <label className="settings-provider-field">
                <span>{ui('settings.periphery.voice.sampleRate')}</span>
                <input
                  className="settings-input settings-provider-text"
                  inputMode="numeric"
                  value={draft.sampleRate}
                  onChange={(event) => update('sampleRate', event.target.value)}
                />
              </label>
            ) : null}
          </>
        )}
        {localCommand ? (
          <label className="settings-provider-field voice-field-wide">
            <span>{ui('settings.periphery.voice.command')}</span>
            <textarea
              className="settings-input settings-provider-text"
              rows={2}
              value={draft.command}
              placeholder={scope === 'stt'
                ? 'whisper --model small {input}'
                : 'my-tts --out {output} --text-file {text_file}'}
              onChange={(event) => update('command', event.target.value)}
            />
            <span className="settings-note">
              {scope === 'stt'
                ? ui('settings.periphery.voice.commandHintStt')
                : ui('settings.periphery.voice.commandHintTts')}
            </span>
          </label>
        ) : null}
        {senseVoice ? (
          <>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.precision')}</span>
              <select
                className="settings-input settings-provider-text"
                value={draft.precision}
                onChange={(event) => update('precision', event.target.value)}
              >
                <option value="int8">int8</option>
                <option value="fp32">fp32</option>
              </select>
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.threads')}</span>
              <input
                className="settings-input settings-provider-text"
                inputMode="numeric"
                value={draft.threads}
                onChange={(event) => update('threads', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.modelDirectory')}</span>
              <input
                className="settings-input settings-provider-text"
                value={draft.modelDirectory}
                onChange={(event) => update('modelDirectory', event.target.value)}
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.voice.vadModelPath')}</span>
              <input
                className="settings-input settings-provider-text"
                value={draft.vadModelPath}
                onChange={(event) => update('vadModelPath', event.target.value)}
              />
            </label>
            <label className="settings-provider-field voice-field-wide">
              <span>{ui('settings.periphery.voice.modelOrigins')}</span>
              <textarea
                className="settings-input settings-provider-text"
                rows={2}
                value={draft.modelOrigins}
                placeholder="https://huggingface.co, https://hf-mirror.com"
                onChange={(event) => update('modelOrigins', event.target.value)}
              />
            </label>
          </>
        ) : null}
      </div>
      <div className="settings-provider-defaults-actions">
        <button type="submit" className="button" data-testid="voice-provider-save" disabled={saving}>
          {ui('settings.periphery.voice.saveProvider')}
        </button>
        <button type="button" className="button" onClick={onCancel} disabled={saving}>
          {ui('settings.periphery.voice.cancel')}
        </button>
      </div>
    </form>
  );
}

// ---- panel -----------------------------------------------------------------

export function VoicePanel() {
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [adding, setAdding] = useState<VoiceScope | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [downloadSources, setDownloadSources] = useState<Record<string, string>>({});
  const [previewing, setPreviewing] = useState(false);
  const [sttPref, setSttPref] = useState('auto');
  const [sttLanguage, setSttLanguage] = useState('auto');
  const [ttsPref, setTtsPref] = useState('auto');
  const [ttsVoice, setTtsVoice] = useState('');

  const acceptStatus = useCallback((next: VoiceStatus) => {
    setStatus(next);
    setError(null);
  }, []);

  const reload = useCallback(() => {
    getVoiceStatus().then(acceptStatus, (err: unknown) => setError(errorText(err)));
  }, [acceptStatus]);

  useEffect(() => {
    reload();
  }, [reload]);

  const polling = useMemo(
    () => (status?.stt?.providers ?? []).some((provider) => ACTIVE_PHASES.has(provider.preparation.phase)),
    [status],
  );

  useEffect(() => {
    if (!polling) return undefined;
    const timer = window.setInterval(reload, 1000);
    return () => window.clearInterval(timer);
  }, [polling, reload]);

  useEffect(() => {
    if (status?.stt === undefined) return;
    setSttPref(status.stt.preference || 'auto');
    setSttLanguage(status.stt.language || 'auto');
  }, [status?.stt?.preference, status?.stt?.language]);

  useEffect(() => {
    if (status?.tts === undefined) return;
    setTtsPref(status.tts.preference || 'auto');
    setTtsVoice(status.tts.voice || '');
  }, [status?.tts?.preference, status?.tts?.voice]);

  const sttProviders = status?.stt?.providers ?? [];
  const ttsProviders = status?.tts?.providers ?? [];

  const sttTargetProvider = useMemo(() => {
    if (sttPref === 'auto') {
      return sttProviders.find((provider) => provider.id === status?.stt?.selection.providerId);
    }
    return sttProviders.find((provider) => provider.id === sttPref);
  }, [sttPref, sttProviders, status?.stt?.selection.providerId]);

  const sttLanguageOptions = useMemo(() => {
    const supported = new Set<string>(['auto']);
    if (sttPref === 'auto') {
      for (const provider of sttProviders) {
        for (const language of provider.languages) supported.add(language);
      }
    } else {
      for (const language of sttTargetProvider?.languages ?? []) supported.add(language);
    }
    for (const language of COMMON_LANGUAGES) {
      if (sttPref === 'auto' && supported.size <= 1) supported.add(language);
    }
    if (sttLanguage !== '' && !supported.has(sttLanguage)) supported.add(sttLanguage);
    return Array.from(supported);
  }, [sttPref, sttLanguage, sttProviders, sttTargetProvider]);

  const ttsTargetProvider = useMemo(() => {
    if (ttsPref === 'auto') {
      return ttsProviders.find((provider) => provider.id === status?.tts?.selected);
    }
    return ttsProviders.find((provider) => provider.id === ttsPref);
  }, [ttsPref, ttsProviders, status?.tts?.selected]);

  const ttsVoiceOptions = useMemo(() => {
    const voices = ttsTargetProvider?.voices ?? [];
    if (ttsVoice !== '' && !voices.includes(ttsVoice)) return [ttsVoice, ...voices];
    return voices;
  }, [ttsTargetProvider, ttsVoice]);

  const saveSelection = () => {
    setBusy('preferences');
    setMessage(null);
    setError(null);
    saveVoicePreferences({
      stt: { providerId: sttPref, language: sttLanguage },
      tts: {
        providerId: ttsPref,
        ...(ttsVoice !== '' ? { voice: ttsVoice } : {}),
      },
    }).then(
      (next) => {
        setBusy(null);
        acceptStatus(next);
        setMessage(ui('settings.periphery.voice.saved'));
      },
      (err: unknown) => {
        setBusy(null);
        setError(errorText(err));
      },
    );
  };

  const previewVoice = () => {
    setPreviewing(true);
    setError(null);
    synthesizeVoice({
      text: ui('settings.periphery.voice.previewSentence'),
      ...(ttsPref !== 'auto' ? { providerId: ttsPref } : {}),
      ...(ttsVoice !== '' ? { voice: ttsVoice } : {}),
    }).then(
      async (answer) => {
        const pcm = decodePcm16Base64(answer.audioBase64);
        const played = await playPcmOnce(pcm, answer.sampleRate);
        setPreviewing(false);
        if (!played) setError(ui('readAloud.unsupported'));
      },
      (err: unknown) => {
        setPreviewing(false);
        setError(voiceErrorText(err, 'readAloud.failed'));
      },
    );
  };

  const startPrepare = (provider: VoiceSttProvider) => {
    const source = downloadSources[provider.id] ?? '';
    setBusy(`prepare:${provider.id}`);
    setMessage(null);
    setError(null);
    prepareVoiceProvider(provider.id, source === '' ? undefined : source).then(
      () => {
        setBusy(null);
        reload();
      },
      (err: unknown) => {
        setBusy(null);
        setError(errorText(err));
      },
    );
  };

  const cancelPrepare = (providerId: string) => {
    setBusy(`cancel:${providerId}`);
    setError(null);
    cancelVoicePrepare(providerId).then(
      () => {
        setBusy(null);
        reload();
      },
      (err: unknown) => {
        setBusy(null);
        setError(errorText(err));
      },
    );
  };

  const removeProvider = (scope: VoiceScope, id: string) => {
    setBusy(`delete:${scope}:${id}`);
    setError(null);
    deleteVoiceProvider(scope, id).then(
      (next) => {
        setBusy(null);
        setConfirmDelete(null);
        acceptStatus(next);
        setMessage(ui('settings.periphery.voice.providerDeleted'));
      },
      (err: unknown) => {
        setBusy(null);
        setError(errorText(err));
      },
    );
  };

  const renderSttRow = (provider: VoiceSttProvider) => {
    const key = `stt:${provider.id}`;
    const selected = provider.id === status?.stt?.selection.providerId;
    const activePhase = ACTIVE_PHASES.has(provider.preparation.phase);
    const percent = provider.preparation.totalBytes > 0
      ? Math.min(100, Math.round((provider.preparation.completedBytes / provider.preparation.totalBytes) * 100))
      : 0;
    const canPrepare = provider.kind === 'sensevoice-local';
    return (
      <li key={provider.id} className={['settings-list-item', 'voice-provider-card', selected ? 'is-selected' : ''].filter(Boolean).join(' ')} data-testid={`voice-stt-provider-${provider.id}`}>
        <div className="settings-list-item-head voice-provider-head">
          <strong className="settings-label">{provider.name || provider.id}</strong>
          <code className="settings-pack-code">{provider.kind}</code>
          <span className={`voice-badge ${provider.location === 'cloud' ? 'is-cloud' : 'is-local'}`}>
            {provider.location === 'cloud'
              ? ui('settings.periphery.voice.locationCloud')
              : ui('settings.periphery.voice.locationLocal')}
          </span>
          <span className={`voice-badge ${availabilityTone(provider.availability, provider.enabled)}`} data-testid={`voice-stt-availability-${provider.id}`}>
            {availabilityText(provider.availability, provider.enabled)}
          </span>
          {selected ? <span className="voice-badge is-selected">{ui('settings.periphery.voice.current')}</span> : null}
          <span className="voice-provider-actions">
            <button
              type="button"
              className="button"
              onClick={() => setEditing(editing === key ? null : key)}
            >
              {editing === key ? ui('settings.periphery.voice.collapse') : ui('settings.periphery.voice.editProvider')}
            </button>
            {confirmDelete === key ? (
              <>
                <button
                  type="button"
                  className="button"
                  disabled={busy !== null}
                  onClick={() => removeProvider('stt', provider.id)}
                >
                  {ui('settings.periphery.voice.deleteConfirm', { v1: provider.name || provider.id })}
                </button>
                <button type="button" className="button" onClick={() => setConfirmDelete(null)}>
                  {ui('settings.periphery.voice.cancel')}
                </button>
              </>
            ) : (
              <button
                type="button"
                className="button"
                disabled={busy !== null}
                onClick={() => setConfirmDelete(key)}
              >
                {ui('settings.periphery.voice.delete')}
              </button>
            )}
          </span>
        </div>
        <p className="settings-note">
          {ui('settings.periphery.voice.providerMeta', {
            v1: provider.id,
            v2: provider.languages.join(', ') || '—',
          })}
        </p>
        {provider.location === 'cloud' ? (
          <p className="settings-note">
            {keyStateText(provider.config)}
            {configString(provider.config, 'model') !== '' ? ` · ${configString(provider.config, 'model')}` : ''}
          </p>
        ) : null}
        {provider.kind === 'command' ? (
          <code className="settings-pack-code voice-command">{configString(provider.config, 'command') || '(H_AGENT_ASR_CMD)'}</code>
        ) : null}
        {provider.availability.reason === 'runtime-required' ? (
          <p className="settings-note" data-testid={`voice-runtime-hint-${provider.id}`}>{ui('settings.periphery.voice.runtimeHint')}</p>
        ) : null}
        {canPrepare ? (
          <div className="voice-preparation" data-testid={`voice-preparation-${provider.id}`}>
            <div className="voice-preparation-head">
              <span className={`voice-badge ${provider.preparation.phase === 'ready' ? 'is-ok' : provider.preparation.phase === 'failed' ? 'is-error' : activePhase ? 'is-warn' : 'is-muted'}`} data-testid={`voice-prep-phase-${provider.id}`}>
                {preparationText(provider.preparation)}
              </span>
              {provider.preparation.phase === 'downloading' && provider.preparation.totalBytes > 0 ? (
                <span className="settings-note">
                  {ui('settings.periphery.voice.downloadProgress', {
                    v1: formatBytes(provider.preparation.completedBytes),
                    v2: formatBytes(provider.preparation.totalBytes),
                  })}
                </span>
              ) : null}
            </div>
            {provider.preparation.phase === 'downloading' ? (
              <div className="voice-progress" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
                <span style={{ width: `${percent}%` }} />
              </div>
            ) : null}
            {provider.preparation.steps.length > 0 && provider.preparation.phase !== 'ready' ? (
              <p className="settings-note">
                {provider.preparation.steps.map(stepText).join(' → ')}
                {provider.preparation.step !== undefined ? ` · ${stepText(provider.preparation.step)}` : ''}
              </p>
            ) : null}
            {provider.preparation.message !== undefined || provider.preparation.download !== undefined ? (
              <p className="settings-note settings-provider-error" data-testid={`voice-prep-error-${provider.id}`}>
                {provider.preparation.message ?? ''}
                {provider.preparation.download !== undefined
                  ? ` (${provider.preparation.download.resource}: ${provider.preparation.download.reason}${provider.preparation.download.status !== undefined ? ` ${provider.preparation.download.status}` : ''}${provider.preparation.download.code !== undefined ? ` ${provider.preparation.download.code}` : ''})`
                  : ''}
              </p>
            ) : null}
            {provider.setupEstimate !== undefined ? (
              <p className="settings-note">
                {ui('settings.periphery.voice.setupEstimate', {
                  v1: String(Math.round(provider.setupEstimate.recommendedDiskBytes / (1024 * 1024))),
                  v2: String(Math.round(provider.setupEstimate.expectedMemoryBytes / (1024 * 1024))),
                })}
              </p>
            ) : null}
            <div className="settings-row settings-row-actions voice-prepare-actions">
              {!activePhase ? (
                <>
                  {provider.downloadSources.length > 0 ? (
                    <label className="settings-provider-field voice-inline-field">
                      <span>{ui('settings.periphery.voice.downloadSource')}</span>
                      <select
                        className="settings-input settings-provider-text"
                        value={downloadSources[provider.id] ?? ''}
                        onChange={(event) => {
                          setDownloadSources((current) => ({ ...current, [provider.id]: event.target.value }));
                        }}
                      >
                        <option value="">{ui('settings.periphery.voice.downloadSourceAuto')}</option>
                        {provider.downloadSources.map((source) => (
                          <option key={source} value={source}>{source}</option>
                        ))}
                      </select>
                    </label>
                  ) : null}
                  <button
                    type="button"
                    className="button"
                    data-testid={`voice-prepare-${provider.id}`}
                    disabled={busy !== null}
                    onClick={() => startPrepare(provider)}
                  >
                    {provider.preparation.phase === 'unprepared'
                      ? ui('settings.periphery.voice.prepare')
                      : ui('settings.periphery.voice.reprepare')}
                  </button>
                  {provider.downloadSources.length > 0 ? (
                    <span className="settings-note">{ui('settings.periphery.voice.downloadSourceHint')}</span>
                  ) : null}
                </>
              ) : (
                <button
                  type="button"
                  className="button"
                  data-testid={`voice-cancel-prepare-${provider.id}`}
                  disabled={busy !== null}
                  onClick={() => cancelPrepare(provider.id)}
                >
                  {ui('settings.periphery.voice.cancelPrepare')}
                </button>
              )}
            </div>
          </div>
        ) : null}
        {editing === key ? (
          <ProviderEditor
            scope="stt"
            providerId={provider.id}
            provider={provider}
            onCancel={() => setEditing(null)}
            onSaved={(next) => {
              acceptStatus(next);
              setEditing(null);
              setMessage(ui('settings.periphery.voice.providerSaved'));
            }}
          />
        ) : null}
      </li>
    );
  };

  const renderTtsRow = (provider: VoiceTtsProvider) => {
    const key = `tts:${provider.id}`;
    const selected = provider.id === status?.tts?.selected;
    return (
      <li key={provider.id} className={['settings-list-item', 'voice-provider-card', selected ? 'is-selected' : ''].filter(Boolean).join(' ')} data-testid={`voice-tts-provider-${provider.id}`}>
        <div className="settings-list-item-head voice-provider-head">
          <strong className="settings-label">{provider.name || provider.id}</strong>
          <code className="settings-pack-code">{provider.kind}</code>
          <span className={`voice-badge ${provider.location === 'cloud' ? 'is-cloud' : 'is-local'}`}>
            {provider.location === 'cloud'
              ? ui('settings.periphery.voice.locationCloud')
              : ui('settings.periphery.voice.locationLocal')}
          </span>
          <span className={`voice-badge ${availabilityTone(provider.availability, provider.enabled)}`} data-testid={`voice-tts-availability-${provider.id}`}>
            {availabilityText(provider.availability, provider.enabled)}
          </span>
          {selected ? <span className="voice-badge is-selected">{ui('settings.periphery.voice.current')}</span> : null}
          <span className="voice-provider-actions">
            <button
              type="button"
              className="button"
              onClick={() => setEditing(editing === key ? null : key)}
            >
              {editing === key ? ui('settings.periphery.voice.collapse') : ui('settings.periphery.voice.editProvider')}
            </button>
            {confirmDelete === key ? (
              <>
                <button
                  type="button"
                  className="button"
                  disabled={busy !== null}
                  onClick={() => removeProvider('tts', provider.id)}
                >
                  {ui('settings.periphery.voice.deleteConfirm', { v1: provider.name || provider.id })}
                </button>
                <button type="button" className="button" onClick={() => setConfirmDelete(null)}>
                  {ui('settings.periphery.voice.cancel')}
                </button>
              </>
            ) : (
              <button
                type="button"
                className="button"
                disabled={busy !== null}
                onClick={() => setConfirmDelete(key)}
              >
                {ui('settings.periphery.voice.delete')}
              </button>
            )}
          </span>
        </div>
        <p className="settings-note">
          {ui('settings.periphery.voice.ttsMeta', {
            v1: provider.voices.join(', ') || '—',
            v2: String(provider.maxCharacters),
            v3: String(provider.audio.sampleRate),
          })}
        </p>
        {provider.location === 'cloud' ? (
          <p className="settings-note">
            {keyStateText(provider.config)}
            {configString(provider.config, 'model') !== '' ? ` · ${configString(provider.config, 'model')}` : ''}
          </p>
        ) : null}
        {provider.kind === 'command-tts' ? (
          <code className="settings-pack-code voice-command">{configString(provider.config, 'command') || '(H_AGENT_TTS_CMD)'}</code>
        ) : null}
        {editing === key ? (
          <ProviderEditor
            scope="tts"
            providerId={provider.id}
            provider={provider}
            onCancel={() => setEditing(null)}
            onSaved={(next) => {
              acceptStatus(next);
              setEditing(null);
              setMessage(ui('settings.periphery.voice.providerSaved'));
            }}
          />
        ) : null}
      </li>
    );
  };

  return (
    <section className="settings-general-block voice-panel" data-testid="periphery-voice">
      <div className="settings-general-head">
        <h3>{ui('settings.periphery.voice.title')}</h3>
        <p>{ui('settings.periphery.voice.lead')}</p>
      </div>
      {error !== null ? <p className="settings-note settings-provider-error" role="alert" data-testid="voice-panel-error">{error}</p> : null}
      {message !== null ? <p className="settings-note" role="status" data-testid="voice-panel-message">{message}</p> : null}
      {status !== null ? (
        <div data-testid="periphery-voice-status">
          <p className="settings-note" data-testid="voice-summary">
            {status.configured ? ui('settings.periphery.voice.ready') : ui('settings.periphery.voice.notConfigured')}
          </p>
          {status.hint !== undefined ? <code className="settings-pack-code">{status.hint}</code> : null}
          <p className="settings-note">
            {ui('settings.periphery.voice.meta', {
              v1: String(status.maxBytes),
              v2: status.accepts.join(', '),
            })}
          </p>
          {status.stt === undefined || status.tts === undefined ? (
            <p className="settings-note">{ui('settings.periphery.voice.legacyServer')}</p>
          ) : (
            <>
              <div className="voice-selection-grid">
                <div className="voice-selection-card">
                  <h4>{ui('settings.periphery.voice.sttTitle')}</h4>
                  <p className="settings-note">{ui('settings.periphery.voice.selectionAutoHint')}</p>
                  <label className="settings-provider-field">
                    <span>{ui('settings.periphery.voice.preference')}</span>
                    <select
                      className="settings-input settings-provider-text"
                      data-testid="voice-stt-preference"
                      value={sttPref}
                      onChange={(event) => {
                        const next = event.target.value;
                        setSttPref(next);
                        const target = next === 'auto'
                          ? sttProviders.find((provider) => provider.id === status.stt?.selection.providerId)
                          : sttProviders.find((provider) => provider.id === next);
                        if (target !== undefined && sttLanguage !== 'auto' && !target.languages.includes(sttLanguage)) {
                          setSttLanguage('auto');
                        }
                      }}
                    >
                      <option value="auto">{ui('settings.periphery.voice.providerAuto')}</option>
                      {sttProviders.map((provider) => (
                        <option key={provider.id} value={provider.id}>
                          {provider.name || provider.id}{provider.enabled ? '' : ` (${ui('settings.periphery.voice.providerDisabled')})`}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="settings-provider-field">
                    <span>{ui('settings.periphery.voice.language')}</span>
                    <select
                      className="settings-input settings-provider-text"
                      data-testid="voice-stt-language"
                      value={sttLanguage}
                      onChange={(event) => setSttLanguage(event.target.value)}
                    >
                      {sttLanguageOptions.map((language) => (
                        <option key={language} value={language}>{language}</option>
                      ))}
                    </select>
                  </label>
                  <p className="settings-note" data-testid="voice-stt-selection">
                    {ui('settings.periphery.voice.sttSelected', {
                      v1: status.stt.selection.providerId || '—',
                      v2: status.stt.selection.effectiveLanguage || 'auto',
                    })}
                  </p>
                  {status.stt.selection.reason !== undefined && !status.stt.selection.ready ? (
                    <p className="settings-note">
                      {availabilityText({ phase: 'unavailable', ...(status.stt.selection.reason !== undefined ? { reason: status.stt.selection.reason } : {}) })}
                    </p>
                  ) : null}
                </div>
                <div className="voice-selection-card">
                  <h4>{ui('settings.periphery.voice.ttsTitle')}</h4>
                  <label className="settings-provider-field">
                    <span>{ui('settings.periphery.voice.preference')}</span>
                    <select
                      className="settings-input settings-provider-text"
                      data-testid="voice-tts-preference"
                      value={ttsPref}
                      onChange={(event) => {
                        const next = event.target.value;
                        setTtsPref(next);
                        const target = next === 'auto'
                          ? ttsProviders.find((provider) => provider.id === status.tts?.selected)
                          : ttsProviders.find((provider) => provider.id === next);
                        const voices = target?.voices ?? [];
                        if (voices.length > 0 && !voices.includes(ttsVoice)) {
                          setTtsVoice(target?.voice || voices[0] || '');
                        }
                      }}
                    >
                      <option value="auto">{ui('settings.periphery.voice.providerAuto')}</option>
                      {ttsProviders.map((provider) => (
                        <option key={provider.id} value={provider.id}>
                          {provider.name || provider.id}{provider.enabled ? '' : ` (${ui('settings.periphery.voice.providerDisabled')})`}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="settings-provider-field">
                    <span>{ui('settings.periphery.voice.voice')}</span>
                    <select
                      className="settings-input settings-provider-text"
                      data-testid="voice-tts-voice"
                      value={ttsVoice}
                      onChange={(event) => setTtsVoice(event.target.value)}
                    >
                      {ttsVoiceOptions.map((voice) => (
                        <option key={voice} value={voice}>{voice}</option>
                      ))}
                    </select>
                  </label>
                  <p className="settings-note" data-testid="voice-tts-selection">
                    {ui('settings.periphery.voice.ttsSelected', {
                      v1: status.tts.selected || '—',
                      v2: status.tts.voice || '—',
                    })}
                  </p>
                  {!status.tts.ready ? (
                    <p className="settings-note">
                      {status.tts.reason === 'sign-in-required'
                        ? ui('settings.voice.errorSignIn')
                        : status.tts.reason === 'runtime-required'
                          ? ui('settings.voice.errorRuntime')
                          : ui('settings.periphery.voice.ttsUnavailable')}
                    </p>
                  ) : null}
                </div>
              </div>
              <div className="settings-provider-defaults-actions voice-selection-actions">
                <button type="button" className="button" data-testid="voice-save-preferences" disabled={busy !== null} onClick={saveSelection}>
                  {ui('settings.periphery.voice.save')}
                </button>
                <button type="button" className="button" data-testid="voice-preview" disabled={previewing} onClick={previewVoice}>
                  {previewing ? ui('settings.periphery.voice.previewing') : ui('settings.periphery.voice.preview')}
                </button>
                <button type="button" className="button" data-testid="voice-refresh" onClick={reload}>
                  {ui('settings.periphery.voice.refresh')}
                </button>
              </div>

              <div className="voice-provider-section" data-testid="voice-stt-section">
                <div className="settings-list-item-head voice-section-head">
                  <h4>{ui('settings.periphery.voice.sttTitle')}</h4>
                  <button
                    type="button"
                    className="button"
                    data-testid="voice-add-stt"
                    onClick={() => setAdding(adding === 'stt' ? null : 'stt')}
                  >
                    {adding === 'stt' ? ui('settings.periphery.voice.collapse') : ui('settings.periphery.voice.addStt')}
                  </button>
                </div>
                {adding === 'stt' ? (
                  <ProviderEditor
                    scope="stt"
                    providerId={null}
                    provider={null}
                    onCancel={() => setAdding(null)}
                    onSaved={(next) => {
                      acceptStatus(next);
                      setAdding(null);
                      setMessage(ui('settings.periphery.voice.providerSaved'));
                    }}
                  />
                ) : null}
                <ul className="settings-list">
                  {sttProviders.map(renderSttRow)}
                  {sttProviders.length === 0 ? (
                    <li className="settings-note">{ui('settings.periphery.voice.noProviders')}</li>
                  ) : null}
                </ul>
              </div>

              <div className="voice-provider-section" data-testid="voice-tts-section">
                <div className="settings-list-item-head voice-section-head">
                  <h4>{ui('settings.periphery.voice.ttsTitle')}</h4>
                  <button
                    type="button"
                    className="button"
                    onClick={() => setAdding(adding === 'tts' ? null : 'tts')}
                  >
                    {adding === 'tts' ? ui('settings.periphery.voice.collapse') : ui('settings.periphery.voice.addTts')}
                  </button>
                </div>
                {adding === 'tts' ? (
                  <ProviderEditor
                    scope="tts"
                    providerId={null}
                    provider={null}
                    onCancel={() => setAdding(null)}
                    onSaved={(next) => {
                      acceptStatus(next);
                      setAdding(null);
                      setMessage(ui('settings.periphery.voice.providerSaved'));
                    }}
                  />
                ) : null}
                <ul className="settings-list">
                  {ttsProviders.map(renderTtsRow)}
                  {ttsProviders.length === 0 ? (
                    <li className="settings-note">{ui('settings.periphery.voice.noProviders')}</li>
                  ) : null}
                </ul>
              </div>
            </>
          )}
        </div>
      ) : null}
    </section>
  );
}