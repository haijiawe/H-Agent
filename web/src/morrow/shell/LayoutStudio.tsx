// 布局工作台：把「面板位置」从四个固定按钮升级为可自定义的自由布局面板。
//
// 左列是完整工作区的面板分布（右栏 / 底栏 / 浮动窗 / 未打开），可拖放、可点选；
// 右列是当前面板的位置与浮动窗几何、三栏尺寸、我的布局（保存/应用/重命名/删除/
// 导入导出）以及内置预设。这里只发命令，不直接改存储；所有状态变化都回到
// morrowHostLayout 的纯函数，由 MorrowHostShell 统一提交并持久化。
import { useEffect, useMemo, useRef, useState } from 'react';
import type { DragEvent as ReactDragEvent, JSX, PointerEvent as ReactPointerEvent } from 'react';
import { t as ui } from '../../i18n';
import { PanelPositionSkeleton } from './PanelPositionSkeleton';
import {
  HOST_GRID_MAX,
  HOST_PANELS,
  HOST_PRESET_LABEL_KEYS,
  HOST_PRESET_ORDER,
  HOST_SIZE_LIMITS,
  clampHostFloatRect,
  floatWindowOf,
  placementOfPanel,
  type HostDock,
  type HostFloatRect,
  type HostFloatSlot,
  type HostFloatWindow,
  type HostLayoutSnapshot,
  type HostLayoutState,
  type HostPanelId,
  type HostPlacement,
  type HostPreset,
  type HostSavedLayout,
  type HostSizes,
  type HostViewport,
} from './morrowHostLayout';

const LAYOUT_DRAG_MIME = 'application/x-morrow-layout-panel';

const PLACEMENTS: readonly { id: HostPlacement; labelKey: string }[] = [
  { id: 'right', labelKey: 'morrow.host.placeRight' },
  { id: 'bottom', labelKey: 'morrow.host.placeBottom' },
  { id: 'float', labelKey: 'morrow.host.float' },
  { id: 'closed', labelKey: 'morrow.host.close' },
];

const ZONES: readonly { id: HostPlacement; labelKey: string; emptyKey: string }[] = [
  { id: 'right', labelKey: 'morrow.host.right', emptyKey: 'morrow.host.zoneEmpty' },
  { id: 'bottom', labelKey: 'morrow.host.bottom', emptyKey: 'morrow.host.zoneEmpty' },
  { id: 'float', labelKey: 'morrow.host.zoneFloat', emptyKey: 'morrow.host.zoneEmpty' },
  { id: 'closed', labelKey: 'morrow.host.zoneClosed', emptyKey: 'morrow.host.zoneEmpty' },
];

function panelLabel(id: HostPanelId): string {
  const meta = HOST_PANELS.find((panel) => panel.id === id);
  return meta === undefined ? id : ui(meta.labelKey);
}

function panelGlyph(id: HostPanelId): string {
  const meta = HOST_PANELS.find((panel) => panel.id === id);
  return meta === undefined ? '□' : meta.glyph;
}

function placementLabel(placement: HostPlacement): string {
  if (placement === 'right') return ui('morrow.host.placeRight');
  if (placement === 'bottom') return ui('morrow.host.placeBottom');
  if (placement === 'float') return ui('morrow.host.float');
  return ui('morrow.host.closed');
}

function snapshotPlacement(snapshot: HostLayoutSnapshot): HostPlacement {
  if (snapshot.mode === 'canvas' || snapshot.floats.length > 0) return 'float';
  if (snapshot.bottomOpen && snapshot.bottom.length > 0) return 'bottom';
  if (snapshot.rightOpen && snapshot.right.length > 0) return 'right';
  return 'closed';
}

const FLOAT_SLOTS: readonly { id: HostFloatSlot; labelKey: string; glyph: string }[] = [
  { id: 'left-half', labelKey: 'morrow.host.slotLeft', glyph: '◧' },
  { id: 'right-half', labelKey: 'morrow.host.slotRight', glyph: '◨' },
  { id: 'top-half', labelKey: 'morrow.host.slotTop', glyph: '⬒' },
  { id: 'bottom-half', labelKey: 'morrow.host.slotBottom', glyph: '⬓' },
];

interface CanvasDragSession {
  id: HostPanelId;
  startX: number;
  startY: number;
  base: HostFloatWindow;
  viewportWidth: number;
  viewportHeight: number;
  scaleX: number;
  scaleY: number;
}

export interface LayoutStudioProps {
  panelId: HostPanelId;
  layout: HostLayoutState;
  viewport: HostViewport | null;
  onPlace: (id: HostPanelId, placement: HostPlacement) => void;
  onMovePanel: (id: HostPanelId, dock: HostDock, before?: HostPanelId | null) => void;
  onFloatRect: (id: HostPanelId, rect: Partial<HostFloatRect>) => void;
  onFloatRectSnapped: (id: HostPanelId, rect: Partial<HostFloatRect>) => void;
  onPlaceSlot: (id: HostPanelId, slot: HostFloatSlot) => void;
  onEnterCanvas: () => void;
  onExitCanvas: () => void;
  onAutoTile: () => void;
  onMinimizeFloat: (id: HostPanelId) => void;
  onRestoreFloat: (id: HostPanelId) => void;
  onMaximizeFloat: (id: HostPanelId) => void;
  onLockFloat: (id: HostPanelId) => void;
  onFloatToFront: (id: HostPanelId) => void;
  onFloatToBack: (id: HostPanelId) => void;
  onSetSnap: (gridSize: number, snapEdges: boolean) => void;
  onSizes: (sizes: Partial<HostSizes>) => void;
  onApplyPreset: (preset: HostPreset) => void;
  onSaveLayout: (name: string) => void;
  onApplySavedLayout: (id: string) => boolean;
  onRenameSavedLayout: (id: string, name: string) => boolean;
  onDeleteSavedLayout: (id: string) => void;
  onImportLayout: (raw: string) => boolean;
  exportLayoutJson: () => string;
  onCopyText: (text: string) => Promise<boolean>;
  onBack: () => void;
}

