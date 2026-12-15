import { beforeEach, describe, expect, it } from 'vitest';
import { loadPins, savePins } from './pins';

const KEY = 'haijiawe.nav.pins.v1';

describe('pins', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it('round-trips a set through local storage', () => {
    savePins(new Set(['b', 'a']));
    expect(loadPins()).toEqual(new Set(['b', 'a']));
  });

  it('treats an absent or empty value as no pins', () => {
    expect(loadPins()).toEqual(new Set());
    window.localStorage.setItem(KEY, '');
    expect(loadPins()).toEqual(new Set());
  });

  it('drops malformed or non-string members instead of throwing', () => {
    window.localStorage.setItem(KEY, '{not json');
    expect(loadPins()).toEqual(new Set());
    window.localStorage.setItem(KEY, JSON.stringify(['ok', 3, null, '', 'also']));
    expect(loadPins()).toEqual(new Set(['ok', 'also']));
    window.localStorage.setItem(KEY, JSON.stringify({ pinned: ['a'] }));
    expect(loadPins()).toEqual(new Set());
  });

  it('does nothing when storage is unavailable', () => {
    expect(loadPins(undefined)).toEqual(new Set());
    expect(() => savePins(new Set())).not.toThrow();
  });
});
