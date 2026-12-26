// Viewport and responsive-mode state for the host shell. Both values are
// browser-owned inputs, so they live together behind one hook and the resize
// listener writes through the same ref the layout commands read.
import { useEffect, useRef, useState } from 'react';
import type { HostViewport } from './morrowHostLayout';
import { MOBILE_QUERY, readCompact, readViewport } from './hostEnvironment';

export interface HostViewportState {
  compact: boolean;
  viewport: HostViewport;
  viewportRef: { current: HostViewport };
}

export function useHostViewportState(): HostViewportState {
  const [compact, setCompact] = useState(readCompact);
  const [viewport, setViewport] = useState<HostViewport>(() => readViewport());
  const viewportRef = useRef<HostViewport>(viewport);

  useEffect(() => {
    const syncViewport = (): void => {
      const next = readViewport();
      viewportRef.current = next;
      setViewport((previous) =>
        previous.width === next.width && previous.height === next.height ? previous : next,
      );
    };
    syncViewport();
    window.addEventListener('resize', syncViewport);
    return () => { window.removeEventListener('resize', syncViewport); };
  }, []);

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return undefined;
    const media = window.matchMedia(MOBILE_QUERY);
    const onChange = (): void => setCompact(media.matches);
    media.addEventListener('change', onChange);
    return () => media.removeEventListener('change', onChange);
  }, []);

  return { compact, viewport, viewportRef };
}