export function LayoutStudio({
  panelId,
  layout,
  viewport,
  onPlace,
  onMovePanel,
  onFloatRect,
  onFloatRectSnapped,
  onPlaceSlot,
  onEnterCanvas,
  onExitCanvas,
  onAutoTile,
  onMinimizeFloat,
  onRestoreFloat,
  onMaximizeFloat,
  onLockFloat,
  onFloatToFront,
  onFloatToBack,
  onSetSnap,
  onSizes,
  onApplyPreset,
  onSaveLayout,
  onApplySavedLayout,
  onRenameSavedLayout,
  onDeleteSavedLayout,
  onImportLayout,
  exportLayoutJson,
  onCopyText,
  onBack,
}: LayoutStudioProps): JSX.Element {
  const [selectedId, setSelectedId] = useState<HostPanelId>(panelId);
  const [draggingId, setDraggingId] = useState<HostPanelId | null>(null);
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  const [layoutName, setLayoutName] = useState('');
  const [layoutNotice, setLayoutNotice] = useState('');
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameText, setRenameText] = useState('');
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState('');
  const [exportOpen, setExportOpen] = useState(false);
  const [exportCopied, setExportCopied] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const canvasMode = layout.mode === 'canvas';
  const viewportWidth = viewport?.width ?? ((typeof window === 'undefined' ? 1280 : window.innerWidth) || 1280);
  const viewportHeight = viewport?.height ?? ((typeof window === 'undefined' ? 800 : window.innerHeight) || 800);

  useEffect(() => {
    setSelectedId(panelId);
  }, [panelId]);

  useEffect(() => {
    if (!exportCopied) return undefined;
    const timer = window.setTimeout(() => setExportCopied(false), 1600);
    return () => window.clearTimeout(timer);
  }, [exportCopied]);

  const placement = placementOfPanel(layout, selectedId);
  const selectedFloat = floatWindowOf(layout, selectedId);
  const closedPanels = useMemo(
    () => HOST_PANELS.filter((panel) => placementOfPanel(layout, panel.id) === 'closed'),
    [layout],
  );
  const dockIdsFor = (zone: HostPlacement): readonly HostPanelId[] => {
    if (zone === 'right') return layout.right;
    if (zone === 'bottom') return layout.bottom;
    if (zone === 'float') return layout.floats.map((window) => window.id);
    return closedPanels.map((panel) => panel.id);
  };
  const dockOrder = placement === 'right' ? layout.right : placement === 'bottom' ? layout.bottom : null;
  const dockIndex = dockOrder === null ? -1 : dockOrder.indexOf(selectedId);

  const beginDrag = (event: ReactDragEvent<HTMLElement>, id: HostPanelId): void => {
    event.dataTransfer.effectAllowed = 'move';
    event.dataTransfer.setData(LAYOUT_DRAG_MIME, id);
    event.dataTransfer.setData('text/plain', id);
    setDraggingId(id);
    setDropTarget(null);
  };

  const readDraggedId = (event: ReactDragEvent<HTMLElement>): HostPanelId | null => {
    const raw =
      event.dataTransfer.getData(LAYOUT_DRAG_MIME) ||
      event.dataTransfer.getData('text/plain') ||
      draggingId ||
      '';
    return (HOST_PANELS as readonly { id: HostPanelId }[]).some((panel) => panel.id === raw)
      ? (raw as HostPanelId)
      : null;
  };

  const finishDrag = (): void => {
    setDraggingId(null);
    setDropTarget(null);
  };

  const dropOnZone = (event: ReactDragEvent<HTMLElement>, zone: HostPlacement): void => {
    event.preventDefault();
    event.stopPropagation();
    const id = readDraggedId(event);
    if (id === null) {
      finishDrag();
      return;
    }
    setSelectedId(id);
    if (zone === 'right' || zone === 'bottom') {
      onMovePanel(id, zone, null);
    } else {
      onPlace(id, zone);
    }
    finishDrag();
  };

  const dropOnChip = (
    event: ReactDragEvent<HTMLElement>,
    zone: HostPlacement,
    before: HostPanelId,
  ): void => {
    event.preventDefault();
    event.stopPropagation();
    const id = readDraggedId(event);
    if (id === null) {
      finishDrag();
      return;
    }
    setSelectedId(id);
    if (id !== before && (zone === 'right' || zone === 'bottom')) {
      onMovePanel(id, zone, before);
    } else if (id !== before && zone === 'float') {
      onPlace(id, 'float');
    } else if (id !== before && zone === 'closed') {
      onPlace(id, 'closed');
    }
    finishDrag();
  };

  const moveInDock = (direction: -1 | 1): void => {
    if (dockOrder === null || dockIndex < 0) return;
    const targetIndex = dockIndex + direction;
    if (targetIndex < 0 || targetIndex >= dockOrder.length) return;
    if (direction === -1) {
      const before = dockOrder[dockIndex - 1];
      if (before !== undefined) onMovePanel(selectedId, placement as HostDock, before);
      return;
    }
    const afterNext = dockOrder[dockIndex + 2];
    onMovePanel(selectedId, placement as HostDock, afterNext ?? null);
  };

  const adjustFloat = (patch: Partial<HostFloatRect>): void => {
    if (selectedFloat === null) return;
    onFloatRect(selectedId, patch);
  };

  const centerFloat = (): void => {
    if (selectedFloat === null) return;
    const width = selectedFloat.width;
    const height = selectedFloat.height;
    onFloatRect(selectedId, clampHostFloatRect({
      ...selectedFloat,
      x: Math.max(0, (viewportWidth - width) / 2),
      y: Math.max(0, (viewportHeight - height) / 2),
    }, { width: viewportWidth, height: viewportHeight }));
  };

  const beginCanvasDrag = (event: ReactPointerEvent<HTMLElement>, floatWindow: HostFloatWindow): void => {
    if (event.button !== 0) return;
    const target = event.target as HTMLElement | null;
    if (target !== null && target.closest('button, input, textarea, select, a') !== null) return;
    setSelectedId(floatWindow.id);
    onFloatToFront(floatWindow.id);
    if (floatWindow.locked === true || floatWindow.maximized === true) return;
    const stage = stageRef.current;
    if (stage === null) return;
    event.preventDefault();
    const bounds = stage.getBoundingClientRect();
    const scaleX = bounds.width > 0 ? viewportWidth / bounds.width : 1;
    const scaleY = bounds.height > 0 ? viewportHeight / bounds.height : 1;
    const session: CanvasDragSession = {
      id: floatWindow.id,
      startX: event.clientX,
      startY: event.clientY,
      base: { ...floatWindow },
      viewportWidth,
      viewportHeight,
      scaleX,
      scaleY,
    };
    const onMove = (move: PointerEvent): void => {
      const dx = (move.clientX - session.startX) * session.scaleX;
      const dy = (move.clientY - session.startY) * session.scaleY;
      const next = clampHostFloatRect(
        { ...session.base, x: session.base.x + dx, y: session.base.y + dy },
        { width: session.viewportWidth, height: session.viewportHeight },
      );
      onFloatRectSnapped(session.id, { x: next.x, y: next.y });
    };
    const finish = (): void => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', finish);
      window.removeEventListener('pointercancel', finish);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', finish);
    window.addEventListener('pointercancel', finish);
  };

  const dropOnCanvas = (event: ReactDragEvent<HTMLElement>): void => {
    event.preventDefault();
    const id = readDraggedId(event);
    if (id === null) {
      finishDrag();
      return;
    }
    setSelectedId(id);
    onPlace(id, 'float');
    finishDrag();
  };

  const saveDraftLayout = (): void => {
    const trimmed = layoutName.trim();
    if (trimmed === '') {
      setLayoutNotice(ui('morrow.host.layoutNameRequired'));
      return;
    }
    onSaveLayout(trimmed);
    setLayoutName('');
    setLayoutNotice(ui('morrow.host.saved'));
  };

  const commitRename = (): void => {
    if (renamingId === null) return;
    const ok = onRenameSavedLayout(renamingId, renameText);
    if (!ok) {
      setLayoutNotice(ui('morrow.host.renameFailed'));
      return;
    }
    setRenamingId(null);
    setRenameText('');
    setLayoutNotice('');
  };

  const doImport = (): void => {
    if (onImportLayout(importText)) {
      setImportText('');
      setImportOpen(false);
      setLayoutNotice(ui('morrow.host.layoutImported'));
    } else {
      setLayoutNotice(ui('morrow.host.layoutImportFailed'));
    }
  };

  const exportAndCopy = (): void => {
    const text = exportLayoutJson();
    setExportOpen(true);
    void onCopyText(text).then((ok) => {
      setExportCopied(ok);
    });
  };

  const sizeRows: readonly { key: keyof HostSizes; labelKey: string; min: number; max: number }[] = [
    { key: 'left', labelKey: 'morrow.host.leftRail', min: HOST_SIZE_LIMITS.left.min, max: HOST_SIZE_LIMITS.left.max },
    { key: 'right', labelKey: 'morrow.host.right', min: HOST_SIZE_LIMITS.right.min, max: HOST_SIZE_LIMITS.right.max },
    { key: 'bottom', labelKey: 'morrow.host.bottom', min: HOST_SIZE_LIMITS.bottom.min, max: HOST_SIZE_LIMITS.bottom.max },
  ];

  const renderSavedLayout = (layoutItem: HostSavedLayout): JSX.Element => {
    const snapshot = layoutItem.snapshot;
    const summary = ui('morrow.host.layoutSummary', {
      v1: String(snapshot.right.length),
      v2: String(snapshot.bottom.length),
      v3: String(snapshot.floats.length),
    });
    return (
      <div className="mo-saved-layout" key={layoutItem.id} data-layout-id={layoutItem.id}>
        <div className="mo-saved-layout-preview" aria-hidden="true">
          <PanelPositionSkeleton
            placement={snapshotPlacement(snapshot)}
            floats={snapshot.floats}
            rightCount={snapshot.right.length}
            bottomCount={snapshot.bottom.length}
            showRight={snapshot.mode !== 'canvas' && snapshot.rightOpen && snapshot.right.length > 0}
            showBottom={snapshot.mode !== 'canvas' && snapshot.bottomOpen && snapshot.bottom.length > 0}
            canvas={snapshot.mode === 'canvas'}
            viewport={viewport}
            label={layoutItem.name}
          />
        </div>
        <div className="mo-saved-layout-copy">
          {renamingId === layoutItem.id ? (
            <input
              className="mo-saved-layout-input"
              data-testid="layout-saved-rename-input"
              value={renameText}
              aria-label={ui('morrow.host.rename')}
              onChange={(event) => setRenameText(event.target.value)}
              onBlur={commitRename}
              onKeyDown={(event) => {
                if (event.key === 'Enter') {
                  event.preventDefault();
                  commitRename();
                } else if (event.key === 'Escape') {
                  event.preventDefault();
                  setRenamingId(null);
                  setRenameText('');
                }
              }}
              autoFocus
            />
          ) : (
            <strong className="mo-saved-layout-name">{layoutItem.name}</strong>
          )}
          <span className="mo-saved-layout-meta">{summary}</span>
        </div>
        <div className="mo-saved-layout-actions">
          <button
            type="button"
            data-testid="layout-saved-apply"
            onClick={() => {
              if (onApplySavedLayout(layoutItem.id)) {
                setLayoutNotice(ui('morrow.host.layoutApplied', { v1: layoutItem.name }));
              }
            }}
          >
            {ui('morrow.host.apply')}
          </button>
          <button
            type="button"
            title={ui('morrow.host.rename')}
            aria-label={`${ui('morrow.host.rename')}：${layoutItem.name}`}
            onClick={() => {
              setRenamingId(layoutItem.id);
              setRenameText(layoutItem.name);
              setLayoutNotice('');
            }}
          >
            ✎
          </button>
          <button
            type="button"
            title={ui('morrow.host.delete')}
            aria-label={`${ui('morrow.host.delete')}：${layoutItem.name}`}
            onClick={() => {
              onDeleteSavedLayout(layoutItem.id);
              if (renamingId === layoutItem.id) setRenamingId(null);
            }}
          >
            ×
          </button>
        </div>
      </div>
    );
  };

  return (
    <div
      className="mo-pos-picker mo-layout-studio"
      data-testid="panel-position-picker"
      data-panel={panelId}
    >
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
        <span className="mo-pos-heading">
          <strong>{ui('morrow.host.layoutStudio')}</strong>
          <span className="mo-pos-lead">{ui('morrow.host.layoutStudioLead')}</span>
        </span>
        <span className="mo-pos-panel">
          <span className="mo-pos-panel-glyph" aria-hidden="true">{panelGlyph(selectedId)}</span>
          {panelLabel(selectedId)}
        </span>
        <span className={'mo-layout-mode-chip' + (canvasMode ? ' is-canvas' : '')}>
          {canvasMode ? ui('morrow.host.freeCanvas') : ui('morrow.host.dockWorkbench')}
        </span>
      </header>

      <div className="mo-layout-studio-body">
        <div className="mo-layout-map">
          <div className="mo-layout-modebar" role="group" aria-label={ui('morrow.host.layoutMode')}>
            <button
              type="button"
              className={'mo-layout-mode-btn' + (!canvasMode ? ' is-active' : '')}
              data-testid="layout-mode-dock"
              aria-pressed={!canvasMode}
              onClick={() => {
                if (canvasMode) onExitCanvas();
              }}
            >
              {ui('morrow.host.dockWorkbench')}
            </button>
            <button
              type="button"
              className={'mo-layout-mode-btn' + (canvasMode ? ' is-active' : '')}
              data-testid="layout-enter-canvas"
              aria-pressed={canvasMode}
              onClick={() => {
                if (!canvasMode) onEnterCanvas();
              }}
            >
              {ui('morrow.host.freeCanvas')}
            </button>
            {canvasMode ? (
              <>
                <button type="button" className="mo-layout-mini-btn" data-testid="layout-auto-tile" onClick={onAutoTile}>
                  {ui('morrow.host.autoTile')}
                </button>
                <button type="button" className="mo-layout-mini-btn" data-testid="layout-exit-canvas" onClick={onExitCanvas}>
                  {ui('morrow.host.backToDock')}
                </button>
              </>
            ) : null}
            <span className="mo-layout-mode-note">{ui('morrow.host.layoutModeHint')}</span>
          </div>

          {canvasMode ? (
            <div className="mo-layout-canvas-wrap">
              <div
                className="mo-layout-canvas"
                data-testid="layout-canvas"
                ref={stageRef}
                onDragOver={(event) => {
                  event.preventDefault();
                  event.dataTransfer.dropEffect = 'move';
                }}
                onDrop={dropOnCanvas}
              >
                {layout.floats.filter((window) => window.minimized !== true).length === 0 ? (
                  <div className="mo-layout-canvas-empty">
                    <span aria-hidden="true">❐</span>
                    <p>{ui('morrow.host.canvasEmpty')}</p>
                    <button
                      type="button"
                      className="mo-layout-save-btn"
                      data-testid="layout-add-selected"
                      onClick={() => onPlace(selectedId, 'float')}
                    >
                      {ui('morrow.host.addToCanvas')}：{panelLabel(selectedId)}
                    </button>
                  </div>
                ) : null}
                {layout.floats
                  .filter((window) => window.minimized !== true)
                  .map((window) => {
                    const maximized = window.maximized === true;
                    const left = maximized ? 1 : (window.x / viewportWidth) * 100;
                    const top = maximized ? 1 : (window.y / viewportHeight) * 100;
                    const width = maximized ? 98 : (window.width / viewportWidth) * 100;
                    const height = maximized ? 98 : (window.height / viewportHeight) * 100;
                    return (
                      <div
                        key={window.id}
                        className={
                          'mo-layout-canvas-window' +
                          (selectedId === window.id ? ' is-selected' : '') +
                          (window.locked === true ? ' is-locked' : '') +
                          (maximized ? ' is-maximized' : '')
                        }
                        data-testid="layout-canvas-window"
                        data-panel={window.id}
                        data-locked={window.locked === true ? 'true' : 'false'}
                        data-maximized={maximized ? 'true' : 'false'}
                        role="button"
                        tabIndex={0}
                        aria-label={`${panelLabel(window.id)}${window.locked === true ? ' ' + ui('morrow.host.locked') : ''}`}
                        aria-pressed={selectedId === window.id}
                        style={{
                          left: `${String(left)}%`,
                          top: `${String(top)}%`,
                          width: `${String(width)}%`,
                          height: `${String(height)}%`,
                          zIndex: 2 + Math.min(window.z, 8),
                        }}
                        onClick={() => setSelectedId(window.id)}
                        onKeyDown={(event) => {
                          if (event.key === 'Enter' || event.key === ' ') {
                            event.preventDefault();
                            setSelectedId(window.id);
                          }
                        }}
                        onPointerDown={(event) => beginCanvasDrag(event, window)}
                        onDoubleClick={() => {
                          if (window.locked === true) return;
                          setSelectedId(window.id);
                          onMaximizeFloat(window.id);
                        }}
                      >
                        <header className="mo-layout-canvas-window-head">
                          <span className="mo-layout-canvas-window-title">
                            <span aria-hidden="true">{panelGlyph(window.id)}</span>
                            {panelLabel(window.id)}
                          </span>
                          <span className="mo-layout-canvas-window-flags" aria-hidden="true">
                            {window.locked === true ? '🔒' : ''}
                            {maximized ? '▣' : ''}
                          </span>
                        </header>
                        <div className="mo-layout-canvas-window-body" aria-hidden="true">
                          <span />
                          <span />
                          <span />
                        </div>
                      </div>
                    );
                  })}
              </div>
              <div className="mo-layout-canvas-foot">
                <span>{ui('morrow.host.canvasDragHint')}</span>
                <span>{ui('morrow.host.snapHint')}</span>
              </div>
              {layout.floats.length > 0 ? (
                <div className="mo-layout-canvas-list" role="group" aria-label={ui('morrow.host.canvasWindows')}>
                  {layout.floats.map((window) => (
                    <button
                      key={window.id}
                      type="button"
                      className={
                        'mo-layout-canvas-item' +
                        (selectedId === window.id ? ' is-selected' : '') +
                        (window.minimized === true ? ' is-minimized' : '')
                      }
                      data-testid="layout-canvas-item"
                      data-panel={window.id}
                      aria-pressed={selectedId === window.id}
                      onClick={() => setSelectedId(window.id)}
                    >
                      <span aria-hidden="true">{panelGlyph(window.id)}</span>
                      <span className="mo-layout-canvas-item-name">{panelLabel(window.id)}</span>
                      <span className="mo-layout-canvas-item-state">
                        {window.minimized === true
                          ? ui('morrow.host.minimized')
                          : window.maximized === true
                            ? ui('morrow.host.maximized')
                            : ''}
                        {window.locked === true ? ' · ' + ui('morrow.host.locked') : ''}
                      </span>
                    </button>
                  ))}
                </div>
              ) : null}
              {closedPanels.length > 0 ? (
                <div className="mo-layout-canvas-palette">
                  <span className="mo-pos-section-label">{ui('morrow.host.addPanel')}</span>
                  <div className="mo-layout-canvas-palette-list">
                    {closedPanels.map((panel) => (
                      <button
                        key={panel.id}
                        type="button"
                        className="mo-layout-canvas-add"
                        data-testid="layout-add-panel"
                        data-panel={panel.id}
                        draggable
                        onDragStart={(event) => beginDrag(event, panel.id)}
                        onDragEnd={finishDrag}
                        onClick={() => {
                          setSelectedId(panel.id);
                          onPlace(panel.id, 'float');
                        }}
                      >
                        <span aria-hidden="true">{panel.glyph}</span>
                        {ui(panel.labelKey)}
                        <span aria-hidden="true">＋</span>
                      </button>
                    ))}
                  </div>
                </div>
              ) : null}
            </div>
          ) : (
            <div className="mo-layout-preview">
              <PanelPositionSkeleton
                placement={placement}
                floats={layout.floats}
                rightCount={layout.right.length}
                bottomCount={layout.bottom.length}
                showRight={layout.rightOpen && layout.right.length > 0}
                showBottom={layout.bottomOpen && layout.bottom.length > 0}
              />
              <div className="mo-layout-preview-foot">
                <span>{ui('morrow.host.dragPanel')}</span>
                <span>{ui('morrow.host.orderHint')}</span>
              </div>
            </div>
          )}

          {!canvasMode ? (
          <div className="mo-layout-zones">
            {ZONES.map((zone) => {
              const ids = dockIdsFor(zone.id);
              const isDock = zone.id === 'right' || zone.id === 'bottom';
              const zoneDropId = `zone:${zone.id}`;
              return (
                <section
                  key={zone.id}
                  className={
                    'mo-layout-zone mo-layout-zone-' + zone.id +
                    (dropTarget === zoneDropId ? ' is-drop-target' : '')
                  }
                  data-testid={'layout-zone-' + zone.id}
                  data-zone={zone.id}
                  onDragOver={(event) => {
                    event.preventDefault();
                    event.dataTransfer.dropEffect = 'move';
                    setDropTarget(zoneDropId);
                  }}
                  onDragLeave={(event) => {
                    if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                      setDropTarget((current) => (current === zoneDropId ? null : current));
                    }
                  }}
                  onDrop={(event) => dropOnZone(event, zone.id)}
                >
                  <header className="mo-layout-zone-head">
                    <strong>{ui(zone.labelKey)}</strong>
                    <span className="mo-layout-zone-count">{ids.length}</span>
                  </header>
                  <div className="mo-layout-chips">
                    {ids.length === 0 ? (
                      <span className="mo-layout-zone-empty">{ui(zone.emptyKey)}</span>
                    ) : (
                      ids.map((id, index) => {
                        const chipDropId = `chip:${zone.id}:${id}`;
                        return (
                          <button
                            key={id}
                            type="button"
                            draggable
                            className={
                              'mo-layout-chip' +
                              (selectedId === id ? ' is-selected' : '') +
                              (draggingId === id ? ' is-dragging' : '') +
                              (dropTarget === chipDropId ? ' is-drop-before' : '')
                            }
                            data-testid="layout-panel-chip"
                            data-panel={id}
                            data-zone={zone.id}
                            aria-pressed={selectedId === id}
                            title={ui('morrow.host.dragPanel')}
                            onClick={() => setSelectedId(id)}
                            onDragStart={(event) => beginDrag(event, id)}
                            onDragEnd={finishDrag}
                            onDragOver={(event) => {
                              if (isDock) {
                                event.preventDefault();
                                event.stopPropagation();
                                event.dataTransfer.dropEffect = 'move';
                                setDropTarget(chipDropId);
                              }
                            }}
                            onDrop={(event) => dropOnChip(event, zone.id, id)}
                          >
                            {isDock ? <span className="mo-layout-chip-index">{index + 1}</span> : null}
                            <span className="mo-layout-chip-glyph" aria-hidden="true">{panelGlyph(id)}</span>
                            <span className="mo-layout-chip-label">{panelLabel(id)}</span>
                            {zone.id === 'float' ? (
                              <span className="mo-layout-chip-tag" aria-hidden="true">↗</span>
                            ) : null}
                          </button>
                        );
                      })
                    )}
                  </div>
                </section>
              );
            })}
          </div>
          ) : null}
        </div>

        <aside className="mo-layout-inspector">
          <section className="mo-layout-inspector-section">
            <div className="mo-layout-inspector-head">
              <span className="mo-layout-inspector-glyph" aria-hidden="true">{panelGlyph(selectedId)}</span>
              <strong>{panelLabel(selectedId)}</strong>
              <span className="mo-layout-current">{placementLabel(placement)}</span>
            </div>
            {canvasMode ? (
              selectedFloat === null ? (
                <div className="mo-layout-canvas-selected-empty">
                  <button
                    type="button"
                    className="mo-layout-save-btn"
                    data-testid="layout-add-selected"
                    onClick={() => onPlace(selectedId, 'float')}
                  >
                    {ui('morrow.host.addToCanvas')}：{panelLabel(selectedId)}
                  </button>
                  <p className="mo-layout-hint">{ui('morrow.host.canvasClosedHint')}</p>
                </div>
              ) : (
                <div className="mo-layout-slot-section">
                  <span className="mo-pos-section-label">{ui('morrow.host.quickSlots')}</span>
                  <div className="mo-layout-slot-grid" role="group" aria-label={ui('morrow.host.quickSlots')}>
                    {FLOAT_SLOTS.map((slot) => (
                      <button
                        key={slot.id}
                        type="button"
                        className="mo-layout-slot-btn"
                        data-testid={'layout-slot-' + slot.id.replace('-half', '')}
                        onClick={() => onPlaceSlot(selectedId, slot.id)}
                      >
                        <span aria-hidden="true">{slot.glyph}</span>
                        {ui(slot.labelKey)}
                      </button>
                    ))}
                  </div>
                  <div className="mo-layout-window-controls" role="group" aria-label={ui('morrow.host.windowActions')}>
                    <button
                      type="button"
                      className="mo-layout-mini-btn"
                      data-testid="layout-close-window"
                      onClick={() => onPlace(selectedId, 'closed')}
                    >
                      {ui('morrow.host.closeWindow')}
                    </button>
                  </div>
                </div>
              )
            ) : (
              <div className="mo-pos-options" role="group" aria-label={ui('morrow.host.panelPosition')}>
                {PLACEMENTS.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    className={'mo-pos-option' + (placement === item.id ? ' is-active' : '')}
                    data-testid={'panel-place-' + item.id}
                    data-placement={item.id}
                    aria-pressed={placement === item.id}
                    onClick={() => onPlace(selectedId, item.id)}
                  >
                    {ui(item.labelKey)}
                  </button>
                ))}
              </div>
            )}

            {dockOrder !== null && dockOrder.length > 1 ? (
              <div className="mo-layout-order">
                <span className="mo-pos-section-label">
                  {ui('morrow.host.dockOrder')}：{String(dockIndex + 1)} / {String(dockOrder.length)}
                </span>
                <div className="mo-layout-order-actions">
                  <button
                    type="button"
                    data-testid="layout-order-up"
                    disabled={dockIndex <= 0}
                    onClick={() => moveInDock(-1)}
                  >
                    ↑ {ui('morrow.host.moveEarlier')}
                  </button>
                  <button
                    type="button"
                    data-testid="layout-order-down"
                    disabled={dockIndex < 0 || dockIndex >= dockOrder.length - 1}
                    onClick={() => moveInDock(1)}
                  >
                    ↓ {ui('morrow.host.moveLater')}
                  </button>
                </div>
              </div>
            ) : null}

            </section>

          {!canvasMode ? (
          <section className="mo-layout-inspector-section">
            <span className="mo-pos-section-label">{ui('morrow.host.dockSizes')}</span>
            <div className="mo-layout-sizes">
              {sizeRows.map((row) => (
                <label className="mo-layout-size-row" key={row.key}>
                  <span>{ui(row.labelKey)}</span>
                  <input
                    type="range"
                    data-testid={'layout-size-' + row.key}
                    min={row.min}
                    max={row.max}
                    step={1}
                    value={layout.sizes[row.key]}
                    aria-label={ui(row.labelKey)}
                    onChange={(event) => onSizes({ [row.key]: Number(event.target.value) })}
                  />
                  <output>{layout.sizes[row.key]} px</output>
                </label>
              ))}
            </div>
          </section>
          ) : null}

          <section className="mo-layout-inspector-section">
            <div className="mo-layout-inspector-row">
              <span className="mo-pos-section-label">{ui('morrow.host.myLayouts')}</span>
              <button
                type="button"
                className="mo-layout-mini-btn"
                data-testid="layout-reset-default"
                onClick={() => onApplyPreset('general')}
              >
                {ui('morrow.host.resetDefault')}
              </button>
            </div>
            <div className="mo-layout-save-row">
              <input
                className="mo-layout-name-input"
                data-testid="layout-name-input"
                value={layoutName}
                placeholder={ui('morrow.host.layoutNamePlaceholder')}
                aria-label={ui('morrow.host.layoutName')}
                maxLength={80}
                onChange={(event) => {
                  setLayoutName(event.target.value);
                  setLayoutNotice('');
                }}
                onKeyDown={(event) => {
                  if (event.key === 'Enter') {
                    event.preventDefault();
                    saveDraftLayout();
                  }
                }}
              />
              <button
                type="button"
                className="mo-layout-save-btn"
                data-testid="layout-save"
                onClick={saveDraftLayout}
              >
                {ui('morrow.host.saveLayout')}
              </button>
            </div>
            {layoutNotice === '' ? null : (
              <p className="mo-layout-notice" role="status">{layoutNotice}</p>
            )}
            {layout.savedLayouts.length === 0 ? (
              <p className="mo-layout-hint">{ui('morrow.host.noSavedLayouts')}</p>
            ) : (
              <div className="mo-saved-layout-list">
                {layout.savedLayouts.map(renderSavedLayout)}
              </div>
            )}
          </section>

          <section className="mo-layout-inspector-section mo-layout-preset-section">
            <span className="mo-pos-section-label">{ui('morrow.host.commonLayouts')}</span>
            <div className="mo-pos-preset-grid" role="group" aria-label={ui('morrow.host.commonLayouts')}>
              {HOST_PRESET_ORDER.map((id) => {
                const presetLayout = layout.preset === id;
                return (
                  <button
                    key={id}
                    type="button"
                    className={'mo-pos-preset' + (presetLayout ? ' is-active' : '')}
                    data-testid={'panel-layout-' + id}
                    aria-pressed={presetLayout}
                    onClick={() => onApplyPreset(id)}
                  >
                    <PanelPositionSkeleton
                      placement={
                        id === 'coding' ? 'bottom' : id === 'focus' ? 'closed' : 'right'
                      }
                      preset={id}
                      label={ui(HOST_PRESET_LABEL_KEYS[id])}
                    />
                    <span>{ui(HOST_PRESET_LABEL_KEYS[id])}</span>
                  </button>
                );
              })}
            </div>
          </section>

          <section className="mo-layout-inspector-section mo-layout-advanced-section">
            <button
              type="button"
              className="mo-layout-advanced-toggle"
              data-testid="layout-advanced-toggle"
              aria-expanded={advancedOpen}
              onClick={() => setAdvancedOpen((value) => !value)}
            >
              <span>{ui('morrow.host.advanced')}</span>
              <span aria-hidden="true">{advancedOpen ? '▾' : '▸'}</span>
            </button>
            {advancedOpen ? (
              <div className="mo-layout-advanced-panel" data-testid="layout-advanced-panel">
                {placement === 'float' && selectedFloat !== null ? (
                  <div className="mo-layout-float-editor" data-testid="layout-float-editor">
                    <div className="mo-layout-inspector-row">
                      <span className="mo-pos-section-label">{ui('morrow.host.floatingGeometry')}</span>
                      <button type="button" className="mo-layout-mini-btn" onClick={centerFloat}>
                        {ui('morrow.host.centerFloat')}
                      </button>
                    </div>
                    <div className="mo-layout-window-controls" role="group" aria-label={ui('morrow.host.windowActions')}>
                      {selectedFloat.minimized === true ? (
                        <button
                          type="button"
                          className="mo-layout-mini-btn"
                          data-testid="layout-float-restore"
                          onClick={() => onRestoreFloat(selectedId)}
                        >
                          {ui('morrow.host.restoreWindow')}
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="mo-layout-mini-btn"
                          data-testid="layout-float-minimize"
                          onClick={() => onMinimizeFloat(selectedId)}
                        >
                          {ui('morrow.host.minimize')}
                        </button>
                      )}
                      <button
                        type="button"
                        className="mo-layout-mini-btn"
                        data-testid="layout-float-maximize"
                        aria-pressed={selectedFloat.maximized === true}
                        onClick={() => onMaximizeFloat(selectedId)}
                      >
                        {selectedFloat.maximized === true ? ui('morrow.host.restoreWindow') : ui('morrow.host.maximize')}
                      </button>
                      <button
                        type="button"
                        className={'mo-layout-mini-btn' + (selectedFloat.locked === true ? ' is-active' : '')}
                        data-testid="layout-float-lock"
                        aria-pressed={selectedFloat.locked === true}
                        onClick={() => onLockFloat(selectedId)}
                      >
                        {selectedFloat.locked === true ? ui('morrow.host.unlock') : ui('morrow.host.lock')}
                      </button>
                      <button
                        type="button"
                        className="mo-layout-mini-btn"
                        data-testid="layout-float-front"
                        onClick={() => onFloatToFront(selectedId)}
                      >
                        {ui('morrow.host.bringFront')}
                      </button>
                      <button
                        type="button"
                        className="mo-layout-mini-btn"
                        data-testid="layout-float-back"
                        onClick={() => onFloatToBack(selectedId)}
                      >
                        {ui('morrow.host.sendBack')}
                      </button>
                    </div>
                    <div className="mo-layout-geometry-grid">
                      {(
                        [
                          { key: 'x', field: 'x', label: ui('morrow.host.floatX') },
                          { key: 'y', field: 'y', label: ui('morrow.host.floatY') },
                          { key: 'w', field: 'width', label: ui('morrow.host.floatW') },
                          { key: 'h', field: 'height', label: ui('morrow.host.floatH') },
                        ] as const
                      ).map((field) => {
                        const value = selectedFloat[field.field];
                        return (
                          <label className="mo-layout-geometry-field" key={field.key}>
                            <span>{field.label}</span>
                            <input
                              type="number"
                              data-testid={'layout-float-' + field.key}
                              value={value}
                              disabled={selectedFloat.locked === true}
                              onChange={(event) => {
                                const next = Number(event.target.value);
                                if (!Number.isFinite(next)) return;
                                adjustFloat({ [field.field]: next });
                              }}
                            />
                          </label>
                        );
                      })}
                    </div>
                    <p className="mo-layout-hint">
                      {selectedFloat.locked === true ? ui('morrow.host.windowLockedHint') : ui('morrow.host.floatHint')}
                    </p>
                  </div>
                ) : null}

                <div className="mo-layout-snap-section">
                  <span className="mo-pos-section-label">{ui('morrow.host.snapSettings')}</span>
                  <label className="mo-layout-snap-row">
                    <input
                      type="checkbox"
                      data-testid="layout-snap-edges"
                      checked={layout.snapEdges}
                      onChange={(event) => onSetSnap(layout.gridSize, event.target.checked)}
                    />
                    <span>{ui('morrow.host.snapEdges')}</span>
                  </label>
                  <label className="mo-layout-snap-row">
                    <span>{ui('morrow.host.snapGrid')}</span>
                    <input
                      type="number"
                      data-testid="layout-grid-size"
                      min={0}
                      max={HOST_GRID_MAX}
                      step={1}
                      value={layout.gridSize}
                      aria-label={ui('morrow.host.snapGrid')}
                      onChange={(event) => {
                        const next = Number(event.target.value);
                        if (!Number.isFinite(next)) return;
                        onSetSnap(Math.min(HOST_GRID_MAX, Math.max(0, Math.round(next))), layout.snapEdges);
                      }}
                    />
                    <span className="mo-layout-hint">{ui('morrow.host.snapGridUnit')}</span>
                  </label>
                  <p className="mo-layout-hint">{ui('morrow.host.snapHint')}</p>
                </div>

                <div className="mo-layout-advanced-transfer">
                  <span className="mo-layout-library-actions">
                    <button
                      type="button"
                      className="mo-layout-mini-btn"
                      data-testid="layout-export-toggle"
                      onClick={exportAndCopy}
                    >
                      {exportCopied ? ui('morrow.host.copied') : ui('morrow.host.exportLayout')}
                    </button>
                    <button
                      type="button"
                      className="mo-layout-mini-btn"
                      data-testid="layout-import-toggle"
                      onClick={() => {
                        setImportOpen((value) => !value);
                        setExportOpen(false);
                        setLayoutNotice('');
                      }}
                    >
                      {ui('morrow.host.importLayout')}
                    </button>
                  </span>
                  {exportOpen ? (
                    <div className="mo-layout-transfer">
                      <textarea
                        readOnly
                        className="mo-layout-transfer-text"
                        data-testid="layout-export-text"
                        value={exportLayoutJson()}
                        aria-label={ui('morrow.host.exportLayout')}
                        onFocus={(event) => event.currentTarget.select()}
                      />
                      <span className="mo-layout-hint">{ui('morrow.host.layoutExportHint')}</span>
                    </div>
                  ) : null}
                  {importOpen ? (
                    <div className="mo-layout-transfer">
                      <textarea
                        className="mo-layout-transfer-text"
                        data-testid="layout-import-text"
                        value={importText}
                        placeholder={ui('morrow.host.importPlaceholder')}
                        aria-label={ui('morrow.host.importLayout')}
                        onChange={(event) => {
                          setImportText(event.target.value);
                          setLayoutNotice('');
                        }}
                      />
                      <div className="mo-layout-transfer-actions">
                        <button type="button" className="mo-layout-save-btn" data-testid="layout-import-submit" onClick={doImport}>
                          {ui('morrow.host.doImport')}
                        </button>
                        <button
                          type="button"
                          className="mo-layout-mini-btn"
                          onClick={() => {
                            setImportOpen(false);
                            setImportText('');
                            setLayoutNotice('');
                          }}
                        >
                          {ui('morrow.host.cancel')}
                        </button>
                      </div>
                    </div>
                  ) : null}
                </div>
              </div>
            ) : null}
          </section>
        </aside>
      </div>

      <div className="mo-layout-preview-strip" aria-hidden="true">
        <span>{ui('morrow.host.right')} {String(layout.right.length)}</span>
        <span>{ui('morrow.host.bottom')} {String(layout.bottom.length)}</span>
        <span>{ui('morrow.host.zoneFloat')} {String(layout.floats.length)}</span>
        <span>{ui('morrow.host.zoneClosed')} {String(closedPanels.length)}</span>
      </div>
    </div>
  );
}