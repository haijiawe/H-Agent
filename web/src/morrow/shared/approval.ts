// 权限预设（DSH 的 PermissionSelect）：一个预设名同时决定沙箱与审批方式。
// 标签按 `value` 本地化，认不出来的值原样露出来——显示一个真实但陌生的词，
// 比编一个更好听的名字诚实。
import { t } from '../../i18n';
import type { PermissionPreset } from '../../api/core/protocol';

export const FULL_ACCESS_PRESET = 'danger-full-access';
export const CUSTOM_PRESET = 'custom';

/** DSH 的三档文案；host 给别的名字时用 host 的。 */
export function permissionLabel(value: string, name = ''): string {
  if (value === 'read-only') return t('new.permission.readOnly');
  if (value === 'workspace-write') return t('new.permission.workspaceWrite');
  if (value === FULL_ACCESS_PRESET || value === 'full-access') return t('new.permission.fullAccess');
  if (value === CUSTOM_PRESET) return t('new.permission.custom');
  if (value === 'auto') return t('new.permission.auto');
  return name !== '' ? name : value;
}

/** 预设的说明：DSH 在触发器的 title 上用它。 */
export function permissionDescription(preset: PermissionPreset | undefined): string {
  if (preset === undefined) return '';
  if (preset.value === 'read-only') return t('new.permission.readOnly.hint');
  if (preset.value === 'workspace-write') return t('new.permission.workspaceWrite.hint');
  if (preset.value === FULL_ACCESS_PRESET || preset.value === 'full-access') {
    return t('new.permission.fullAccess.hint');
  }
  return preset.description ?? '';
}

/** 由会话的 sandbox + approve 找回预设；没有匹配就是自定义。 */
export function presetOf(
  options: readonly PermissionPreset[],
  sandbox: string,
  approve: string,
): string {
  const match = options.find((option) => option.sandbox === sandbox && option.approve === approve);
  return match === undefined ? CUSTOM_PRESET : match.value;
}

/** 是否要把风险确认摆出来：放宽到完全权限（含自动审查）的那一档。 */
export function needsRiskConfirmation(
  options: readonly PermissionPreset[],
  from: string,
  to: string,
): boolean {
  const target = options.find((option) => option.value === to);
  if (target !== undefined) {
    if (target.sandbox !== 'full-access') return false;
  } else if (to !== FULL_ACCESS_PRESET && to !== 'full-access') {
    return false;
  }
  const current = options.find((option) => option.value === from);
  return current === undefined || current.sandbox !== 'full-access';
}
