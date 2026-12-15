// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 画布宽度约束，搬自 Morrow 的 store.ts:345-362（CANVAS_MIN / CANVAS_MAX /
// CANVAS_CHAT_MIN / maxCanvasWidthForViewport / clampCanvasWidth）。
//
// 这里只保留纯函数：Morrow 的版本读 window 与 store，H 的版本收参数，
// 好让它在 jsdom 里可测、在真实路由里由调用方喂视口。

/** 画布最窄：再窄文档页的 22px 内边距会把正文压成一条。 */
export const CANVAS_MIN = 320;
/** 画布最宽：上限本身，不是视口。 */
export const CANVAS_MAX = 960;
/** 中列至少留这么多，画布才允许继续长。 */
export const CANVAS_CHAT_MIN = 560;
/** 双击恢复的默认宽度（源码默认档；截图档是 360）。 */
export const CANVAS_DEFAULT = 420;

export interface WidthLimits {
  min: number;
  max: number;
}

export function clampCanvasWidth(width: number, max: number = CANVAS_MAX): number {
  return Math.min(max, Math.max(CANVAS_MIN, Math.round(width)));
}

/**
 * 视口能容下的最大画布宽度。
 *
 * 窄窗口（≤1200）走截图档的 68vw，宽窗口按「左栏 + 中列最小 560」反推，
 * 两者都不越过 CANVAS_MAX。这与 Morrow 的 maxCanvasWidthForViewport 同形，
 * 只是把 window 换成参数，左栏宽度也由调用方给。
 */
export function maxCanvasWidth(viewportWidth: number, sidebarWidth: number): number {
  if (viewportWidth <= 1200) {
    return Math.max(CANVAS_MIN, Math.min(CANVAS_MAX, Math.round(viewportWidth * 0.68)));
  }
  const room = viewportWidth - sidebarWidth - CANVAS_CHAT_MIN;
  return Math.max(CANVAS_MIN, Math.min(CANVAS_MAX, room));
}

export function canvasLimits(viewportWidth: number, sidebarWidth: number): WidthLimits {
  return { min: CANVAS_MIN, max: maxCanvasWidth(viewportWidth, sidebarWidth) };
}
