// Shared UI mechanics for the classic and Morrow composers: textarea auto-grow,
// the plugin-contributed slash commands list, keyboard cycling in the slash
// menu, and the file-picker/drop/paste handlers that all feed `addPicked`.
import { useEffect, useState } from 'react';
import type { ChangeEvent, ClipboardEvent, DragEvent } from 'react';
import { pluginCatalog } from '../../api/workspace/workbenches';
import { externalSlashCommands, type ExternalSlashCommand } from './slash';
import type { PickableFile } from './attachments';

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

export interface ComposerFileOptions {
  /** False while blocked or reading; every handler becomes a no-op. */
  acceptsDrop: boolean;
  setDragging: (dragging: boolean) => void;
  addPicked: (files: readonly PickableFile[]) => Promise<void>;
}

export interface ComposerFileHandlers {
  onDragOver: (event: DragEvent<HTMLFormElement>) => void;
  onDragLeave: (event: DragEvent<HTMLFormElement>) => void;
  onDrop: (event: DragEvent<HTMLFormElement>) => void;
  onPaste: (event: ClipboardEvent<HTMLFormElement>) => void;
  onPick: (event: ChangeEvent<HTMLInputElement>) => void;
}

/**
 * Form-level handlers shared by both composers. Only real file drags highlight
 * the composer; a paste with files wins over its filename text, and the picker
 * clears its input so the same file can be chosen twice.
 */
export function composerFileHandlers({
  acceptsDrop,
  setDragging,
  addPicked,
}: ComposerFileOptions): ComposerFileHandlers {
  const onDrop = (event: DragEvent<HTMLFormElement>): void => {
    if (!acceptsDrop) return;
    event.preventDefault();
    setDragging(false);
    const picked = Array.from(event.dataTransfer.files ?? []);
    if (picked.length > 0) void addPicked(picked);
  };
  const onPaste = (event: ClipboardEvent<HTMLFormElement>): void => {
    if (!acceptsDrop) return;
    const picked = Array.from(event.clipboardData.files ?? []);
    if (picked.length === 0) return;
    event.preventDefault();
    void addPicked(picked);
  };
  const onPick = (event: ChangeEvent<HTMLInputElement>): void => {
    const input = event.currentTarget;
    const picked = Array.from(input.files ?? []);
    input.value = '';
    void addPicked(picked);
  };
  return {
    onDragOver: (event) => {
      if (!acceptsDrop) return;
      if (!Array.from(event.dataTransfer.types).includes('Files')) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = 'copy';
      setDragging(true);
    },
    onDragLeave: (event) => {
      const next = event.relatedTarget;
      if (next instanceof Node && event.currentTarget.contains(next)) return;
      setDragging(false);
    },
    onDrop,
    onPaste,
    onPick,
  };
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