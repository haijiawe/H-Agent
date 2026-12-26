// The public `window.workspaceHost` facade. It is a pure dependency-injected
// factory plus a thin hook that owns its lifetime, so scripted layout commands
// and the visual UI both call the same state transitions while the shell keeps
// ownership of the layout ref and mobile-panel state.
import { useEffect, useMemo } from 'react';
import type { Dispatch, SetStateAction } from 'react';
import {
  HOST_PANELS,
  applyHostPreset,
  applyHostSavedLayout,
  autoTileHostFloats,
  captureHostLayoutSnapshot,
  closeHostPanel,
  defaultHostLayout,
  deleteHostSavedLayout,
  enterHostCanvasMode,
  exitHostCanvasMode,
  exportHostLayout,
  floatHostPanel,
  focusHostFloat,
  importHostLayout,
  minimizeHostFloat,
  moveHostFloat,
  moveHostFloatSnapped,
  moveHostPanel,
  openHostPanel,
  placeHostFloatInSlot,
  renameHostSavedLayout,
  resizeHostFloatSnapped,
  restoreHostFloat,
  saveHostSavedLayout,
  sendHostFloatToBack,
  setHostPanelPlacement,
  setHostSizes,
  setHostSnapSettings,
  toggleHostFloatLocked,
  toggleHostFloatMaximized,
  type HostLayoutState,
  type HostPanelId,
  type HostViewport,
  type WorkspaceHostApi,
} from './morrowHostLayout';

export interface WorkspaceHostApiInputs {
  layoutRef: { current: HostLayoutState };
  commitLayout: (update: (current: HostLayoutState) => HostLayoutState) => void;
  viewportRef: { current: HostViewport };
  compact: boolean;
  setMobilePanel: Dispatch<SetStateAction<HostPanelId | null>>;
}

