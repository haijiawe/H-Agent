import { describe, expect, it } from 'vitest';
import { echoAttachmentsOf } from './echoAttachments';

describe('echoAttachmentsOf', () => {
  it('builds an image preview data URL from base64 image data', () => {
    expect(
      echoAttachmentsOf([
        { kind: 'image', data: 'iVBORw0KGgo=', name: 'shot.png', mediaType: 'image/png' },
      ]),
    ).toEqual([
      {
        type: 'image',
        value: { previewUrl: 'data:image/png;base64,iVBORw0KGgo=', name: 'shot.png' },
      },
    ]);
  });

  it('keeps a data URL untouched and turns other files into chips with a byte estimate', () => {
    const out = echoAttachmentsOf([
      { kind: 'image', data: 'data:image/png;base64,AAAA' },
      { kind: 'diff', data: 'aGVsbG8=', name: 'change.diff', mediaType: 'text/plain' },
      { kind: 'file', path: 'notes.txt' },
    ]);
    expect(out[0]).toEqual({
      type: 'image',
      value: { previewUrl: 'data:image/png;base64,AAAA' },
    });
    expect(out[1]).toEqual({ type: 'file', value: { name: 'change.diff', bytes: 5 } });
    expect(out[2]).toEqual({ type: 'file', value: { name: 'notes.txt', bytes: 0 } });
  });
});