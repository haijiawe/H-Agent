// 搜索索引：把 `haijiawe index` 的只读总数与安全重建接进设置页。
//
// 索引是派生数据，不是会话本身：重建只读 `sessions/*.jsonl`，不删任何日志。
// 因此这里没有二次确认，但按钮必须说清它做什么，失败时保留上一份总数，读者
// 能分辨「这次没读到」和「索引里就是 0 行」。

import { useEffect, useState } from 'react';
import type { HaijiaweClient } from '../../api/core/client';
import type { IndexReport } from '../../api/core/index';
import { t as ui } from '../../i18n';

interface IndexState {
  report: IndexReport | null;
  loading: boolean;
  busy: boolean;
  error: string | null;
  rebuilt: boolean;
}

function messageOf(error: unknown, fallback: string): string {
  return error instanceof Error && error.message !== '' ? error.message : fallback;
}

function modeWord(mode: string): string {
  if (mode === 'rebuilt') return ui('settings.index.mode.rebuilt');
  if (mode === 'read-only') return ui('settings.index.mode.readOnly');
  return mode || '—';
}

export function IndexSection({ client }: { client: HaijiaweClient }) {
  const [state, setState] = useState<IndexState>({
    report: null,
    loading: true,
    busy: false,
    error: null,
    rebuilt: false,
  });

  useEffect(() => {
    let live = true;
    setState((current) => ({ ...current, loading: true, error: null }));
    client.indexStats().then(
      (report) => {
        if (!live) return;
        setState((current) => ({ ...current, report, loading: false, error: null }));
      },
      (error: unknown) => {
        if (!live) return;
        // Keep the last report: it is still the last thing actually observed.
        setState((current) => ({
          ...current,
          loading: false,
          error: messageOf(error, ui('settings.index.error')),
        }));
      },
    );
    return () => {
      live = false;
    };
  }, [client]);

  const rebuild = async (): Promise<void> => {
    setState((current) => ({ ...current, busy: true, error: null }));
    try {
      const report = await client.rebuildIndex();
      setState({ report, loading: false, busy: false, error: null, rebuilt: true });
    } catch (error: unknown) {
      setState((current) => ({
        ...current,
        busy: false,
        error: messageOf(error, ui('settings.index.rebuildError')),
      }));
    }
  };

  const report = state.report;
  return (
    <div className="settings-index" data-testid="settings-index">
      <div className="settings-row settings-row-actions index-actions">
        <button
          type="button"
          className="button"
          data-testid="settings-index-rebuild"
          disabled={state.busy || state.loading}
          onClick={() => {
            void rebuild();
          }}
        >
          {state.busy ? ui('settings.index.rebuilding') : ui('settings.index.rebuild')}
        </button>
        {report?.available ? (
          <span className="muted" data-testid="settings-index-mode">
            {modeWord(report.mode)}
          </span>
        ) : null}
      </div>

      {state.error ? (
        <div className="index-error" role="alert" data-testid="settings-index-error">
          <p>{state.error}</p>
        </div>
      ) : null}

      {report?.available && report.stats !== null ? (
        <p className="index-summary" data-testid="settings-index-summary" aria-live="polite">
          {ui('settings.index.summary', {
            sessions: String(report.stats.sessions),
            events: String(report.stats.events),
            bytes: String(report.stats.bytes),
          })}
        </p>
      ) : state.loading ? (
        <p className="muted" role="status" data-testid="settings-index-loading">
          {ui('settings.index.loading')}
        </p>
      ) : state.error === null ? (
        <p className="settings-note" data-testid="settings-index-missing">
          {ui('settings.index.missing')}
        </p>
      ) : null}

      {report !== null && report.db !== '' ? (
        <dl className="index-paths">
          <dt>{ui('settings.index.db')}</dt>
          <dd>
            <code className="settings-pack-code">{report.db}</code>
          </dd>
        </dl>
      ) : null}

      {state.rebuilt ? (
        <p className="settings-note" data-testid="settings-index-rebuilt">
          {ui('settings.index.rebuilt')}
        </p>
      ) : null}
      <p className="settings-note">{ui('settings.index.note')}</p>
    </div>
  );
}
