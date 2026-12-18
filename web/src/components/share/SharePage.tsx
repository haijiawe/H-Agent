// 公开分享查看页（#/share/<token>）：不携带宿主 token，只读快照 + chat 层发言。
//
// 每 2 秒轮询一次快照；410 表示过期，404 表示撤销或不存在，两种都停止轮询。
// view 层只展示事件；chat 层额外显示输入框，发言走同一 token 的公开 POST。
import { useCallback, useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { t as ui } from '../../i18n';
import {
  getPublicShare,
  postPublicShareMessage,
  type PublicShareSnapshot,
} from '../../api/control/periphery';

function errorStatus(error: unknown): number | undefined {
  if (typeof error === 'object' && error !== null && 'status' in error) {
    const status = (error as { status?: unknown }).status;
    if (typeof status === 'number') return status;
  }
  return undefined;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function SharePage({ token }: { token: string }) {
  const [snapshot, setSnapshot] = useState<PublicShareSnapshot | null>(null);
  const [fatal, setFatal] = useState<'expired' | 'missing' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const stopped = useRef(false);

  const load = useCallback(() => {
    if (stopped.current) return;
    getPublicShare(token).then(
      (next) => {
        setSnapshot(next);
        setError(null);
      },
      (err: unknown) => {
        const statusCode = errorStatus(err);
        if (statusCode === 410) {
          stopped.current = true;
          setFatal('expired');
        } else if (statusCode === 404) {
          stopped.current = true;
          setFatal('missing');
        } else {
          setError(errorText(err));
        }
      },
    );
  }, [token]);

  useEffect(() => {
    stopped.current = false;
    setSnapshot(null);
    setFatal(null);
    setError(null);
    load();
    const timer = window.setInterval(load, 2000);
    return () => {
      stopped.current = true;
      window.clearInterval(timer);
    };
  }, [load]);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const message = draft.trim();
    if (message === '' || sending) return;
    setSending(true);
    setStatus(null);
    postPublicShareMessage(token, message).then(
      () => {
        setSending(false);
        setDraft('');
        setStatus(ui('settings.sharePage.sent'));
        load();
      },
      (err: unknown) => {
        setSending(false);
        setError(errorText(err));
      },
    );
  };

  return (
    <main className="share-page" data-testid="share-page">
      <header className="share-page-head">
        <span className="share-page-badge">H-Agent</span>
        <h1>{snapshot?.sessionTitle || ui('settings.sharePage.untitled')}</h1>
        {snapshot !== null ? (
          <p className="settings-note" data-testid="share-page-tier">
            {snapshot.canChat ? ui('settings.sharePage.chatTier') : ui('settings.sharePage.viewTier')}
          </p>
        ) : null}
      </header>
      {fatal === 'expired' ? (
        <p className="settings-note settings-provider-error" role="alert" data-testid="share-page-expired">
          {ui('settings.sharePage.expired')}
        </p>
      ) : null}
      {fatal === 'missing' ? (
        <p className="settings-note settings-provider-error" role="alert" data-testid="share-page-missing">
          {ui('settings.sharePage.missing')}
        </p>
      ) : null}
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      {status !== null ? <p className="settings-note" role="status">{status}</p> : null}
      {snapshot === null && fatal === null ? (
        <p className="settings-note" role="status">{ui('settings.sharePage.loading')}</p>
      ) : null}
      {snapshot !== null ? (
        <section className="share-page-events" data-testid="share-page-events">
          {snapshot.events.map((event) => (
            <article
              key={`${event.seq}-${event.type}`}
              className={`share-page-event share-page-event-${event.type === 'user/message' ? 'user' : 'assistant'}`}
              data-testid="share-page-event"
            >
              <span className="settings-note">
                {event.type === 'user/message' ? ui('settings.sharePage.you') : ui('settings.sharePage.assistant')}
              </span>
              <p>{event.text}</p>
            </article>
          ))}
          {snapshot.events.length === 0 ? (
            <p className="settings-note">{ui('settings.sharePage.empty')}</p>
          ) : null}
        </section>
      ) : null}
      {snapshot !== null && snapshot.canChat ? (
        <form className="share-page-composer" onSubmit={submit}>
          <textarea
            className="settings-input settings-provider-text"
            rows={3}
            value={draft}
            placeholder={ui('settings.sharePage.placeholder')}
            onChange={(event) => setDraft(event.target.value)}
            aria-label={ui('settings.sharePage.placeholder')}
          />
          <button type="submit" className="button" disabled={sending || draft.trim() === ''}>
            {sending ? ui('settings.sharePage.sending') : ui('settings.sharePage.send')}
          </button>
        </form>
      ) : null}
    </main>
  );
}