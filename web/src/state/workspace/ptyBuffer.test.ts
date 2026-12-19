import { describe, expect, it } from 'vitest';
import { PtyBuffer } from './ptyBuffer';
import { PtyStore, decodeBase64Bytes } from './pty';
import type { PtyLink } from './pty';
import type { PtyClientFrame, PtyServerFrame } from '../../api/core/types';

function textBytes(text: string): Uint8Array {
  return new TextEncoder().encode(text);
}

function toBase64(bytes: Uint8Array): string {
  let binary = '';
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

describe('PtyBuffer', () => {
  it('handles CR, LF, backspace and tab without treating LF as CRLF twice', () => {
    const buffer = new PtyBuffer();
    buffer.write('abc\r\nnext');
    expect(buffer.snapshot().lines).toEqual(['abc', 'next']);
    expect(buffer.snapshot()).toMatchObject({ cursorRow: 1, cursorCol: 4 });

    buffer.write('\b\bX');
    expect(buffer.snapshot().lines).toEqual(['abc', 'neXt']);

    buffer.write('\r\tZ');
    expect(buffer.snapshot().lines[1]).toBe('neXt    Z');
  });

  it('erases and moves the cursor through CSI sequences and ignores colours', () => {
    const buffer = new PtyBuffer();
    buffer.write('\x1b[31mred\x1b[0m\x1b]0;title\x07\r\n');
    buffer.write('progress 10%\rprogress 99%\r');
    buffer.write('\x1b[1A\x1b[2Kdone');
    expect(buffer.snapshot().lines).toEqual(['done', 'progress 99%']);

    buffer.write('\r\n\x1b[2J\x1b[Hfresh');
    expect(buffer.snapshot().lines).toEqual(['fresh']);
    expect(buffer.snapshot()).toMatchObject({ cursorRow: 0, cursorCol: 5 });
  });

  it('keeps a partial escape sequence for the next chunk', () => {
    const buffer = new PtyBuffer();
    buffer.write('one\x1b[');
    expect(buffer.snapshot().lines).toEqual(['one']);
    buffer.write('2Ktwo');
    expect(buffer.snapshot().lines).toEqual(['two']);
  });

  it('tracks cursor visibility and OSC hyperlinks', () => {
    const buffer = new PtyBuffer();
    buffer.write('\x1b[?25lsecret\x1b[?25h \x1b]8;;https://example.test\x1b\\link\x1b]8;;\x1b\\');
    expect(buffer.snapshot().cursorVisible).toBe(true);
    expect(buffer.snapshot().lines).toEqual(['secret link']);
  });
});

describe('PtyStore', () => {
  it('decodes base64 without atob and joins split UTF-8 chunks', () => {
    expect(Array.from(decodeBase64Bytes('aGVsbG8='))).toEqual(Array.from(textBytes('hello')));
    const bytes = textBytes('中文');
    const link: PtyLink = {
      send: () => {},
      close: () => {},
      onFrame: () => {},
      onClose: () => {},
    };
    const store = new PtyStore({ sessionId: 's', connect: () => link });
    const frames: PtyServerFrame[] = [
      { kind: 'ready', protocol: 1, pid: 1, cwd: '/', cols: 100, rows: 28 },
      { kind: 'output', protocol: 1, data: toBase64(bytes.subarray(0, 2)) },
      { kind: 'output', protocol: 1, data: toBase64(bytes.subarray(2)) },
    ];
    // Drive through the store's frame path exactly as a link would.
    const captured: ((frame: PtyServerFrame) => void)[] = [];
    const driving = new PtyStore({
      sessionId: 's',
      connect: () => ({ ...link, onFrame: (fn) => captured.push(fn) }),
    });
    driving.start();
    for (const frame of frames) captured[0]?.(frame);
    expect(driving.getSnapshot().lines.join('')).toBe('中文');
    expect(driving.getSnapshot().status).toBe('ready');
    store.stop();
  });

  it('sends clamped resize frames and stops sending after exit', () => {
    const sent: PtyClientFrame[] = [];
    let onFrame: (frame: PtyServerFrame) => void = () => {};
    const store = new PtyStore({
      sessionId: 's',
      cols: 80,
      rows: 24,
      connect: () => ({
        send: (frame) => sent.push(frame),
        close: () => {},
        onFrame: (fn) => {
          onFrame = fn;
        },
        onClose: () => {},
      }),
    });
    store.start();
    onFrame({ kind: 'ready', protocol: 1, pid: 2, cwd: '/', cols: 80, rows: 24 });
    store.resize(1000, 1);
    expect(sent.at(-1)).toEqual({ kind: 'resize', cols: 400, rows: 5 });
    store.sendInput('ok');
    expect(sent.at(-1)).toEqual({ kind: 'input', text: 'ok' });
    onFrame({ kind: 'exit', protocol: 1, exitCode: 0 });
    store.sendInput('ignored');
    expect(sent.at(-1)).not.toEqual({ kind: 'input', text: 'ignored' });
    expect(store.getSnapshot()).toMatchObject({ status: 'exited', exitCode: 0 });
  });
});