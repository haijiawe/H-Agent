import { describe, expect, it } from 'vitest';
import { parseDesktopState } from './desktop';

describe('parseDesktopState', () => {
  it('reads the server shape and keeps pointer and drag', () => {
    const state = parseDesktopState({
      width: 1920,
      height: 1080,
      pointer: { x: 12, y: 34, action: 'click', atMs: 99 },
      drag: {
        fromX: 10,
        fromY: 20,
        toX: 30,
        toY: 40,
        button: 'right',
        progress: 0.5,
        active: true,
        startedMs: 50,
        updatedMs: 99,
      },
    });
    expect(state.width).toBe(1920);
    expect(state.height).toBe(1080);
    expect(state.pointer).toEqual({ x: 12, y: 34, action: 'click', atMs: 99 });
    expect(state.drag?.button).toBe('right');
    expect(state.drag?.progress).toBe(0.5);
    expect(state.drag?.active).toBe(true);
  });

  it('degrades missing fields and unknown enums without throwing', () => {
    const state = parseDesktopState({
      width: 'wide',
      pointer: { x: 1, y: 2, action: 'teleport', atMs: -5 },
      drag: { fromX: 0, fromY: 0, toX: 5, toY: 5, button: 'sideways', progress: 9 },
    });
    expect(state.width).toBe(0);
    expect(state.height).toBe(0);
    expect(state.pointer).toEqual({ x: 1, y: 2, action: 'move', atMs: 0 });
    expect(state.drag).toMatchObject({ button: 'left', progress: 1, active: false });
  });

  it('returns the empty state for junk or half-written pointers', () => {
    expect(parseDesktopState(null)).toEqual({ width: 0, height: 0, pointer: null, drag: null });
    expect(parseDesktopState({ pointer: { x: 3 }, drag: null })).toEqual({
      width: 0,
      height: 0,
      pointer: null,
      drag: null,
    });
  });
});