// Shared UI mechanics for the classic and Morrow composers: textarea auto-grow,
// the plugin-contributed slash commands list, and keyboard cycling in the slash menu.
import { useEffect, useState } from 'react';
import { pluginCatalog } from '../../api/workspace/workbenches';
import { externalSlashCommands, type ExternalSlashCommand } from './slash';

/** DSH caps the composer at 14 lines; both composers keep the same cap. */
export const COMPOSER_MAX_LINES = 14;

/**
 * Auto-grow the textarea to its content, capped at 14 lines. The cap comes from
 * the live line-height and padding rather than a fixed pixel height so every
 * font-size preference still shows exactly fourteen lines before scrolling.
 */
export function resizeComposerArea(box: HTMLTextAreaElement | null): void {
  if (box === null) return;
  box.style.height = 'auto';
  const style = window.getComputedStyle(box);
  const lineHeight = Number.parseFloat(style.lineHeight) || 21;
  const padding =
    (Number.parseFloat(style.paddingTop) || 0) + (Number.parseFloat(style.paddingBottom) || 0);
  const max = lineHeight * COMPOSER_MAX_LINES + padding;
  const next = Math.min(box.scrollHeight, max);
  box.style.height = `${String(Math.max(next, 0))}px`;
  box.style.overflowY = box.scrollHeight > max ? 'auto' : 'hidden';
}

/** Move the slash-menu highlight by `delta`, wrapping at both ends. */
export function cycleSlashIndex(current: number, delta: number, count: number): number {
  return count === 0 ? 0 : (Math.min(current, count - 1) + delta + count) % count;
}

/** Load slash commands contributed by installed plugins; failures leave the list empty. */
export function useExternalSlashCommands(): readonly ExternalSlashCommand[] {
  const [commands, setCommands] = useState<readonly ExternalSlashCommand[]>([]);
  useEffect(() => {
    let alive = true;
    void pluginCatalog()
      .then((catalog) => {
        if (alive) setCommands(externalSlashCommands(catalog.plugins));
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, []);
  return commands;
}