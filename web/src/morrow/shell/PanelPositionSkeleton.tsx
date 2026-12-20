// 前端面板位置骨架：一个不绑定具体面板内容的布局缩略图 + 位置选择器。
//
// 图本身只是「左栏 / 中列 / 右栏 / 底栏 / 浮动」五块骨架，和真实停靠区一一对应；
// 面板菜单和以后的工作区布局设置共用这个组件，换主题只改 CSS，不用重画。
import type { JSX } from 'react';
import { t as ui } from '../../i18n';
import {
  HOST_PRESETS,
  HOST_PRESET_LABEL_KEYS,
  HOST_PRESET_ORDER,
  type HostPlacement,
  type HostPreset,
} from './morrowHostLayout';

export interface PanelPositionSkeletonProps {
  placement: HostPlacement;
  /** When set, the preview draws that preset's dock skeleton instead of one panel's spot. */
  preset?: HostPreset | 'custom' | null;
  label?: string;
}

export function PanelPositionSkeleton({
  placement,
  preset = null,
  label,
}: PanelPositionSkeletonProps): JSX.Element {
  const chosen = preset !== null && preset !== 'custom' ? HOST_PRESETS[preset] : null;
  const hasRight = chosen === null ? placement === 'right' : chosen.right.length > 0;
  const hasBottom = chosen === null ? placement === 'bottom' : chosen.bottom.length > 0;
  const activeRight = chosen === null && placement === 'right';
  const activeBottom = chosen === null && placement === 'bottom';
  const floating = chosen === null && placement === 'float';
  return (
    <div
      className="mo-pos-skeleton"
      data-testid="panel-position-skeleton"
      data-placement={placement}
      data-right={hasRight ? '1' : '0'}
      data-bottom={hasBottom ? '1' : '0'}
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
          <span className="mo-pos-block" />
        </div>
      ) : null}
      {floating ? (
        <div className="mo-pos-float is-active" data-zone="float" aria-hidden="true">
          <span className="mo-pos-tab" />
          <span className="mo-pos-block" />
        </div>
      ) : null}
      {chosen === null && placement === 'closed' ? (
        <span className="mo-pos-closed" aria-hidden="true">×</span>
      ) : null}
    </div>
  );
}

const PLACEMENTS: readonly { id: HostPlacement; labelKey: string }[] = [
  { id: 'right', labelKey: 'morrow.host.placeRight' },
  { id: 'bottom', labelKey: 'morrow.host.placeBottom' },
  { id: 'float', labelKey: 'morrow.host.float' },
  { id: 'closed', labelKey: 'morrow.host.close' },
];

export interface PanelPositionPickerProps {
  panelId: string;
  panelLabel: string;
  panelGlyph: string;
  placement: HostPlacement;
  preset: HostPreset | 'custom';
  onPlace: (placement: HostPlacement) => void;
  /** Omit to hide the common-layout grid (e.g. a host without layout presets). */
  onApplyPreset?: (preset: HostPreset) => void;
  onBack: () => void;
}

export function PanelPositionPicker({
  panelId,
  panelLabel,
  panelGlyph,
  placement,
  preset,
  onPlace,
  onApplyPreset,
  onBack,
}: PanelPositionPickerProps): JSX.Element {
  return (
    <div className="mo-pos-picker" data-testid="panel-position-picker" data-panel={panelId}>
      <header className="mo-pos-head">
        <button
          type="button"
          className="mo-pos-back"
          data-testid="panel-position-back"
          aria-label={ui('morrow.host.back')}
          title={ui('morrow.host.back')}
          onClick={onBack}
        >
          ‹
        </button>
        <strong>{ui('morrow.host.panelPosition')}</strong>
        <span className="mo-pos-panel">
          <span className="mo-pos-panel-glyph" aria-hidden="true">{panelGlyph}</span>
          {panelLabel}
        </span>
      </header>
      <PanelPositionSkeleton placement={placement} />
      <div className="mo-pos-options" role="group" aria-label={ui('morrow.host.panelPosition')}>
        {PLACEMENTS.map((item) => (
          <button
            key={item.id}
            type="button"
            className={'mo-pos-option' + (placement === item.id ? ' is-active' : '')}
            data-testid={'panel-place-' + item.id}
            data-placement={item.id}
            aria-pressed={placement === item.id}
            onClick={() => onPlace(item.id)}
          >
            {ui(item.labelKey)}
          </button>
        ))}
      </div>
      {onApplyPreset === undefined ? null : (
        <div className="mo-pos-presets">
          <span className="mo-pos-section-label">{ui('morrow.host.commonLayouts')}</span>
          <div className="mo-pos-preset-grid" role="group" aria-label={ui('morrow.host.commonLayouts')}>
            {HOST_PRESET_ORDER.map((id) => {
              const layout = HOST_PRESETS[id];
              const preview: HostPlacement =
                layout.bottom.length > 0 ? 'bottom' : layout.right.length > 0 ? 'right' : 'closed';
              return (
                <button
                  key={id}
                  type="button"
                  className={'mo-pos-preset' + (preset === id ? ' is-active' : '')}
                  data-testid={'panel-layout-' + id}
                  aria-pressed={preset === id}
                  onClick={() => onApplyPreset(id)}
                >
                  <PanelPositionSkeleton
                    placement={preview}
                    preset={id}
                    label={ui(HOST_PRESET_LABEL_KEYS[id])}
                  />
                  <span>{ui(HOST_PRESET_LABEL_KEYS[id])}</span>
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}