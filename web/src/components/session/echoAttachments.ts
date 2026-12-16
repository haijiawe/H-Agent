import type { OutgoingAttachment } from '../../api/core/client';
import type { PendingAttachment } from '../../vendor/chat/shims/session-controller';

/**
 * Convert a submission's wire attachments into the local-echo attachment
 * shapes ChatView renders before the log row arrives. Images keep a data URL
 * preview; everything else becomes a file chip with an estimated byte count.
 */
export function echoAttachmentsOf(
  attachments: readonly OutgoingAttachment[],
): PendingAttachment[] {
  return attachments.map((attachment) => {
    const mediaType = attachment.mediaType ?? 'application/octet-stream';
    if (
      attachment.kind === 'image' &&
      typeof attachment.data === 'string' &&
      attachment.data !== ''
    ) {
      const previewUrl = attachment.data.startsWith('data:')
        ? attachment.data
        : `data:${mediaType};base64,${attachment.data}`;
      return {
        type: 'image',
        value: {
          previewUrl,
          ...(attachment.name === undefined ? {} : { name: attachment.name }),
        },
      };
    }
    const name = attachment.name ?? attachment.path ?? 'attachment';
    const encoded = typeof attachment.data === 'string' ? attachment.data : '';
    const clean = encoded.replace(/=+$/, '');
    return { type: 'file', value: { name, bytes: Math.floor((clean.length * 3) / 4) } };
  });
}