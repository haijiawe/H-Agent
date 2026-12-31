// Right-dock desktop preview: any enumerated monitor plus a read-only overlay
// of what the computer tool last did.
//
// The browser cannot capture a desktop or see the pointer; this panel polls the
// two read-only routes and draws the server's frame. It never sends input: a
// click here would bypass the computer tool's approval gate, so the overlay is
// strictly observation. Frames are BMP blobs turned into object URLs; the
// server marks them no-store and the polling pauses while the tab is hidden so
// switching away from Desktop costs no capture traffic.
import { useEffect, useRef, useState } from 'react';
import { ApiError } from '../../api/core/client';
import type { DesktopState } from '../../api/workspace/desktop';
import { t as ui } from '../../i18n';
import './desktop.css';

const STATE_POLL_MS = 200;
const FRAME_POLL_MS = 800;
const HIDDEN_POLL_MS = 900;

/** What the panel needs from the HTTP client; optional so older fakes work. */
export interface DesktopPanelApi {
  desktopState?(): Promise<DesktopState>;
  desktopFrame?(monitor?: number): Promise<Blob>;
}

export interface DesktopPanelProps {
  api: DesktopPanelApi;
}

type Phase = 'loading' | 'ready' | 'unavailable';

function errorMessage(error: unknown): string {
  if (error instanceof Error && error.message !== '') return error.message;
  return String(error);
}

function permanentlyUnavailable(error: unknown): boolean {
  return error instanceof ApiError && (error.status === 404 || error.status === 501);
}

function hiddenByDock(element: HTMLElement | null): boolean {
  if (element === null) return false;
  if (typeof document !== 'undefined' && document.hidden) return true;
  return element.closest('[hidden]') !== null;
}

