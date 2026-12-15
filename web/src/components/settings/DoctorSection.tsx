// 环境诊断：把 `haijiawe doctor` 的只读报告画在设置页里。
//
// 这一节没有写控件，也不应该有一键修复：报告里的 hint 是给人看的下一步，
// 不是一个后台任务。检查失败时保留上一份报告，读者能对比"刚才是什么样"，
// 但标题必须说清这份报告是旧的。

import { useEffect, useState } from 'react';
import type { HaijiaweClient } from '../../api/core/client';
import type { DoctorCheck, DoctorReport, DoctorStatus } from '../../api/control/doctor';
import { t as ui } from '../../i18n';

const STATUS_WORD: Record<DoctorStatus, string> = {
  ok: 'settings.doctor.status.ok',
  warn: 'settings.doctor.status.warn',
  fail: 'settings.doctor.status.fail',
  skip: 'settings.doctor.status.skip',
  unknown: 'settings.doctor.status.unknown',
};

interface DoctorState {
  report: DoctorReport | null;
  loading: boolean;
  error: string | null;
}

function messageOf(error: unknown, fallback: string): string {
  return error instanceof Error && error.message !== '' ? error.message : fallback;
}

function counts(checks: readonly DoctorCheck[]): Record<DoctorStatus, number> {
  const result: Record<DoctorStatus, number> = { ok: 0, warn: 0, fail: 0, skip: 0, unknown: 0 };
  for (const check of checks) result[check.status] += 1;
  return result;
}

export function DoctorSection({ client }: { client: HaijiaweClient }) {
  const [state, setState] = useState<DoctorState>({ report: null, loading: true, error: null });
  const [seq, setSeq] = useState(0);

  useEffect(() => {
    let live = true;
    setState((current) => ({ ...current, loading: true, error: null }));
    client.doctor().then(
      (report) => {
        if (!live) return;
        setState({ report, loading: false, error: null });
      },
      (error: unknown) => {
        if (!live) return;
        // Keep the last report: it is still the last thing actually observed.
        setState((current) => ({
          ...current,
          loading: false,
          error: messageOf(error, ui('settings.doctor.error')),
        }));
      },
    );
    return () => {
      live = false;
    };
  }, [client, seq]);

  const report = state.report;
  const tally = counts(report?.checks ?? []);

  return (
    <div className="settings-doctor" data-testid="settings-doctor">
      <div className="settings-row settings-row-actions doctor-actions">
        <button
          type="button"
          className="button"
          data-testid="settings-doctor-run"
          disabled={state.loading}
          onClick={() => {
            setSeq((value) => value + 1);
          }}
        >
          {state.loading ? ui('settings.doctor.loading') : ui('settings.doctor.run')}
        </button>
        {report ? (
          <span className="muted" data-testid="settings-doctor-meta">
            {ui('settings.doctor.meta', {
              version: report.version || '—',
              os: report.os || '—',
              arch: report.arch || '—',
              ms: String(report.durationMs),
            })}
          </span>
        ) : null}
      </div>

      {state.error ? (
        <div className="doctor-error" role="alert" data-testid="settings-doctor-error">
          <p>{state.error}</p>
          <button
            type="button"
            className="button"
            data-testid="settings-doctor-retry"
            disabled={state.loading}
            onClick={() => {
              setSeq((value) => value + 1);
            }}
          >{ui('settings.doctor.retry')}</button>
        </div>
      ) : null}

      {report ? (
        <>
          <p className="doctor-summary" data-testid="settings-doctor-summary" aria-live="polite">
            {ui('settings.doctor.summary', {
              ok: String(tally.ok),
              warn: String(tally.warn),
              fail: String(tally.fail),
              skip: String(tally.skip),
            })}
          </p>
          <dl className="doctor-paths">
            <dt>{ui('settings.doctor.config')}</dt>
            <dd><code className="settings-pack-code">{report.configPath || '—'}</code></dd>
            <dt>{ui('settings.doctor.workspace')}</dt>
            <dd><code className="settings-pack-code">{report.workspace || '—'}</code></dd>
          </dl>
          {report.checks.length === 0 ? (
            <p className="settings-note" data-testid="settings-doctor-empty">{ui('settings.doctor.empty')}</p>
          ) : (
            <ul className="doctor-checks" data-testid="settings-doctor-checks">
              {report.checks.map((check, index) => (
                <li
                  key={`${check.name}-${index}`}
                  className="doctor-check"
                  data-testid="settings-doctor-check"
                  data-status={check.status}
                >
                  <span className={`doctor-status doctor-status-${check.status}`}>
                    {ui(STATUS_WORD[check.status])}
                  </span>
                  <div className="doctor-check-body">
                    <div className="doctor-check-name">{check.name}</div>
                    <div className="doctor-check-detail">{check.detail || '—'}</div>
                    {check.hint ? (
                      <div className="doctor-check-hint">
                        {ui('settings.doctor.hintLine', { hint: check.hint })}
                      </div>
                    ) : null}
                  </div>
                </li>
              ))}
            </ul>
          )}
        </>
      ) : state.loading ? (
        <p className="muted" role="status" data-testid="settings-doctor-loading">{ui('settings.doctor.loading')}</p>
      ) : null}
    </div>
  );
}
