// First-run wizard: provider line, workspace folder, one smoke request, result.
//
// The overlay only appears on a fresh install: it loads the readiness snapshot,
// and an already-configured process (or a server without the wizard routes)
// degrades to nothing. Every step carries a "why this matters" line and a
// "what to do if it fails" line; failures map to a typed reason code and show a
// concrete fix instead of a generic retry. Completing or skipping marks the
// browser-side dismissal flag, so a refresh never forces it back.

import { useEffect, useState } from 'react';
import type {
  ProviderLine,
  ProviderReport,
} from '../../api/providers/providers';
import {
  type WizardClient,
  type WizardSmoke,
  type WizardState,
  type WizardWorkspaceCheck,
} from '../../api/onboarding/wizard';
import { markWizardDismissed, readWizardDismissed } from '../../state/onboarding/wizardDismissed';
import { t } from '../../i18n';
import './OnboardingWizard.css';

type Step = 'provider' | 'workspace' | 'smoke' | 'result';

const STEPS: Step[] = ['provider', 'workspace', 'smoke', 'result'];

const KNOWN_CODES = [
  'missing_provider',
  'missing_key',
  'missing_oauth',
  'model_missing',
  'unauthorized',
  'model_not_found',
  'network_unreachable',
  'upstream_error',
  'workspace_missing',
  'workspace_unwritable',
  'unavailable',
  'probe_failed',
];

/** Map a reason code to its localized title and fix; unknown codes fall back. */
function adviceCopy(code: string): { title: string; action: string } {
  const key = KNOWN_CODES.includes(code) ? code : 'probe_failed';
  return { title: t(`advice.${key}.title`), action: t(`advice.${key}.action`) };
}

interface Props {
  client: WizardClient;
}