export function DesktopPanel({ api }: DesktopPanelProps): React.JSX.Element {
  const [phase, setPhase] = useState<Phase>(() =>
    api.desktopState === undefined ? 'unavailable' : 'loading',
  );
  const [state, setState] = useState<DesktopState | null>(null);
  const [selectedMonitor, setSelectedMonitor] = useState<number | null>(null);
  const [frameUrl, setFrameUrl] = useState<string | null>(null);
  const [stateError, setStateError] = useState<string | null>(null);
  const [frameError, setFrameError] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const frameUrlRef = useRef<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    let stateTimer: number | undefined;
    let frameTimer: number | undefined;

    const scheduleState = (delay: number): void => {
      if (cancelled) return;
      stateTimer = window.setTimeout(() => {
        void stateTick();
      }, delay);
    };
    const scheduleFrame = (delay: number): void => {
      if (cancelled) return;
      frameTimer = window.setTimeout(() => {
        void frameTick();
      }, delay);
    };

    async function stateTick(): Promise<void> {
      if (cancelled) return;
      if (hiddenByDock(rootRef.current)) {
        scheduleState(HIDDEN_POLL_MS);
        return;
      }
      const readState = api.desktopState;
      if (readState === undefined) {
        setPhase('unavailable');
        return;
      }
      try {
        const next = await readState();
        if (cancelled) return;
        setState(next);
        setSelectedMonitor((current) => {
          if (current !== null && next.monitors.some((monitor) => monitor.index === current)) {
            return current;
          }
          return (
            next.monitors.find((monitor) => monitor.primary)?.index ??
            next.monitors[0]?.index ??
            null
          );
        });
        setPhase('ready');
        setStateError(null);
        scheduleState(STATE_POLL_MS);
      } catch (failure) {
        if (cancelled) return;
        if (permanentlyUnavailable(failure)) {
          setPhase('unavailable');
          return;
        }
        setPhase((previous) => (previous === 'loading' ? 'ready' : previous));
        setStateError(errorMessage(failure));
        scheduleState(HIDDEN_POLL_MS);
      }
    }

    async function frameTick(): Promise<void> {
      if (cancelled) return;
      if (hiddenByDock(rootRef.current) || api.desktopFrame === undefined) {
        scheduleFrame(HIDDEN_POLL_MS);
        return;
      }
      try {
        const blob = await api.desktopFrame(selectedMonitor ?? undefined);
        if (cancelled) return;
        if (typeof URL.createObjectURL === 'function') {
          const next = URL.createObjectURL(blob);
          const previous = frameUrlRef.current;
          frameUrlRef.current = next;
          setFrameUrl(next);
          setFrameError(null);
          if (previous !== null) {
            window.setTimeout(() => {
              URL.revokeObjectURL(previous);
            }, 1_000);
          }
        }
        scheduleFrame(FRAME_POLL_MS);
      } catch (failure) {
        if (cancelled) return;
        if (permanentlyUnavailable(failure)) {
          setPhase('unavailable');
          return;
        }
        setFrameError(errorMessage(failure));
        scheduleFrame(HIDDEN_POLL_MS);
      }
    }

    scheduleState(0);
    scheduleFrame(0);

    return () => {
      cancelled = true;
      if (stateTimer !== undefined) window.clearTimeout(stateTimer);
      if (frameTimer !== undefined) window.clearTimeout(frameTimer);
      const current = frameUrlRef.current;
      frameUrlRef.current = null;
      if (current !== null && typeof URL.revokeObjectURL === 'function') {
        URL.revokeObjectURL(current);
      }
      setFrameUrl(null);
    };
  }, [api, selectedMonitor]);

  const monitors = state?.monitors ?? [];
  const monitor =
    monitors.find((candidate) => candidate.index === selectedMonitor) ??
    monitors.find((candidate) => candidate.primary) ??
    monitors[0] ??
    null;
  const view = monitor !== null
    ? monitor
    : { x: 0, y: 0, width: state?.width ?? 0, height: state?.height ?? 0 };
  const pointer = state?.pointer ?? null;
  const drag = state?.drag ?? null;
  const hasOverlay = view.width > 0 && view.height > 0;
  const pointerScale = hasOverlay ? Math.max(1, view.width / 480) : 1;
  const lineWidth = hasOverlay ? Math.max(2, Math.max(view.width, view.height) / 360) : 2;
  const dragEnd = drag === null
    ? null
    : {
        x: drag.fromX + (drag.toX - drag.fromX) * drag.progress,
        y: drag.fromY + (drag.toY - drag.fromY) * drag.progress,
      };

  return (
    <div
      className="desktop-panel"
      data-testid="desktop-panel"
      data-phase={phase}
      ref={rootRef}
    >
      <div className="desktop-toolbar">
        <span className="desktop-title">{ui('ui.desktop.title')}</span>
        {monitors.length > 1 && (
          <select
            className="desktop-monitor-select"
            data-testid="desktop-monitor-select"
            aria-label={ui('ui.desktop.monitor')}
            value={selectedMonitor ?? ''}
            onChange={(event) => setSelectedMonitor(Number(event.target.value))}
          >
            {monitors.map((candidate) => (
              <option key={candidate.index} value={candidate.index}>
                {`${ui('ui.desktop.monitor')} ${candidate.index + 1}${
                  candidate.primary ? ` (${ui('ui.desktop.primary')})` : ''
                } — ${candidate.width} × ${candidate.height}`}
              </option>
            ))}
          </select>
        )}
        {hasOverlay && (
          <span className="desktop-meta" data-testid="desktop-size">
            {`${view.width} × ${view.height}`}
          </span>
        )}
        <span className="desktop-badge">
          {phase === 'unavailable' ? ui('ui.desktop.tab') : ui('ui.desktop.live')}
        </span>
      </div>

      {phase === 'unavailable' ? (
        <div className="desktop-empty" data-testid="desktop-unavailable">
          <div className="desktop-empty-mark" aria-hidden="true">▣</div>
          <p className="desktop-empty-title">{ui('ui.desktop.unavailable')}</p>
          <p className="desktop-empty-hint">{ui('ui.desktop.unavailableHint')}</p>
        </div>
      ) : (
        <div className="desktop-viewport">
          {stateError !== null && (
            <p className="desktop-message desktop-error" role="status" data-testid="desktop-state-error">
              {stateError}
            </p>
          )}
          {frameError !== null && (
            <p className="desktop-message desktop-error" role="status" data-testid="desktop-frame-error">
              {frameError}
            </p>
          )}
          <div className="desktop-stage" data-testid="desktop-stage">
            {frameUrl !== null ? (
              <img
                className="desktop-frame"
                data-testid="desktop-frame"
                src={frameUrl}
                alt={ui('ui.desktop.frameAlt')}
                draggable={false}
              />
            ) : (
              <div className="desktop-placeholder" data-testid="desktop-placeholder">
                {ui(phase === 'loading' ? 'ui.desktop.loading' : 'ui.desktop.waiting')}
              </div>
            )}
            {hasOverlay && (
              <svg
                className="desktop-overlay"
                data-testid="desktop-overlay"
                viewBox={`${view.x} ${view.y} ${view.width} ${view.height}`}
                preserveAspectRatio="xMidYMid meet"
                aria-hidden="true"
              >
                {drag !== null && dragEnd !== null && (
                  <g
                    className={`desktop-drag${drag.active ? ' desktop-drag-on' : ' desktop-drag-done'} desktop-drag-${drag.button}`}
                    data-testid="desktop-drag"
                  >
                    <line
                      x1={drag.fromX}
                      y1={drag.fromY}
                      x2={drag.toX}
                      y2={drag.toY}
                      className="desktop-drag-track"
                      strokeWidth={lineWidth}
                      vectorEffect="non-scaling-stroke"
                    />
                    <line
                      x1={drag.fromX}
                      y1={drag.fromY}
                      x2={dragEnd.x}
                      y2={dragEnd.y}
                      className="desktop-drag-progress"
                      strokeWidth={lineWidth}
                      vectorEffect="non-scaling-stroke"
                    />
                    <circle
                      cx={drag.fromX}
                      cy={drag.fromY}
                      r={7 * pointerScale}
                      className="desktop-drag-anchor"
                    />
                    <circle
                      cx={dragEnd.x}
                      cy={dragEnd.y}
                      r={11 * pointerScale}
                      className="desktop-drag-handle"
                    />
                  </g>
                )}
                {pointer !== null && (
                  <>
                    {pointer.action === 'click' && (
                      <circle
                        key={`${pointer.atMs}:${pointer.x}:${pointer.y}`}
                        cx={pointer.x}
                        cy={pointer.y}
                        r={16 * pointerScale}
                        className="desktop-click-pulse"
                        data-testid="desktop-click-pulse"
                      />
                    )}
                    <g
                      className="desktop-pointer"
                      data-testid="desktop-pointer"
                      transform={`translate(${pointer.x} ${pointer.y}) scale(${pointerScale})`}
                    >
                      <path
                        className="desktop-pointer-arrow"
                        d="M0 0 L0 22 L6 16.5 L10.5 26 L14 24 L9.5 15 L17 15 Z"
                        strokeWidth={1.2}
                        vectorEffect="non-scaling-stroke"
                      />
                    </g>
                  </>
                )}
              </svg>
            )}
          </div>
          <p className="desktop-note">{ui('ui.desktop.note')}</p>
        </div>
      )}
    </div>
  );
}