// Pointer and keyboard resize interactions for dock separators and floating
// windows. These own the transient resize hint and document-level listeners;
// the resulting sizes still go through the shell's `commitLayout`, so there is
// one state transition path for UI gestures and scripted commands.
import { useCallback, useState } from 'react';
import type {
  KeyboardEvent as ReactKeyboardEvent,
  PointerEvent as ReactPointerEvent,
} from 'react';
import {
  HOST_DEFAULT_SIZES,
  HOST_FLOAT_LIMITS,
  HOST_SIZE_LIMITS,
  clampHostSize,
  floatWindowOf,
  focusHostFloat,
  moveHostFloatSnapped,
  resizeHostFloatSnapped,
  setHostSizes,
  type HostDock,
  type HostLayoutState,
  type HostPanelId,
} from './morrowHostLayout';
import { readViewport } from './hostEnvironment';

export interface ResizeHint {
  dock: HostDock | 'left';
  size: number;
  x: number;
  y: number;
}

type CommitLayout = (update: (current: HostLayoutState) => HostLayoutState) => void;

export function useHostDockResize(
  layout: HostLayoutState,
  commitLayout: CommitLayout,
  bodyRef: { current: HTMLDivElement | null },
): {
  resizeHint: ResizeHint | null;
  beginResize: (dock: HostDock | 'left', event: ReactPointerEvent<HTMLDivElement>) => void;
  resizeKey: (dock: HostDock | 'left', event: ReactKeyboardEvent<HTMLDivElement>) => void;
  resetSize: (dock: HostDock | 'left') => void;
} {
  const [resizeHint, setResizeHint] = useState<ResizeHint | null>(null);

  const beginResize = useCallback(
    (dock: HostDock | 'left', event: ReactPointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) return;
      event.preventDefault();
      const body = bodyRef.current;
      if (body === null) return;
      const rect = body.getBoundingClientRect();
      const startX = event.clientX;
      const startY = event.clientY;
      const base = layout.sizes;
      const note = (size: number, move: PointerEvent): void => {
        setResizeHint({ dock, size, x: move.clientX, y: move.clientY });
      };
      const onMove = (move: PointerEvent): void => {
        if (dock === 'left') {
          const next = clampHostSize(
            base.left + (move.clientX - startX),
            HOST_SIZE_LIMITS.left.min,
            HOST_SIZE_LIMITS.left.max,
          );
          if (next > window.innerWidth - 320) return;
          commitLayout((current) => setHostSizes(current, { left: next }));
          note(next, move);
        } else if (dock === 'right') {
          const next = clampHostSize(
            base.right - (move.clientX - startX),
            HOST_SIZE_LIMITS.right.min,
            Math.min(HOST_SIZE_LIMITS.right.max, Math.max(HOST_SIZE_LIMITS.right.min, rect.width - 360)),
          );
          commitLayout((current) => setHostSizes(current, { right: next }));
          note(next, move);
        } else {
          const next = clampHostSize(
            base.bottom - (move.clientY - startY),
            HOST_SIZE_LIMITS.bottom.min,
            HOST_SIZE_LIMITS.bottom.max,
          );
          commitLayout((current) => setHostSizes(current, { bottom: next }));
          note(next, move);
        }
      };
      const finish = (): void => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', finish);
        window.removeEventListener('pointercancel', finish);
        document.body.classList.remove('mo-host-resizing', 'mo-host-resizing-col', 'mo-host-resizing-row');
        setResizeHint(null);
      };
      const resizingClass = dock === 'bottom' ? 'mo-host-resizing-row' : 'mo-host-resizing-col';
      document.body.classList.add('mo-host-resizing', resizingClass);
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', finish);
      window.addEventListener('pointercancel', finish);
    },
    [layout.sizes, commitLayout, bodyRef],
  );

  const sizeLimitFor = useCallback((dock: HostDock | 'left'): { min: number; max: number } => {
    if (dock === 'right') {
      const measured = bodyRef.current?.getBoundingClientRect().width ?? 0;
      const bodyWidth = measured > 0 ? measured : window.innerWidth;
      return {
        min: HOST_SIZE_LIMITS.right.min,
        max: Math.min(
          HOST_SIZE_LIMITS.right.max,
          Math.max(HOST_SIZE_LIMITS.right.min, bodyWidth - 360),
        ),
      };
    }
    return HOST_SIZE_LIMITS[dock];
  }, [bodyRef]);

  const resizeBy = useCallback(
    (dock: HostDock | 'left', delta: number): void => {
      const limit = sizeLimitFor(dock);
      commitLayout((current) =>
        setHostSizes(current, {
          [dock]: clampHostSize(current.sizes[dock] + delta, limit.min, limit.max),
        }),
      );
    },
    [commitLayout, sizeLimitFor],
  );

  const resetSize = useCallback(
    (dock: HostDock | 'left'): void => {
      const limit = sizeLimitFor(dock);
      commitLayout((current) =>
        setHostSizes(current, {
          [dock]: clampHostSize(HOST_DEFAULT_SIZES[dock], limit.min, limit.max),
        }),
      );
    },
    [commitLayout, sizeLimitFor],
  );

  const resizeKey = useCallback(
    (dock: HostDock | 'left', event: ReactKeyboardEvent<HTMLDivElement>): void => {
      const step = event.shiftKey ? 64 : 16;
      let delta = 0;
      if (dock === 'bottom') {
        if (event.key === 'ArrowUp') delta = step;
        else if (event.key === 'ArrowDown') delta = -step;
      } else if (dock === 'right') {
        if (event.key === 'ArrowLeft') delta = step;
        else if (event.key === 'ArrowRight') delta = -step;
      } else {
        if (event.key === 'ArrowRight') delta = step;
        else if (event.key === 'ArrowLeft') delta = -step;
      }
      if (delta === 0) return;
      event.preventDefault();
      resizeBy(dock, delta);
    },
    [resizeBy],
  );

  return { resizeHint, beginResize, resizeKey, resetSize };
}

