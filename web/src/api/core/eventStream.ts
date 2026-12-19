// Push subscription for the raw session event log. Reuses the session stream
// transport (subprotocol, reconnect with the last seen seq, keepalive pings)
// but ignores snapshot/delta frames: the inspector only wants appended events.
import { SessionStream } from './transport';

export type EventStreamState = 'connecting' | 'live' | 'offline';

export type SubscribeSessionEvents = (
  sessionId: string,
  after: () => number,
  onEvent: (event: unknown) => void,
  onState?: (state: EventStreamState) => void,
) => () => void;

export function subscribeSessionEvents(
  sessionId: string,
  after: () => number,
  onEvent: (event: unknown) => void,
  onState?: (state: EventStreamState) => void,
): () => void {
  onState?.('connecting');
  const stream = new SessionStream({
    sessionId,
    token: '',
    after,
    onEvent: (event) => {
      switch (event.type) {
        case 'open':
          onState?.('live');
          break;
        case 'close':
          onState?.('offline');
          break;
        case 'frame':
          if (event.frame.kind === 'event') onEvent(event.frame.event);
          break;
        case 'parse-error':
          // A malformed frame is not fatal to the socket; keep waiting for
          // the next one. Connection failures surface through `close`.
          break;
      }
    },
  });
  stream.start();
  return () => {
    stream.close();
  };
}