// English strings, in a chunk of their own so a reader who never
// switches language never downloads them. i18n.ts owns the runtime;
// this module owns the words. It is fetched before the locale flips,
// so a switch is atomic rather than instant (see i18n.ts).
// EN is keyed by the Chinese source string so one translation covers every key
// that shares it; duplicate keys in ZH still get the same sentence.
import { EN_BY_ZH_CHROME, EN_EXTRA_CHROME } from './i18n.en.chrome';
import { EN_BY_ZH_SETTINGS, EN_EXTRA_SETTINGS } from './i18n.en.settings';
import { EN_BY_ZH_SESSION, EN_EXTRA_SESSION } from './i18n.en.session';
import { EN_BY_ZH_MORROW, EN_EXTRA_MORROW } from './i18n.en.morrow';
import { EN_EXTRA_WIZARD } from './i18n.en.wizard';

const EN_BY_ZH: Record<string, string> = {
  ...EN_BY_ZH_CHROME,
  ...EN_BY_ZH_SETTINGS,
  ...EN_BY_ZH_SESSION,
  ...EN_BY_ZH_MORROW,
};

const EN_EXTRA: Record<string, string> = {
  ...EN_EXTRA_CHROME,
  ...EN_EXTRA_SETTINGS,
  ...EN_EXTRA_SESSION,
  ...EN_EXTRA_MORROW,
  ...EN_EXTRA_WIZARD,
};

/**
 * Fold the Chinese table through the translation map. zh is passed in
 * rather than imported so this module never imports i18n.ts back
 * (i18n.ts dynamic-imports this file, and a cycle would break it).
 */
export function buildEn(zh: Record<string, string>): Record<string, string> {
  const folded = Object.entries(zh).map(([key, value]) => [key, EN_BY_ZH[value] ?? value]);
  return { ...Object.fromEntries(folded), ...EN_EXTRA };
}