export function useHostFloatInteractions(
  layoutRef: { current: HostLayoutState },
  commitLayout: CommitLayout,
): {
  beginFloatDrag: (event: ReactPointerEvent<HTMLElement>, id: HostPanelId) => void;
  beginFloatResize: (
    event: ReactPointerEvent<HTMLElement>,
    id: HostPanelId,
    direction: 'n' | 's' | 'e' | 'w' | 'ne' | 'nw' | 'se' | 'sw',
  ) => void;
} {
  const beginFloatDrag = useCallback(
    (event: ReactPointerEvent<HTMLElement>, id: HostPanelId): void => {
      if (event.button !== 0) return;
      const target = event.target as HTMLElement | null;
      if (target !== null && target.closest('button, input, textarea, select, a') !== null) return;
      const windowState = floatWindowOf(layoutRef.current, id);
      if (windowState === null || windowState.locked === true || windowState.maximized === true) return;
      event.preventDefault();
      commitLayout((current) => focusHostFloat(current, id));
      const startX = event.clientX;
      const startY = event.clientY;
      const base = {
        x: windowState.x,
        y: windowState.y,
        width: windowState.width,
        height: windowState.height,
      };
      const viewportSize = readViewport();
      document.body.classList.add('mo-host-dragging-float');
      const onMove = (move: PointerEvent): void => {
        commitLayout((current) =>
          moveHostFloatSnapped(
            current,
            id,
            {
              x: base.x + (move.clientX - startX),
              y: base.y + (move.clientY - startY),
            },
            viewportSize,
          ),
        );
      };
      const finish = (): void => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', finish);
        window.removeEventListener('pointercancel', finish);
        document.body.classList.remove('mo-host-dragging-float');
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', finish);
      window.addEventListener('pointercancel', finish);
    },
    [commitLayout, layoutRef],
  );

  const beginFloatResize = useCallback(
    (
      event: ReactPointerEvent<HTMLElement>,
      id: HostPanelId,
      direction: 'n' | 's' | 'e' | 'w' | 'ne' | 'nw' | 'se' | 'sw',
    ): void => {
      if (event.button !== 0) return;
      event.preventDefault();
      event.stopPropagation();
      const windowState = floatWindowOf(layoutRef.current, id);
      if (windowState === null || windowState.locked === true || windowState.maximized === true) return;
      commitLayout((current) => focusHostFloat(current, id));
      const startX = event.clientX;
      const startY = event.clientY;
      const base = { ...windowState };
      const viewportSize = readViewport();
      const minWidth = Math.min(
        HOST_FLOAT_LIMITS.minWidth,
        Math.max(220, viewportSize.width - 16),
      );
      const minHeight = Math.min(
        HOST_FLOAT_LIMITS.minHeight,
        Math.max(160, viewportSize.height - 16),
      );
      document.body.classList.add('mo-host-resizing-float');
      const onMove = (move: PointerEvent): void => {
        const dx = move.clientX - startX;
        const dy = move.clientY - startY;
        let { x, y, width, height } = base;
        if (direction.includes('e')) width = Math.max(minWidth, base.width + dx);
        if (direction.includes('w')) {
          width = Math.max(minWidth, base.width - dx);
          x = base.x + base.width - width;
        }
        if (direction.includes('s')) height = Math.max(minHeight, base.height + dy);
        if (direction.includes('n')) {
          height = Math.max(minHeight, base.height - dy);
          y = base.y + base.height - height;
        }
        commitLayout((current) =>
          resizeHostFloatSnapped(current, id, { x, y, width, height }, viewportSize),
        );
      };
      const finish = (): void => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', finish);
        window.removeEventListener('pointercancel', finish);
        document.body.classList.remove('mo-host-resizing-float');
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', finish);
      window.addEventListener('pointercancel', finish);
    },
    [commitLayout, layoutRef],
  );

  return { beginFloatDrag, beginFloatResize };
}