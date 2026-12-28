// All user-visible copy lives in this file's `ZH` table. ZH is the source of
// truth; EN is a full translation, not a fallback chain. A missing key renders
// its own name, which is visible in a screenshot and caught by the copy audit.
//
// English is NOT in this file: it is `./i18n.en`, a dynamic import fetched by
// `loadEnglish()` before the locale becomes 'en'. A reader who never switches
// language never downloads those 54 KB. The tables are keyed by the Chinese
// source string, so the English module needs ZH at runtime rather than import
// time — that is why `buildEn(zh)` takes it as an argument instead of importing
// this module back (a cycle would break the lazy chunk).
//
// The locale is a module store rather than React context because the vendored
// chat slice takes `t` as a plain prop. Switching remounts AppFrame (see App.tsx)
// so every memoized child reads the new table in the same frame.
import { useSyncExternalStore } from 'react';
import type { ChatTranslate } from './vendor/chat/contract/slots';
import { ZH_CHROME } from './i18n.zh.chrome';
import { ZH_SETTINGS } from './i18n.zh.settings';
import { ZH_SESSION } from './i18n.zh.session';
import { ZH_MORROW } from './i18n.zh.morrow';
import { ZH_WIZARD } from './i18n.zh.wizard';

export type Locale = 'zh' | 'en';

const ZH: Record<string, string> = {
  ...ZH_CHROME,
  ...ZH_SETTINGS,
  ...ZH_SESSION,
  ...ZH_MORROW,
  ...ZH_WIZARD,
};

// English lives in its own chunk (./i18n.en): buildEn folds the Chinese
// table through the translation map. The chunk is fetched before the locale
// becomes en, so no frame is ever half-translated.

let english: Record<string, string> | null = null;

/** Fetch and build the English table. Idempotent; the chunk is requested once. */
export async function loadEnglish(): Promise<void> {
  if (english !== null) return;
  const module = await import('./i18n.en');
  english = module.buildEn(ZH);
}

function tableFor(which: Locale): Record<string, string> {
  if (which === 'zh') return ZH;
  return english ?? ZH;
}

let locale: Locale = readLocale();
const listeners = new Set<() => void>();

function readLocale(): Locale {
  try {
    const stored = globalThis.localStorage?.getItem('h-agent.ui-locale');
    return stored === 'en' ? 'en' : 'zh';
  } catch {
    return 'zh';
  }
}

export function getLocale(): Locale {
  return locale;
}

export async function setLocale(next: Locale): Promise<void> {
  if (locale === next) return;
  // Load before flipping: a locale with no table yet would render Chinese for
  // a frame, and the point of this store is that a switch is atomic.
  if (next === 'en' && english === null) await loadEnglish();
  locale = next;
  try {
    globalThis.localStorage?.setItem('h-agent.ui-locale', next);
  } catch {
    // A browser that refuses storage still gets the in-memory switch.
  }
  for (const listener of listeners) listener();
}

export function subscribeLocale(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useLocale(): Locale {
  return useSyncExternalStore(subscribeLocale, getLocale, getLocale);
}

const BUILTIN_WORKBENCHES: Record<string, { name: string; description: string }> = {
  general: { name: 'workbench.general.name', description: 'workbench.general.description' },
  chat: { name: 'workbench.chat.name', description: 'workbench.chat.description' },
  coding: { name: 'workbench.coding.name', description: 'workbench.coding.description' },
  writing: { name: 'workbench.writing.name', description: 'workbench.writing.description' },
  ptc: { name: 'workbench.ptc.name', description: 'workbench.ptc.description' },
  creator: { name: 'workbench.creator.name', description: 'workbench.creator.description' },
};

/** Built-in pack names are part of the interface, not server data; custom packs keep their name. */
export function workbenchName(slug: string, fallback: string): string {
  const entry = BUILTIN_WORKBENCHES[slug];
  return entry === undefined ? fallback : t(entry.name);
}

export function workbenchDescription(slug: string, fallback: string): string {
  const entry = BUILTIN_WORKBENCHES[slug];
  return entry === undefined ? fallback : t(entry.description);
}

/** " file" / " files" — the count itself is rendered by the caller. */
export function fileUnit(count: number): string {
  return t(count === 1 ? 'unit.file.one' : 'unit.file.many');
}

/** "1 reply" / "3 replies" — count included. */
export function replyText(count: number): string {
  return `${String(count)}${t(count === 1 ? 'unit.reply.one' : 'unit.reply.many')}`;
}

export function collapsedProcessText(count: number): string {
  return t(count === 1 ? 'unit.process.one' : 'unit.process.many', { v1: String(count) });
}

export function turnChangeText(turn: number): string {
  return t('unit.turnChange', { v1: String(turn) });
}

/** "1 轮 · 1 步" / "1 turn · 1 step" — both counts carry their own plural. */
export function statsCountText(turns: number, steps: number): string {
  const turnText = t(turns === 1 ? 'unit.turn.one' : 'unit.turn.many', { count: String(turns) });
  const stepText = t(steps === 1 ? 'unit.step.one' : 'unit.step.many', { count: String(steps) });
  return t('stats.counts', { turns: turnText, steps: stepText });
}

export const t: ChatTranslate = (key, params) => {
  // ZH is the fallback for a key EN has not translated yet; a key absent from
  // both renders as itself, which the audit treats as a failure.
  const template = tableFor(locale)[key] ?? ZH[key] ?? key;
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (whole, name: string) => {
    const value = params[name];
    return value === undefined ? whole : String(value);
  });
};

/** Test seam: the audit reads both tables without switching the app. */
export const tables: Record<Locale, Record<string, string>> = {
  zh: ZH,
  get en() {
    return english ?? ZH;
  },
};
