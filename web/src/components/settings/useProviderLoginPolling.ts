import { useEffect } from 'react';
import type { Dispatch, SetStateAction } from 'react';
import type { ProviderOAuthStatus } from '../../api/providers/providers';
import { t as ui } from '../../i18n';

/** The one write the polling loop needs from either settings panel's writer. */
export interface ProviderOAuthWriter {
  providerOAuthStatus(id: string): Promise<ProviderOAuthStatus>;
}

function messageOf(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message.trim() !== '') return error.message;
  if (typeof error === 'string' && error.trim() !== '') return error;
  return fallback;
}

/**
 * Poll an in-flight provider OAuth login until it settles.
 *
 * Shared by the built-in provider section and the custom-provider panel: both
 * show the same notice/failure pair and stop as soon as the job reaches `done`
 * or `failed`. The effect depends on `login.id`/`login.state` rather than the
 * whole object so a repeated `waiting` answer does not restart the timer.
 */
export function useProviderLoginPolling(
  writer: ProviderOAuthWriter | undefined,
  login: ProviderOAuthStatus | null,
  setLogin: Dispatch<SetStateAction<ProviderOAuthStatus | null>>,
  setNotice: Dispatch<SetStateAction<string | null>>,
  setFailure: Dispatch<SetStateAction<string | null>>,
): void {
  useEffect(() => {
    if (writer === undefined || login === null) return;
    if (login.state === 'done' || login.state === 'failed') return;
    let live = true;
    const timer = window.setInterval(() => {
      writer.providerOAuthStatus(login.id).then(
        (next) => {
          if (!live) return;
          setLogin(next);
          if (next.state === 'done') {
            setNotice(next.message || ui('settings.provider.oauth.done'));
            setFailure(null);
          } else if (next.state === 'failed') {
            setFailure(next.message || ui('settings.provider.oauth.failed'));
          }
        },
        (pollError: unknown) => {
          if (!live) return;
          setFailure(messageOf(pollError, ui('settings.provider.oauth.failed')));
          setLogin((current) =>
            current?.id === login.id ? { ...current, state: 'failed' } : current,
          );
        },
      );
    }, 1200);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [writer, login?.id, login?.state]);
}