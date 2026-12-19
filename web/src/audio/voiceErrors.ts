// 语音类 API 失败 → 本地化文案。后端错误 details.code 是稳定分类，顶层 message
// 只是英文诊断；UI 优先翻译分类，未知分类再回落到服务端诊断。
import { t as ui } from '../i18n';

export function voiceFailureCode(error: unknown): string | undefined {
  if (typeof error !== 'object' || error === null) return undefined;
  const record = error as { details?: unknown; code?: unknown };
  const details = record.details;
  if (typeof details === 'object' && details !== null) {
    const code = (details as { code?: unknown }).code;
    if (typeof code === 'string' && code !== '') return code;
  }
  return typeof record.code === 'string' && record.code !== '' ? record.code : undefined;
}

export function voiceErrorText(error: unknown, fallbackKey = 'settings.voice.failed'): string {
  const code = voiceFailureCode(error);
  switch (code) {
    case 'sign-in-required':
      return ui('settings.voice.errorSignIn');
    case 'api-key-invalid':
      return ui('settings.voice.errorBadKey');
    case 'rate-limited':
      return ui('settings.voice.errorRateLimited');
    case 'quota-exceeded':
      return ui('settings.voice.errorQuota');
    case 'service-unavailable':
    case 'service-error':
    case 'failed':
      return ui('settings.voice.errorService');
    case 'invalid-audio':
      return ui('settings.voice.errorInvalidAudio');
    case 'timeout':
      return ui('settings.voice.errorTimeout');
    case 'disabled':
    case 'not_configured':
    case 'not-configured':
    case 'no-provider':
    case 'not-found':
      return ui('settings.voice.errorUnavailable');
    case 'runtime-required':
      return ui('settings.voice.errorRuntime');
    case 'preparation-required':
    case 'unprepared':
      return ui('settings.voice.errorPreparation');
    case 'text-rejected':
      return ui('settings.voice.errorTextRejected');
    case 'provider_not_found':
    case 'provider-not-found':
      return ui('settings.voice.errorProvider');
    case 'voice_not_offered':
    case 'voice-not-offered':
      return ui('settings.voice.errorVoice');
    case 'source_locked':
    case 'source-locked':
      return ui('settings.voice.errorSourceLocked');
    case 'invalid_source':
    case 'invalid-source':
      return ui('settings.voice.errorSource');
    case 'not_preparable':
      return ui('settings.voice.errorNotPreparable');
    default:
      break;
  }
  if (error instanceof Error && error.message.trim() !== '') return error.message;
  return ui(fallbackKey);
}