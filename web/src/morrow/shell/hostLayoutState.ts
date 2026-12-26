// State ownership for the host layout: initial load, synchronous commit ref,
// localStorage persistence and the one-time Coding preset handoff. The shell
// only renders `layout` and calls `commitLayout`; no component below it writes
// storage directly.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { MorrowShellModel } from '../shared/types';
import { readBrowserUrl } from '../../state/workspace/browser';
import {
  applyHostPreset,
  saveHostLayout,
  type HostLayoutState,
} from './morrowHostLayout';
import { browserStorage, initialHostLayout } from './hostEnvironment';

export interface HostLayoutController {
  layout: HostLayoutState;
  layoutRef: { current: HostLayoutState };
  commitLayout: (update: (current: HostLayoutState) => HostLayoutState) => void;
}

export function useHostLayoutState(
  model: Pick<MorrowShellModel, 'workbench' | 'activeSessionId'> & MorrowShellModel,
): HostLayoutController {
  const storage = useMemo(browserStorage, []);
  const [layout, setLayoutState] = useState<HostLayoutState>(() =>
    initialHostLayout(storage, model),
  );
  // 布局命令可能在同一帧里连续发出（页面脚本、拖拽、菜单都算）。用 ref 先记下
  // 计算后的状态，getState 才不会读到上一帧；React 的 setState 仍然只用于渲染。
  const layoutRef = useRef(layout);
  const commitLayout = useCallback((update: (current: HostLayoutState) => HostLayoutState) => {
    const next = update(layoutRef.current);
    layoutRef.current = next;
    setLayoutState(next);
  }, []);

  // The host first paints the demo model while the live session detail is in
  // flight. When that detail says the session started in Coding, open the
  // coding view once — but only if the reader has not already arranged a
  // layout of their own.
  const appliedWorkbench = useRef<string | null>(null);
  useEffect(() => {
    const pack = model.workbench ?? '';
    if (pack === '' || appliedWorkbench.current === pack) return;
    appliedWorkbench.current = pack;
    const current = layoutRef.current;
    if (current.preset !== 'general') return;
    if (pack === 'coding') {
      const wantsPreview =
        model.activeSessionId !== null && readBrowserUrl(model.activeSessionId) !== null;
      commitLayout((state) => {
        const next = applyHostPreset(state, 'coding');
        return wantsPreview ? { ...next, activeRight: 'preview' } : next;
      });
    }
  }, [model.workbench, model.activeSessionId, commitLayout]);

  useEffect(() => {
    saveHostLayout(storage, layout);
  }, [layout, storage]);

  return { layout, layoutRef, commitLayout };
}