export function OnboardingWizard({ client }: Props) {
  const [dismissed, setDismissed] = useState(readWizardDismissed);
  const [degraded, setDegraded] = useState(false);
  const [state, setState] = useState<WizardState | null>(null);
  const [report, setReport] = useState<ProviderReport | null>(null);
  const [step, setStep] = useState<Step>('provider');

  const [lineId, setLineId] = useState('');
  const [keyText, setKeyText] = useState('');
  const [busy, setBusy] = useState(false);
  const [writeError, setWriteError] = useState('');

  const [workspacePath, setWorkspacePath] = useState('');
  const [workspaceCheck, setWorkspaceCheck] = useState<WizardWorkspaceCheck | null>(null);
  const [workspaceBusy, setWorkspaceBusy] = useState(false);

  const [smoke, setSmoke] = useState<WizardSmoke | null>(null);
  const [smokeBusy, setSmokeBusy] = useState(false);

  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const [wizardState, providerReport] = await Promise.all([
          client.wizardState(),
          client.providers().catch(() => null),
        ]);
        if (!alive) return;
        // A response that carries no wizard fields at all is an unrecognized
        // shape (an older server or an unrelated fallback payload); degrade
        // to no wizard instead of painting an empty form.
        const valid =
          wizardState.providerAvailable ||
          wizardState.providerReady ||
          wizardState.ready ||
          wizardState.advice.length > 0;
        if (!valid) {
          setDegraded(true);
          return;
        }
        setState(wizardState);
        setReport(providerReport);
        setWorkspacePath(wizardState.workspace);
        // A process that already has a usable provider line is not a first
        // run: the wizard stays out of the way instead of covering a working
        // console. Saving a key inside the wizard refreshes the snapshot too,
        // but that path never re-runs this startup branch.
        if (wizardState.ready || wizardState.providerReady) {
          markWizardDismissed();
          setDismissed(true);
        }
      } catch {
        if (alive) setDegraded(true);
      }
    })();
    return () => {
      alive = false;
    };
  }, [client]);

  const lines: ProviderLine[] = report?.lines ?? [];
  const selectedLine = lines.find((line) => line.id === lineId) ?? lines[0];
  const auth = selectedLine?.auth ?? state?.auth ?? '';
  const account = selectedLine?.accounts.find((item) => item.active)?.id ?? '';
  const providerReady = state?.providerReady ?? false;
  const workspaceReady = workspaceCheck?.writable === true;
  const smokeOk = smoke?.ok === true;

  if (dismissed || degraded) return null;
  if (state === null) return null;

  const dismiss = () => {
    markWizardDismissed();
    setDismissed(true);
  };

  const advance = () => {
    const index = STEPS.indexOf(step);
    const next = STEPS[index + 1];
    if (next !== undefined) setStep(next);
  };

  const providerForSave = () => selectedLine?.id ?? state?.provider ?? '';
  const modelForSave = () => state?.model ?? '';

  const saveKey = async () => {
    const key = keyText.trim();
    if (key === '' || busy) return;
    setBusy(true);
    setWriteError('');
    try {
      await client.setProviderKey(providerForSave(), key, modelForSave(), account);
      setKeyText('');
      await refreshState();
    } catch (error) {
      setWriteError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const startOAuth = async () => {
    if (busy) return;
    setBusy(true);
    setWriteError('');
    try {
      await client.startProviderOAuth(providerForSave(), account);
      await refreshState();
    } catch (error) {
      setWriteError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const refreshState = async () => {
    try {
      const next = await client.wizardState();
      setState(next);
      setWorkspacePath(next.workspace);
    } catch {
      // Keep the previous snapshot; the step retry re-checks it.
    }
  };

  const checkWorkspace = async () => {
    if (workspaceBusy) return;
    setWorkspaceBusy(true);
    try {
      const check = await client.wizardCheckWorkspace(workspacePath.trim());
      setWorkspaceCheck(check);
    } catch {
      setWorkspaceCheck({ path: workspacePath, exists: false, writable: false, advice: [] });
    } finally {
      setWorkspaceBusy(false);
    }
  };

  const runSmoke = async () => {
    if (smokeBusy) return;
    setSmokeBusy(true);
    try {
      const result = await client.wizardSmoke();
      setSmoke(result);
      if (result.ok) setStep('result');
    } catch (error) {
      setSmoke({
        ran: false,
        ok: false,
        reason: 'probe_failed',
        status: 0,
        latencyMs: 0,
        message: error instanceof Error ? error.message : String(error),
        advice: null,
      });
    } finally {
      setSmokeBusy(false);
    }
  };

  const stepIndex = STEPS.indexOf(step);
  const canAdvance =
    (step === 'provider' && providerReady) ||
    (step === 'workspace' && workspaceReady) ||
    (step === 'smoke' && smokeOk) ||
    step === 'result';

  const advice = state.advice[0];

  return (
    <div className="approval-backdrop onboarding-wizard" data-testid="wizard">
      <div className="approval-dialog onboarding-wizard-dialog" role="dialog" aria-modal="true" aria-label={t('wizard.title')}>
        <header className="onboarding-wizard-head">
          <div className="onboarding-wizard-heading">
            <h2>{t('wizard.title')}</h2>
            <p className="onboarding-wizard-subtitle">{t('wizard.subtitle')}</p>
          </div>
          <button type="button" className="button button-ghost" onClick={dismiss} data-testid="wizard-close">
            {t('wizard.close')}
          </button>
        </header>

        <nav className="onboarding-wizard-steps" aria-label={t('wizard.title')}>
          {STEPS.map((candidate, index) => (
            <span
              key={candidate}
              className={`onboarding-wizard-step${candidate === step ? ' is-active' : ''}${index < stepIndex ? ' is-done' : ''}`}
            >
              {t(`wizard.step.${candidate}`)}
            </span>
          ))}
        </nav>

        <div className="onboarding-wizard-body">
          {step === 'provider' && (
            <section data-testid="wizard-step-provider">
              <p className="onboarding-wizard-why">{t('wizard.provider.why')}</p>
              <p className="onboarding-wizard-fail">{t('wizard.provider.fail')}</p>

              {providerReady ? (
                <p className="onboarding-wizard-ready" data-testid="wizard-provider-ready">
                  {t('wizard.provider.ready')} · {state.label || state.provider} · {state.model}
                </p>
              ) : (
                <div className="onboarding-wizard-provider">
                  {lines.length > 1 ? (
                    <label className="onboarding-wizard-field">
                      <span>{t('wizard.provider.choose')}</span>
                      <select
                        className="onboarding-wizard-input"
                        value={selectedLine?.id ?? ''}
                        onChange={(event) => setLineId(event.target.value)}
                      >
                        {lines.map((line) => (
                          <option key={line.id} value={line.id}>
                            {line.label || line.id}
                          </option>
                        ))}
                      </select>
                    </label>
                  ) : null}

                  {auth === 'oauth' ? (
                    <button
                      type="button"
                      className="button button-primary"
                      onClick={startOAuth}
                      disabled={busy}
                      data-testid="wizard-oauth-button"
                    >
                      {t('wizard.provider.oauthButton')}
                    </button>
                  ) : (
                    <label className="onboarding-wizard-field">
                      <span>{t('wizard.provider.keyLabel')}</span>
                      <input
                        className="onboarding-wizard-input"
                        type="password"
                        value={keyText}
                        placeholder={t('wizard.provider.keyPlaceholder')}
                        onChange={(event) => setKeyText(event.target.value)}
                        data-testid="wizard-key-input"
                      />
                    </label>
                  )}

                  {auth !== 'oauth' ? (
                    <button
                      type="button"
                      className="button button-primary"
                      onClick={saveKey}
                      disabled={busy || keyText.trim() === ''}
                      data-testid="wizard-save-key"
                    >
                      {t('wizard.provider.saveKey')}
                    </button>
                  ) : null}

                  {writeError ? (
                    <p className="onboarding-wizard-error" role="alert" data-testid="wizard-write-error">
                      {writeError}
                    </p>
                  ) : null}
                </div>
              )}
            </section>
          )}

          {step === 'workspace' && (
            <section data-testid="wizard-step-workspace">
              <p className="onboarding-wizard-why">{t('wizard.workspace.why')}</p>
              <p className="onboarding-wizard-fail">{t('wizard.workspace.fail')}</p>
              <label className="onboarding-wizard-field">
                <span>{t('wizard.workspace.pathLabel')}</span>
                <input
                  className="onboarding-wizard-input"
                  type="text"
                  value={workspacePath}
                  placeholder={t('wizard.workspace.pathPlaceholder')}
                  onChange={(event) => {
                    setWorkspacePath(event.target.value);
                    setWorkspaceCheck(null);
                  }}
                  data-testid="wizard-workspace-input"
                />
              </label>
              <button
                type="button"
                className="button"
                onClick={checkWorkspace}
                disabled={workspaceBusy || workspacePath.trim() === ''}
                data-testid="wizard-workspace-check"
              >
                {t('wizard.workspace.check')}
              </button>
              {workspaceCheck ? (
                <p className="onboarding-wizard-workspace-status" data-testid="wizard-workspace-status">
                  {workspaceCheck.exists ? t('wizard.workspace.exists') : t('wizard.workspace.notFound')}
                  {' · '}
                  {workspaceCheck.writable ? t('wizard.workspace.writable') : t('wizard.workspace.notWritable')}
                </p>
              ) : null}
            </section>
          )}

          {step === 'smoke' && (
            <section data-testid="wizard-step-smoke">
              <p className="onboarding-wizard-why">{t('wizard.smoke.why')}</p>
              <p className="onboarding-wizard-fail">{t('wizard.smoke.fail')}</p>
              <button
                type="button"
                className="button button-primary"
                onClick={runSmoke}
                disabled={smokeBusy}
                data-testid="wizard-smoke-run"
              >
                {smokeBusy ? t('wizard.smoke.running') : t('wizard.smoke.run')}
              </button>
              {smoke ? (
                <div className="onboarding-wizard-smoke" data-testid="wizard-smoke-result">
                  {smoke.ok ? (
                    <p className="onboarding-wizard-ready">{t('wizard.smoke.success')}</p>
                  ) : (
                    <div className="onboarding-wizard-advice" role="alert" data-testid="wizard-advice">
                      <p className="onboarding-wizard-advice-title">
                        {adviceCopy(smoke.advice?.code ?? smoke.reason).title}
                      </p>
                      <p className="onboarding-wizard-advice-action">
                        {adviceCopy(smoke.advice?.code ?? smoke.reason).action}
                      </p>
                      {smoke.message ? <p className="onboarding-wizard-advice-raw">{smoke.message}</p> : null}
                    </div>
                  )}
                </div>
              ) : null}
            </section>
          )}

          {step === 'result' && (
            <section data-testid="wizard-step-result">
              {smokeOk ? (
                <p className="onboarding-wizard-ready" data-testid="wizard-result-ok">
                  {t('wizard.result.ok')}
                </p>
              ) : (
                <p className="onboarding-wizard-partial" data-testid="wizard-result-partial">
                  {t('wizard.result.partial')}
                </p>
              )}
              {advice ? (
                <div className="onboarding-wizard-advice">
                  <p className="onboarding-wizard-advice-title">{adviceCopy(advice.code).title}</p>
                  <p className="onboarding-wizard-advice-action">{adviceCopy(advice.code).action}</p>
                </div>
              ) : null}
            </section>
          )}
        </div>

        <footer className="onboarding-wizard-actions">
          <button type="button" className="button button-ghost" onClick={dismiss} data-testid="wizard-skip">
            {t('wizard.skip')}
          </button>
          <div className="onboarding-wizard-actions-right">
            {stepIndex > 0 ? (
              <button
                type="button"
                className="button"
                onClick={() => {
                  const prev = STEPS[stepIndex - 1];
                  if (prev !== undefined) setStep(prev);
                }}
              >
                {t('wizard.back')}
              </button>
            ) : null}
            {step !== 'result' ? (
              <button
                type="button"
                className="button button-primary"
                onClick={advance}
                disabled={!canAdvance}
                data-testid="wizard-next"
              >
                {t('wizard.next')}
              </button>
            ) : (
              <button type="button" className="button button-primary" onClick={dismiss} data-testid="wizard-done">
                {t('wizard.done')}
              </button>
            )}
          </div>
        </footer>
      </div>
    </div>
  );
}