/** Build the public workspace API from the shell's current state refs. */
export function createWorkspaceHostApi({
  layoutRef,
  commitLayout,
  viewportRef,
  compact,
  setMobilePanel,
}: WorkspaceHostApiInputs): WorkspaceHostApi {
  return {
    getState: () => ({
      ...layoutRef.current,
      right: [...layoutRef.current.right],
      bottom: [...layoutRef.current.bottom],
      sizes: { ...layoutRef.current.sizes },
      floats: layoutRef.current.floats.map((window) => ({ ...window })),
      savedLayouts: layoutRef.current.savedLayouts.map((layoutItem) => ({
        ...layoutItem,
        snapshot: captureHostLayoutSnapshot(layoutItem.snapshot),
      })),
    }),
    panels: () => HOST_PANELS,
    applyPreset: (preset) => commitLayout((current) => applyHostPreset(current, preset)),
    openPanel: (id, dock) => {
      commitLayout((current) => {
        const opened = current.right.includes(id) || current.bottom.includes(id)
          ? current
          : openHostPanel(current, id, viewportRef.current);
        return dock === undefined ? opened : moveHostPanel(opened, id, dock);
      });
      // 命令面和 UI 菜单面走同一条打开路径：窄屏下也要把 sheet 拉起来，
      // 否则脚本能改布局状态，用户却看不到面板。
      if (compact) setMobilePanel(id);
    },
    closePanel: (id) => {
      commitLayout((current) => closeHostPanel(current, id));
      setMobilePanel((current) => (current === id ? null : current));
    },
    movePanel: (id, dock, before) => commitLayout((current) => moveHostPanel(current, id, dock, before)),
    floatPanel: (id, rect) =>
      commitLayout((current) => floatHostPanel(current, id, rect, viewportRef.current)),
    setPanelPlacement: (id, placement) =>
      commitLayout((current) => setHostPanelPlacement(current, id, placement, viewportRef.current)),
    setSizes: (sizes) => commitLayout((current) => setHostSizes(current, sizes)),
    moveFloat: (id, rect) =>
      commitLayout((current) => moveHostFloat(current, id, rect, viewportRef.current)),
    resizeFloat: (id, size) =>
      commitLayout((current) => moveHostFloat(current, id, size, viewportRef.current)),
    moveFloatSnapped: (id, rect) =>
      commitLayout((current) => moveHostFloatSnapped(current, id, rect, viewportRef.current)),
    resizeFloatSnapped: (id, size) =>
      commitLayout((current) => resizeHostFloatSnapped(current, id, size, viewportRef.current)),
    focusFloat: (id) => commitLayout((current) => focusHostFloat(current, id)),
    enterCanvas: () => commitLayout((current) => enterHostCanvasMode(current, viewportRef.current)),
    exitCanvas: () => commitLayout((current) => exitHostCanvasMode(current)),
    autoTile: () => commitLayout((current) => autoTileHostFloats(current, viewportRef.current)),
    minimizeFloat: (id) => commitLayout((current) => minimizeHostFloat(current, id)),
    restoreFloat: (id) =>
      commitLayout((current) => restoreHostFloat(focusHostFloat(current, id), id)),
    toggleFloatMaximized: (id) =>
      commitLayout((current) => toggleHostFloatMaximized(current, id)),
    toggleFloatLocked: (id) => commitLayout((current) => toggleHostFloatLocked(current, id)),
    placeFloatSlot: (id, slot) =>
      commitLayout((current) => placeHostFloatInSlot(current, id, slot, viewportRef.current)),
    sendFloatToBack: (id) => commitLayout((current) => sendHostFloatToBack(current, id)),
    setSnap: (gridSize, snapEdges) =>
      commitLayout((current) => setHostSnapSettings(current, { gridSize, snapEdges })),
    saveLayout: (name) => {
      const trimmed = name.trim().slice(0, 80);
      if (trimmed === '') return '';
      commitLayout((current) => saveHostSavedLayout(current, name));
      return layoutRef.current.savedLayouts.find((layoutItem) => layoutItem.name === trimmed)?.id ?? '';
    },
    applySavedLayout: (id) => {
      const current = layoutRef.current;
      const next = applyHostSavedLayout(current, id);
      if (next === current) return false;
      commitLayout(() => next);
      return true;
    },
    renameSavedLayout: (id, name) => {
      const current = layoutRef.current;
      const next = renameHostSavedLayout(current, id, name);
      if (next === current) return false;
      commitLayout(() => next);
      return true;
    },
    deleteSavedLayout: (id) => {
      const current = layoutRef.current;
      const next = deleteHostSavedLayout(current, id);
      if (next === current) return false;
      commitLayout(() => next);
      return true;
    },
    exportLayout: () => exportHostLayout(layoutRef.current),
    importLayout: (raw) => {
      const current = layoutRef.current;
      const next = importHostLayout(current, raw);
      if (next === null) return false;
      commitLayout(() => next);
      return true;
    },
    reset: () => commitLayout((current) => ({
      ...defaultHostLayout(),
      sizes: current.sizes,
      savedLayouts: current.savedLayouts,
    })),
  };
}

/** Expose the facade on `window.workspaceHost` for the lifetime of the shell. */
export function useWorkspaceHostApi({
  layoutRef,
  commitLayout,
  viewportRef,
  compact,
  setMobilePanel,
}: WorkspaceHostApiInputs): WorkspaceHostApi {
  const hostApi = useMemo<WorkspaceHostApi>(
    () => createWorkspaceHostApi({ layoutRef, commitLayout, viewportRef, compact, setMobilePanel }),
    [layoutRef, commitLayout, viewportRef, compact, setMobilePanel],
  );
  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const target = window as Window & { workspaceHost?: WorkspaceHostApi };
    target.workspaceHost = hostApi;
    return () => {
      if (target.workspaceHost === hostApi) delete target.workspaceHost;
    };
  }, [hostApi]);
  return hostApi;
}