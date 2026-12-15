import { describe, expect, it } from 'vitest';
import {
  clearDismissedTurn,
  dismissedTurn,
  dismissTurn,
  type AttentionStorage,
} from './attention';

function memoryStorage(seed: Record<string, string> = {}): AttentionStorage {
  const values = new Map(Object.entries(seed));
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => {
      values.set(key, value);
    },
    removeItem: (key) => {
      values.delete(key);
    },
  };
}

describe('dismissed turn', () => {
  it('round-trips one turn under the session key', () => {
    const storage = memoryStorage();
    expect(dismissedTurn('sess-1', storage)).toBeNull();
    dismissTurn('sess-1', 7, storage);
    expect(dismissedTurn('sess-1', storage)).toBe(7);
    expect(dismissedTurn('sess-2', storage)).toBeNull();
  });

  it('ignores junk instead of inventing a turn', () => {
    const storage = memoryStorage({
      'haijiawe.dismissed-turn.sess-1': 'not a turn',
      'haijiawe.dismissed-turn.sess-2': '0',
      'haijiawe.dismissed-turn.sess-3': '-4',
    });
    expect(dismissedTurn('sess-1', storage)).toBeNull();
    expect(dismissedTurn('sess-2', storage)).toBeNull();
    expect(dismissedTurn('sess-3', storage)).toBeNull();
  });

  it('does nothing when storage is unavailable', () => {
    expect(dismissedTurn('sess-1', null)).toBeNull();
    expect(() => dismissTurn('sess-1', 3, null)).not.toThrow();
    expect(() => clearDismissedTurn('sess-1', null)).not.toThrow();
  });

  it('can be cleared so the banner comes back', () => {
    const storage = memoryStorage();
    dismissTurn('sess-1', 2, storage);
    clearDismissedTurn('sess-1', storage);
    expect(dismissedTurn('sess-1', storage)).toBeNull();
  });
});
