// Frame geometry that outlives a reload.
//
// The right column is an operator preference, not a session fact: it belongs
// next to the window, not in the session log. Only the width is stored here —
// open / active live with the per-session dock store, because they name which
// document is on screen and must not leak into another session.
import { RIGHTBAR_MIN } from '../../components/frame/columns';

// v2: 旧的默认右栏是 55% 视口，存下来的宽度会把对话继续挤窄。布局改成
// 对话优先后，旧宽度不再代表当前构图；一次重置好过让读者手动拖回来。
export const RIGHT_WIDTH_KEY = 'haijiawe.frame.rightWidth.v2';
const RIGHT_WIDTH_HARD_MAX = 10_000;

/**
 * Read the saved right-column width, bounded to a value a person could have
 * dragged. The viewport-specific cap stays in AppFrame's column solver: doing
 * it here would turn a 800px preference into 717px merely because the tab was
 * reopened on a narrower window, and then save that loss back.
 *
 * @param fallback - width to use when there is no usable saved value.
 * @returns a whole-pixel preference between the floor and the hard ceiling.
 */
export function readRightWidth(fallback: number): number {
  try {
    const raw = window.localStorage.getItem(RIGHT_WIDTH_KEY);
    if (raw === null) return fallback;
    const value = Number(raw);
    if (!Number.isFinite(value)) return fallback;
    return Math.min(Math.max(RIGHTBAR_MIN, Math.round(value)), RIGHT_WIDTH_HARD_MAX);
  } catch {
    return fallback;
  }
}

/**
 * Save the width without letting a disabled / quota-full storage break the
 * frame. The next drag is still free to try again.
 *
 * @param width - whole-pixel preference after the latest drag.
 */
export function writeRightWidth(width: number): void {
  try {
    window.localStorage.setItem(RIGHT_WIDTH_KEY, String(Math.round(width)));
  } catch {
    // Storage is an enhancement; the in-memory width remains authoritative.
  }
}
