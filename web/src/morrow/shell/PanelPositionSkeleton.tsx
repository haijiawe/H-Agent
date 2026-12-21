// 前端面板位置骨架：一个不绑定具体面板内容的布局缩略图。
//
// 图本身只是「左栏 / 中列 / 右栏 / 底栏 / 浮动窗」五块骨架，和真实停靠区一一对应；
// 面板菜单里的布局工作台和内置预设共用这个组件，换主题只改 CSS，不用重画。
import type { JSX } from 'react';
import { t as ui } from '../../i18n';
import {
  HOST_PRESETS,
  type HostFloatWindow,
  type HostPlacement,
  type HostPreset,
} from './morrowHostLayout';

export interface PanelPositionSkeletonProps {
  placement: HostPlacement;
  /** When set, the preview draws that preset's dock skeleton instead of one panel's spot. */
  preset?: HostPreset | 'custom' | null;
  label?: string;
  /** Live float windows; omitted falls back to one overlay when placement is float. */
  floats?: readonly HostFloatWindow[];
  rightCount?: number;
  bottomCount?: number;
  /** Explicit dock presence for a full-layout preview (independent of one panel). */
  showRight?: boolean;
  showBottom?: boolean;
  /** Full-workspace canvas snapshot: hide dock columns and position every window freely. */
  canvas?: boolean;
  viewport?: { width: number; height: number } | null;
}

export function PanelPositionSkeleton({
  placement,
  preset = null,
  label,
  floats,
  rightCount,
  bottomCount,
  showRight,
  showBottom,
  canvas = false,
  viewport = null,
}: PanelPositionSkeletonProps): JSX.Element {
  const chosen = preset !== null && preset !== 'custom' ? HOST_PRESETS[preset] : null;
  const hasRight =
    !canvas && (showRight ?? (chosen === null ? placement === 'right' : chosen.right.length > 0));
  const hasBottom =
    !canvas && (showBottom ?? (chosen === null ? placement === 'bottom' : chosen.bottom.length > 0));
  const viewportWidth = viewport !== null && viewport.width > 0 ? viewport.width : 1280;
  const viewportHeight = viewport !== null && viewport.height > 0 ? viewport.height : 800;
  const activeRight = chosen === null && placement === 'right' && hasRight;
  const activeBottom = chosen === null && placement === 'bottom' && hasBottom;
  const previewFloats: readonly HostFloatWindow[] =
    floats !== undefined
      ? floats
      : placement === 'float'
        ? [{
            id: 'run',
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            z: 1,
          }]
        : [];
  const resolvedRightCount = chosen === null ? (rightCount ?? 0) : chosen.right.length;
  const resolvedBottomCount = chosen === null ? (bottomCount ?? 0) : chosen.bottom.length;
  return (
    <div
      className={'mo-pos-skeleton' + (canvas ? ' is-canvas' : '')}
      data-testid="panel-position-skeleton"
      data-placement={placement}
      data-right={hasRight ? '1' : '0'}
      data-bottom={hasBottom ? '1' : '0'}
      data-float-count={previewFloats.length}
      data-mode={canvas ? 'canvas' : 'dock'}
      {...(chosen === null ? {} : { 'data-preset': preset ?? undefined })}
      role="img"
      aria-label={label ?? ui('morrow.host.positionSkeleton')}
    >
      <div className="mo-pos-left" aria-hidden="true">
        <span className="mo-pos-line" />
        <span className="mo-pos-line mo-pos-line-short" />
        <span className="mo-pos-line" />
      </div>
      <div className="mo-pos-main" aria-hidden="true">
        <span className="mo-pos-line mo-pos-line-wide" />
        <span className="mo-pos-line" />
        <span className="mo-pos-line mo-pos-line-short" />
      </div>
      {hasRight ? (
        <div
          className={'mo-pos-dock mo-pos-right' + (activeRight ? ' is-active' : '')}
          data-zone="right"
          aria-hidden="true"
        >
          <span className="mo-pos-tab" />
          {resolvedRightCount > 1 ? (
            <span className="mo-pos-count">{resolvedRightCount}</span>
          ) : null}
          <span className="mo-pos-block" />
        </div>
      ) : null}
      {hasBottom ? (
        <div
          className={'mo-pos-dock mo-pos-bottom' + (activeBottom ? ' is-active' : '')}
          data-zone="bottom"
          aria-hidden="true"
        >
          <span className="mo-pos-tab" />
          {resolvedBottomCount > 1 ? (
            <span className="mo-pos-count">{resolvedBottomCount}</span>
          ) : null}
          <span className="mo-pos-block" />
        </div>
      ) : null}
      {previewFloats.slice(0, canvas ? 6 : 4).map((window, index) => {
        const isDefault = window.width === 0 || window.height === 0;
        const style = isDefault
          ? { right: `${10 + index * 6}px`, bottom: `${10 + index * 6}px`, left: 'auto', top: 'auto', width: '46%', height: '44%' }
          : {
              left: `${String(Math.max(2, Math.min(76, (window.x / viewportWidth) * 100)))}%`,
              top: `${String(Math.max(2, Math.min(72, (window.y / viewportHeight) * 100)))}%`,
              width: `${String(Math.max(18, Math.min(66, (window.width / viewportWidth) * 100)))}%`,
              height: `${String(Math.max(18, Math.min(62, (window.height / viewportHeight) * 100)))}%`,
            };
        return (
          <div
            key={window.id}
            className={'mo-pos-float' + (index === previewFloats.length - 1 ? ' is-active' : '')}
            data-zone="float"
            aria-hidden="true"
            style={style}
          >
            <span className="mo-pos-tab" />
            <span className="mo-pos-block" />
          </div>
        );
      })}
      {chosen === null && placement === 'closed' && previewFloats.length === 0 ? (
        <span className="mo-pos-closed" aria-hidden="true">×</span>
      ) : null}
    </div>
  );
}