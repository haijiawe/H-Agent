// First-run wizard wire shapes and defensive parsers.
//
// The wizard state is a snapshot the server derives from its startup provider
// report plus a local folder probe; the smoke reply separates "a request was
// attempted" (`ran`) from "it succeeded" (`ok`). Every field is decoded
// defensively so an older server or an unexpected shape never breaks the
// panel: an unknown reason code renders as a generic retry, never as a fake
// success.

import type {
  ProviderMutation,
  ProviderOAuthStart,
  ProviderOAuthStatus,
  ProviderProbe,
  ProviderReport,
} from '../providers/providers';

/** One typed fix-it hint carried by a state or smoke reply. */
export interface WizardAdvice {
  /** One of the reason codes the panel branches on. */
  code: string;
  /** The upstream's own sentence; empty when the server derived the reason. */
  message: string;
}

/** `GET /api/wizard/state` readiness snapshot. */
export interface WizardState {
  /** A usable provider and a writable workspace are both in place. */
  ready: boolean;
  /** A usable line and credential are configured, independent of the folder. */
  providerReady: boolean;
  /** A provider snapshot exists at all (false for an embedded server). */
  providerAvailable: boolean;
  provider: string;
  label: string;
  model: string;
  auth: string;
  credential: string;
  workspace: string;
  workspaceExists: boolean;
  workspaceWritable: boolean;
  advice: WizardAdvice[];
}

/** `POST /api/wizard/workspace` result. */
export interface WizardWorkspaceCheck {
  path: string;
  exists: boolean;
  writable: boolean;
  advice: WizardAdvice[];
}

/** `POST /api/wizard/smoke` result. */
export interface WizardSmoke {
  /** A real request was attempted. */
  ran: boolean;
  /** It succeeded. */
  ok: boolean;
  /** Reason code: ok / unavailable / missing_key / missing_oauth / model_missing / unauthorized / model_not_found / network_unreachable / upstream_error / probe_failed. */
  reason: string;
  status: number;
  latencyMs: number;
  message: string;
  advice: WizardAdvice | null;
}

/** The provider/write methods the wizard reuses from the shared client. */
export interface WizardProviderClient {
  providers(): Promise<ProviderReport>;
  selectProvider(provider: string, model: string, account: string): Promise<ProviderMutation>;
  setProviderKey(
    provider: string,
    key: string,
    model: string,
    account: string,
  ): Promise<ProviderMutation>;
  startProviderOAuth(provider: string, account: string): Promise<ProviderOAuthStart>;
  providerOAuthStatus(id: string): Promise<ProviderOAuthStatus>;
  probeProvider(provider: string, model: string, account: string): Promise<ProviderProbe>;
}

/** The wizard's own state/workspace/smoke calls, served by the new routes. */
export interface WizardClient extends WizardProviderClient {
  wizardState(): Promise<WizardState>;
  wizardCheckWorkspace(path: string): Promise<WizardWorkspaceCheck>;
  wizardSmoke(): Promise<WizardSmoke>;
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function advice(value: unknown): WizardAdvice[] {
  if (!Array.isArray(value)) return [];
  const out: WizardAdvice[] = [];
  for (const raw of value) {
    if (typeof raw !== 'object' || raw === null) continue;
    const row = raw as Record<string, unknown>;
    const code = text(row.code);
    if (code === '') continue;
    out.push({ code, message: text(row.message) });
  }
  return out;
}

function oneAdvice(value: unknown): WizardAdvice | null {
  if (typeof value !== 'object' || value === null) return null;
  const row = value as Record<string, unknown>;
  const code = text(row.code);
  if (code === '') return null;
  return { code, message: text(row.message) };
}

export function parseWizardState(value: unknown): WizardState {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  return {
    ready: body.ready === true,
    providerReady: body.providerReady === true,
    providerAvailable: body.providerAvailable === true,
    provider: text(body.provider),
    label: text(body.label),
    model: text(body.model),
    auth: text(body.auth),
    credential: text(body.credential),
    workspace: text(body.workspace),
    workspaceExists: body.workspaceExists === true,
    workspaceWritable: body.workspaceWritable === true,
    advice: advice(body.advice),
  };
}

export function parseWizardWorkspaceCheck(value: unknown): WizardWorkspaceCheck {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  return {
    path: text(body.path),
    exists: body.exists === true,
    writable: body.writable === true,
    advice: advice(body.advice),
  };
}

export function parseWizardSmoke(value: unknown): WizardSmoke {
  const body = typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {};
  return {
    ran: body.ran === true,
    ok: body.ok === true,
    reason: text(body.reason),
    status: typeof body.status === 'number' ? body.status : 0,
    latencyMs: typeof body.latencyMs === 'number' && body.latencyMs >= 0 ? body.latencyMs : 0,
    message: text(body.message),
    advice: oneAdvice(body.advice),
  };
}
