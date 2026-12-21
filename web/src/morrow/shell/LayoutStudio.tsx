// 布局工作台：把「面板位置」从四个固定按钮升级为可自定义的自由布局面板。
//
// 左列是完整工作区的面板分布（右栏 / 底栏 / 浮动窗 / 未打开），可拖放、可点选；
// 右列是当前面板的位置与浮动窗几何、三栏尺寸、我的布局（保存/应用/重命名/删除/
// 导入导出）以及内置预设。这里只发命令，不直接改存储；所有状态变化都回到
// morrowHostLayout 的纯函数，由 MorrowHostShell 统一提交并持久化。
import { useEffect, useMemo, useState } from 'react';
import type { DragEvent as ReactDragEvent, JSX } from 'react';
import { t as ui } from '../../i18n';
import { PanelPositionSkeleton } from './PanelPositionSkeleton';
import {
  HOST_PANELS,
  HOST_PRESET_LABEL_KEYS,
  HOST_PRESET_ORDER,
  HOST_SIZE_LIMITS,
  clampHostFloatRect,
  floatWindowOf,
  placementOfPanel,
  type HostDock,
  type HostFloatRect,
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
  if (snapshot.floats.length > 0) return 'float';
  if (snapshot.bottomOpen && snapshot.bottom.length > 0) return 'bottom';
  if (snapshot.rightOpen && snapshot.right.length > 0) return 'right';
  return 'closed';
}

export interface LayoutStudioProps {
  panelId: HostPanelId;
  layout: HostLayoutState;
  viewport: HostViewport | null;
  onPlace: (id: HostPanelId, placement: HostPlacement) => void;
  onMovePanel: (id: HostPanelId, dock: HostDock, before?: HostPanelId | null) => void;
  onFloatRect: (id: HostPanelId, rect: Partial<HostFloatRect>) => void;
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
    const viewportWidth = viewport?.width ?? window.innerWidth;
    const viewportHeight = viewport?.height ?? window.innerHeight;
    onFloatRect(selectedId, clampHostFloatRect({
      ...selectedFloat,
      x: Math.max(0, (viewportWidth - width) / 2),
      y: Math.max(0, (viewportHeight - height) / 2),
    }, { width: viewportWidth, height: viewportHeight }));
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
            showRight={snapshot.rightOpen && snapshot.right.length > 0}
            showBottom={snapshot.bottomOpen && snapshot.bottom.length > 0}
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
      </header>

      <div className="mo-layout-studio-body">
        <div className="mo-layout-map">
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
        </div>

        <aside className="mo-layout-inspector">
          <section className="mo-layout-inspector-section">
            <div className="mo-layout-inspector-head">
              <span className="mo-layout-inspector-glyph" aria-hidden="true">{panelGlyph(selectedId)}</span>
              <strong>{panelLabel(selectedId)}</strong>
              <span className="mo-layout-current">{placementLabel(placement)}</span>
            </div>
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

            {placement === 'float' && selectedFloat !== null ? (
              <div className="mo-layout-float-editor" data-testid="layout-float-editor">
                <div className="mo-layout-inspector-row">
                  <span className="mo-pos-section-label">{ui('morrow.host.floatingGeometry')}</span>
                  <button type="button" className="mo-layout-mini-btn" onClick={centerFloat}>
                    {ui('morrow.host.centerFloat')}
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
                <p className="mo-layout-hint">{ui('morrow.host.floatHint')}</p>
              </div>
            ) : null}
          </section>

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

          <section className="mo-layout-inspector-section">
            <div className="mo-layout-inspector-row">
              <span className="mo-pos-section-label">{ui('morrow.host.myLayouts')}</span>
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