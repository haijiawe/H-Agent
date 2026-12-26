// Browser-owned environment inputs for the host shell: viewport, compact mode,
// localStorage access and the first-paint layout choice. Keeping these here
// leaves MorrowHostShell as the coordinator instead of the owner of browser
// globals.
import type { MorrowShellModel } from '../shared/types';
import { readBrowserUrl } from '../../state/workspace/browser';
import {
  HOST_STORAGE_KEY,
  loadHostLayout,
  type HostLayoutState,
  type HostPreset,
  type HostViewport,
} from './morrowHostLayout';

export const MOBILE_QUERY = '(max-width: 1023px)';

export function readCompact(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false;
  return window.matchMedia(MOBILE_QUERY).matches;
}

export function readViewport(): HostViewport {
  if (typeof window === 'undefined') return { width: 1280, height: 800 };
  return { width: window.innerWidth, height: window.innerHeight };
}

export function browserStorage(): Pick<Storage, 'getItem' | 'setItem'> | null {
  if (typeof window === 'undefined') return null;
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

/**
 * 第一次进入 Coding 时，只有「没有保存过宿主布局」且这个会话已经留下过浏览器
 * 地址」才把预览放在前面。没有地址时不抢文件页，避免每次打开都是一个空 iframe；
 * 有地址时不把用户上一次看过的页面藏到第三个标签里。
 */
export function initialHostLayout(
  storage: Pick<Storage, 'getItem' | 'setItem'> | null,
  model: MorrowShellModel,
): HostLayoutState {
  const fallback: HostPreset = model.workbench === 'coding' ? 'coding' : 'general';
  const layout = loadHostLayout(storage, fallback);
  if (storage === null || model.workbench !== 'coding' || model.activeSessionId === null) {
    return layout;
  }
  try {
    if (storage.getItem(HOST_STORAGE_KEY) !== null) return layout;
  } catch {
    return layout;
  }
  if (!layout.right.includes('preview')) return layout;
  if (readBrowserUrl(model.activeSessionId) === null) return layout;
  return { ...layout, activeRight: 'preview', rightOpen: true };
}