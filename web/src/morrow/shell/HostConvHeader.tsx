import type { JSX } from 'react';
import { t as ui } from '../../i18n';
import type { MorrowShellModel } from '../shared/types';
import {
  HOST_PRESET_LABEL_KEYS,
  HOST_PRESET_ORDER,
  type HostLayoutState,
  type HostPreset,
} from './morrowHostLayout';

export interface HostConvHeaderProps {
  model: MorrowShellModel;
  layout: HostLayoutState;
  compact: boolean;
  menuOpen: boolean;
  canvas: boolean;
  onApplyPreset: (preset: HostPreset) => void;
  onToggleCanvas: () => void;
  onToggleMenu: () => void;
  onToggleRight: () => void;
  onReset: () => void;
}

function presetLabel(preset: HostLayoutState['preset']): string {
  return preset === 'custom' ? ui('morrow.host.custom') : ui(HOST_PRESET_LABEL_KEYS[preset]);
}

/**
 * 会话头：横跨中列与右栏的一级工具条。
 * 左边是会话名、模式与布局预设，右边是面板菜单和右栏开关。
 */
export function HostConvHeader({
  model,
  layout,
  compact,
  menuOpen,
  canvas,
  onApplyPreset,
  onToggleCanvas,
  onToggleMenu,
  onToggleRight,
  onReset,
}: HostConvHeaderProps): JSX.Element {
  const rightOpen = !compact && layout.rightOpen && layout.right.length > 0;
  return (
    <div className="mo-host-toolbar">
      <span className="mo-host-session-title mo-truncate">
        {model.title || ui('morrow.sidebar.newSession')}
      </span>
      <span className="mo-host-session-badge mo-mono">
        {model.workbench === 'coding'
          ? '编程模式'
          : model.workbench === 'creator'
            ? ui('workbench.creator.name')
            : '通用模式'}
      </span>
      <div className="mo-host-presets" role="group" aria-label={ui('morrow.host.layout')}>
        {HOST_PRESET_ORDER.map((preset) => (
          <button
            key={preset}
            type="button"
            className={'mo-host-preset' + (layout.preset === preset ? ' is-active' : '')}
            onClick={() => onApplyPreset(preset)}
          >
            {ui(HOST_PRESET_LABEL_KEYS[preset])}
          </button>
        ))}
        {layout.preset === 'custom' ? (
          <span className="mo-host-preset is-current">{presetLabel(layout.preset)}</span>
        ) : null}
      </div>
      <span className="mo-host-spacer" />
      <button
        type="button"
        className="mo-host-action mo-host-desktop-only"
        onClick={onToggleMenu}
        aria-expanded={menuOpen}
      >
        {ui('morrow.host.panel')}
        {layout.right.length + layout.bottom.length === 0 ? null : (
          <span className="mo-host-count mo-mono">{layout.right.length + layout.bottom.length}</span>
        )}
      </button>
      <button
        type="button"
        className={'mo-host-action mo-host-desktop-only mo-host-canvas-toggle' + (canvas ? ' is-active' : '')}
        data-testid="host-canvas-toggle"
        aria-pressed={canvas}
        title={canvas ? ui('morrow.host.exitCanvas') : ui('morrow.host.canvasHint')}
        onClick={onToggleCanvas}
      >
        <span aria-hidden="true">❐</span>
        {canvas ? ui('morrow.host.exitCanvas') : ui('morrow.host.freeCanvas')}
      </button>
      <button
        type="button"
        className={'mo-host-action mo-host-desktop-only mo-host-right-toggle' + (rightOpen ? ' is-active' : '')}
        onClick={onToggleRight}
        aria-pressed={rightOpen}
      >
        右栏
      </button>
      <button
        type="button"
        className="mo-host-action mo-host-desktop-only"
        onClick={onReset}
        title={ui('morrow.host.reset')}
      >
        {ui('morrow.host.reset')}
      </button>
    </div>
  );
}