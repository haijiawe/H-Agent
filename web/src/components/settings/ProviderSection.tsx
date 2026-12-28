// 设置页的「模型与线路」一节。
//
// 读的部分回答「现在跟谁说话、拿什么证明、出问题该看哪里」；写的部分只做四件
// 有边界的事：切到一条已有凭据的线路、给当前线路换模型（下一轮生效，不重启）、
// 给一条 API-key 线路写 key、为一条 OAuth 线路启动浏览器登录。前三类写同一份
// `config.json` 与同一个受保护的令牌文件；切线路仍要重启，只换模型是热切换。
//
// 安全边界写在类型里：写响应没有 token 字段，OAuth 轮询只拿到 URL 和用户码，
// key 输入框在提交后立刻清空。页面不提供「把令牌贴进来」的入口。

import { useEffect, useState } from 'react';
import type {
  ProviderCatalogDraftRequest,
  CustomProviderRequest,
  CustomProvidersReply,
  ModelDefaults,
  ModelSwitchReply,
  ProviderDefaultsReply,
  ProviderDefaultsRequest,
  ProviderLine,
  ProviderMutation,
  ProviderOAuthStatus,
  ProviderProbe,
  ProviderReport,
} from '../../api/providers/providers';
import type { ProviderCatalog } from '../../api/providers/models';
import { CustomProviderPanel } from './CustomProviderPanel';
import { ProviderSetupPanel } from './ProviderSetupPanel';
import { useProviderLoginPolling } from './useProviderLoginPolling';
import { t as ui } from '../../i18n';

/** The write half the settings page needs. `AgentClient` satisfies it. */
export interface ProviderWriter {
  selectProvider(provider: string, model: string, account: string): Promise<ProviderMutation>;
  /** Hot-switch the model on the running line; the next turn uses it. */
  selectModel(model: string): Promise<ModelSwitchReply>;
  setProviderKey(
    provider: string,
    key: string,
    model: string,
    account: string,
  ): Promise<ProviderMutation>;
  startProviderOAuth(
    provider: string,
    account: string,
  ): Promise<{ id: string; provider: string; account: string; state: string }>;
  providerOAuthStatus(id: string): Promise<ProviderOAuthStatus>;
  probeProvider(provider: string, model: string, account: string): Promise<ProviderProbe>;
  saveProviderDefaults(request: ProviderDefaultsRequest): Promise<ProviderDefaultsReply>;
  /** Operator-defined platforms. Optional so a read-only embed still compiles. */
  customProviders?(): Promise<CustomProvidersReply>;
  saveCustomProvider?(request: CustomProviderRequest): Promise<CustomProvidersReply>;
  deleteCustomProvider?(id: string): Promise<CustomProvidersReply>;
}

export interface ProviderSectionProps {
  report: ProviderReport | null;
  loading: boolean;
  error: string | null;
  onRetry(): void;
  /** Omit in a read-only embed; the panel then says it cannot write. */
  writer?: ProviderWriter;
  /** Live upstream `/models` catalogue for the running line. */
  catalog?: (provider: string, account: string) => Promise<ProviderCatalog>;
  /** Live `/models` for an unsaved form; it uses the form's own address/key. */
  catalogDraft?: (request: ProviderCatalogDraftRequest) => Promise<ProviderCatalog>;
}

const CATALOG_CAPABILITIES = [
  'tools',
  'vision',
  'structured-output',
  'reasoning',
  'image-output',
  'audio-input',
  'audio-output',
  'web-search',
  'prompt-caching',
] as const;

const EMPTY_DEFAULTS: ModelDefaults = {
  temperature: null,
  topP: null,
  maxOutputTokens: 0,
  reasoningEffort: '',
};

function capabilityLabel(key: string): string {
  switch (key) {
    case 'tools':
      return ui('settings.provider.catalog.cap.tools');
    case 'vision':
      return ui('settings.provider.catalog.cap.vision');
    case 'structured-output':
      return ui('settings.provider.catalog.cap.structured');
    case 'reasoning':
      return ui('settings.provider.catalog.cap.reasoning');
    case 'image-output':
      return ui('settings.provider.catalog.cap.image');
    case 'audio-input':
      return ui('settings.provider.catalog.cap.audioIn');
    case 'audio-output':
      return ui('settings.provider.catalog.cap.audioOut');
    case 'web-search':
      return ui('settings.provider.catalog.cap.web');
    case 'prompt-caching':
      return ui('settings.provider.catalog.cap.cache');
    default:
      return key;
  }
}

function catalogCapabilities(model: ProviderCatalog['models'][number]): string[] {
  const known = CATALOG_CAPABILITIES.filter((key) => model.capabilities.includes(key));
  const extra = model.capabilities.filter(
    (key) => !CATALOG_CAPABILITIES.includes(key as (typeof CATALOG_CAPABILITIES)[number]),
  );
  return [...known, ...extra];
}

function ProviderDefaults({
  model,
  api,
  initial,
  efforts,
  writer,
}: {
  model: string;
  api: string;
  initial: ModelDefaults;
  efforts: string[];
  writer?: ProviderWriter;
}) {
  const [temperature, setTemperature] = useState(
    initial.temperature === null ? '' : String(initial.temperature),
  );
  const [topP, setTopP] = useState(initial.topP === null ? '' : String(initial.topP));
  const [maxOutput, setMaxOutput] = useState(
    initial.maxOutputTokens > 0 ? String(initial.maxOutputTokens) : '',
  );
  const [effort, setEffort] = useState(initial.reasoningEffort);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);

  useEffect(() => {
    setTemperature(initial.temperature === null ? '' : String(initial.temperature));
    setTopP(initial.topP === null ? '' : String(initial.topP));
    setMaxOutput(initial.maxOutputTokens > 0 ? String(initial.maxOutputTokens) : '');
    setEffort(initial.reasoningEffort);
  }, [
    initial.temperature,
    initial.topP,
    initial.maxOutputTokens,
    initial.reasoningEffort,
    model,
  ]);

  // Only the wires that actually carry the field are offered. A catalogue that
  // declares its own levels lists those first; the OpenAI levels stay available
  // underneath, because many gateways accept the field and simply do not
  // advertise it. A saved value is always visible so it is never dropped.
  const reasoningWire = ['openai', 'openai-compatible', 'responses', 'codex'].includes(api);
  const standardEfforts = ['minimal', 'low', 'medium', 'high'];
  const levels = [
    ...efforts,
    ...standardEfforts.filter((level) => !efforts.includes(level)),
  ];
  if (effort !== '' && !levels.includes(effort)) levels.unshift(effort);
  const reasoningReady = reasoningWire && levels.length > 0;
  const effortLabel = (level: string): string => {
    const key = `settings.provider.defaults.effort.${level}`;
    const text = ui(key);
    if (text === key) return level;
    return text.trim().toLowerCase() === level.toLowerCase() ? text : `${text} · ${level}`;
  };

  const save = (clear = false): void => {
    if (writer === undefined) return;
    setBusy(true);
    setError(null);
    setStatus(null);
    let nextTemperature: number | null = null;
    let nextTopP: number | null = null;
    let nextMaxOutput = 0;
    if (!clear) {
      if (temperature.trim() !== '') {
        nextTemperature = Number(temperature);
        if (!Number.isFinite(nextTemperature) || nextTemperature < 0 || nextTemperature > 2) {
          setError(ui('settings.provider.defaults.invalidTemperature'));
          setBusy(false);
          return;
        }
      }
      if (topP.trim() !== '') {
        nextTopP = Number(topP);
        if (!Number.isFinite(nextTopP) || nextTopP < 0 || nextTopP > 1) {
          setError(ui('settings.provider.defaults.invalidTopP'));
          setBusy(false);
          return;
        }
      }
      if (maxOutput.trim() !== '') {
        nextMaxOutput = Number(maxOutput);
        if (!Number.isInteger(nextMaxOutput) || nextMaxOutput < 0) {
          setError(ui('settings.provider.defaults.invalidMaxOutput'));
          setBusy(false);
          return;
        }
      }
    }
    writer
      .saveProviderDefaults({
        provider: '',
        model,
        temperature: nextTemperature,
        topP: nextTopP,
        maxOutputTokens: nextMaxOutput,
        reasoningEffort: clear ? '' : effort,
      })
      .then((reply) => {
        const saved = reply.defaults;
        setTemperature(saved.temperature === null ? '' : String(saved.temperature));
        setTopP(saved.topP === null ? '' : String(saved.topP));
        setMaxOutput(saved.maxOutputTokens > 0 ? String(saved.maxOutputTokens) : '');
        setEffort(saved.reasoningEffort);
        setStatus(reply.message);
      })
      .catch((failure: unknown) => {
        setError(failure instanceof Error ? failure.message : String(failure));
      })
      .finally(() => setBusy(false));
  };

  return (
    <div className="settings-provider-defaults" data-testid="settings-provider-defaults">
      <div className="settings-provider-write-head">
        <h3 className="settings-group-title">{ui('settings.provider.defaults.title')}</h3>
        <p className="settings-note">{ui('settings.provider.defaults.hint', { v1: model })}</p>
      </div>
      <div className="settings-provider-defaults-grid">
        <label className="settings-provider-field">
          <span>{ui('settings.provider.defaults.temperature')}</span>
          <input
            className="settings-input settings-provider-text"
            data-testid="settings-provider-default-temperature"
            value={temperature}
            onChange={(event) => setTemperature(event.target.value)}
            placeholder={ui('settings.provider.defaults.providerDefault')}
            inputMode="decimal"
            spellCheck={false}
            autoComplete="off"
            disabled={writer === undefined || busy}
          />
        </label>
        <label className="settings-provider-field">
          <span>{ui('settings.provider.defaults.topP')}</span>
          <input
            className="settings-input settings-provider-text"
            data-testid="settings-provider-default-top-p"
            value={topP}
            onChange={(event) => setTopP(event.target.value)}
            placeholder={ui('settings.provider.defaults.providerDefault')}
            inputMode="decimal"
            spellCheck={false}
            autoComplete="off"
            disabled={writer === undefined || busy}
          />
        </label>
        <label className="settings-provider-field">
          <span>{ui('settings.provider.defaults.maxOutput')}</span>
          <input
            className="settings-input settings-provider-text"
            data-testid="settings-provider-default-max-output"
            value={maxOutput}
            onChange={(event) => setMaxOutput(event.target.value)}
            placeholder={ui('settings.provider.defaults.maxOutputPlaceholder')}
            inputMode="numeric"
            spellCheck={false}
            autoComplete="off"
            disabled={writer === undefined || busy}
          />
        </label>
        <label className="settings-provider-field">
          <span>{ui('settings.provider.defaults.reasoning')}</span>
          <select
            className="settings-input settings-provider-text"
            data-testid="settings-provider-default-reasoning"
            value={effort}
            onChange={(event) => setEffort(event.target.value)}
            disabled={writer === undefined || busy || !reasoningReady}
          >
            <option value="">{ui('settings.provider.defaults.providerDefault')}</option>
            {levels.map((level) => (
              <option value={level} key={level}>
                {effortLabel(level)}
              </option>
            ))}
          </select>
          <span className="settings-note">
            {reasoningWire
              ? efforts.length === 0
                ? ui('settings.provider.defaults.reasoningUndeclared')
                : ui('settings.provider.defaults.reasoningHint')
              : ui('settings.provider.defaults.reasoningUnsupported')}
          </span>
        </label>
      </div>
      {error === null ? null : (
        <p className="settings-note settings-provider-error" role="alert">
          {error}
        </p>
      )}
      {status === null ? null : (
        <p className="settings-note settings-provider-defaults-status" role="status">
          {status}
        </p>
      )}
      {writer === undefined ? (
        <p className="settings-note">{ui('settings.provider.readonly')}</p>
      ) : (
        <div className="settings-provider-defaults-actions">
          <button
            type="button"
            className="button"
            data-testid="settings-provider-default-save"
            onClick={() => save()}
            disabled={busy || model.trim() === ''}
          >
            {busy ? ui('settings.provider.defaults.saving') : ui('settings.provider.defaults.save')}
          </button>
          <button
            type="button"
            className="button button-ghost"
            data-testid="settings-provider-default-clear"
            onClick={() => save(true)}
            disabled={busy || model.trim() === ''}
          >
            {ui('settings.provider.defaults.clear')}
          </button>
        </div>
      )}
    </div>
  );
}

interface CatalogTarget {
  key: string;
  provider: string;
  account: string;
  label: string;
  running: boolean;
}

function catalogTargetKey(provider: string, account: string): string {
  return `${provider}\u001f${account}`;
}

function catalogTargets(
  lines: ProviderLine[],
  runningProvider: string,
  runningAccount: string,
): CatalogTarget[] {
  const targets: CatalogTarget[] = [];
  const seen = new Set<string>();
  const push = (provider: string, account: string, label: string): void => {
    const key = catalogTargetKey(provider, account);
    if (seen.has(key)) return;
    seen.add(key);
    targets.push({
      key,
      provider,
      account,
      label,
      running: provider === runningProvider && account === runningAccount,
    });
  };

  // 正在运行的线路与账号永远排第一，即使快照里暂时还没有它的账号列表。
  const runningLine = lines.find((line) => line.id === runningProvider);
  push(
    runningProvider,
    runningAccount,
    `${runningLine?.label || runningProvider || ui('settings.provider.unknown')} · ${accountLabel(runningAccount)}`,
  );
  for (const line of lines) {
    const accounts =
      line.accounts.length > 0
        ? line.accounts
        : [{ id: '', label: '', active: false }];
    for (const account of accounts) {
      push(
        line.id,
        account.id,
        `${line.label || line.id} · ${accountLabel(account.id)}`,
      );
    }
  }
  return targets;
}

function ProviderCatalog({
  load,
  lines,
  runningProvider,
  runningAccount,
  configured,
  onPick,
  defaults,
  api,
  writer,
}: {
  load: (provider: string, account: string) => Promise<ProviderCatalog>;
  lines: ProviderLine[];
  runningProvider: string;
  runningAccount: string;
  configured: string;
  onPick: (model: string) => void;
  defaults: ModelDefaults;
  api: string;
  writer?: ProviderWriter;
}) {
  const runningKey = catalogTargetKey(runningProvider, runningAccount);
  const targets = catalogTargets(lines, runningProvider, runningAccount);
  const [target, setTarget] = useState(runningKey);
  const [report, setReport] = useState<ProviderCatalog | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState('all');
  const [picked, setPicked] = useState('');
  const selected = targets.find((item) => item.key === target) ?? {
    key: runningKey,
    provider: runningProvider,
    account: runningAccount,
    label: '',
    running: true,
  };
  const isRunning = selected.running;

  useEffect(() => {
    setTarget(runningKey);
    setReport(null);
    setError(null);
    setPicked('');
    setQuery('');
    setFilter('all');
  }, [runningKey]);

  const chooseTarget = (key: string): void => {
    setTarget(key);
    setReport(null);
    setError(null);
    setPicked('');
    setQuery('');
    setFilter('all');
  };

  const run = (): void => {
    setBusy(true);
    setError(null);
    setPicked('');
    load(selected.provider, selected.account)
      .then(setReport)
      .catch((failure: unknown) => {
        setError(failure instanceof Error ? failure.message : String(failure));
      })
      .finally(() => setBusy(false));
  };

  const rows = report?.models ?? [];
  const isConfigured = (row: (typeof rows)[number]): boolean =>
    isRunning && configured !== '' ? row.id === configured : row.configured;
  const current = rows.find(isConfigured);
  const efforts = isRunning ? current?.reasoningEfforts ?? [] : [];
  const search = query.trim().toLowerCase();
  const visible = rows.filter((row) => {
    if (
      search !== '' &&
      !`${row.id} ${row.name}`.toLowerCase().includes(search)
    ) {
      return false;
    }
    if (filter === 'all') return true;
    return row.capabilities.includes(filter);
  });
  const hasCapability = (key: string): boolean =>
    rows.some((row) => row.capabilities.includes(key));

  return (
    <section
      className="settings-provider-block settings-provider-catalog"
      aria-labelledby="settings-provider-catalog-title"
    >
      <div className="settings-provider-catalog-head">
        <div>
          <h3 className="settings-group-title" id="settings-provider-catalog-title">
            {ui('settings.provider.catalog.title')}
          </h3>
          <p className="settings-note">{ui('settings.provider.catalog.hint')}</p>
        </div>
        <button
          type="button"
          className="button"
          data-testid="settings-provider-catalog"
          onClick={run}
          disabled={busy}
        >
          {busy
            ? ui('settings.provider.catalog.loading')
            : report === null
              ? ui('settings.provider.catalog.fetch')
              : ui('settings.provider.catalog.reload')}
        </button>
      </div>

      <label className="settings-provider-field settings-provider-catalog-target">
        <span>{ui('settings.provider.catalog.target')}</span>
        <select
          className="settings-input settings-provider-text"
          data-testid="settings-provider-catalog-target"
          value={selected.key}
          onChange={(event) => chooseTarget(event.target.value)}
          disabled={busy || targets.length <= 1}
        >
          {targets.map((item) => (
            <option key={item.key} value={item.key}>
              {item.label}
            </option>
          ))}
        </select>
        {isRunning ? null : (
          <span className="settings-note">{ui('settings.provider.catalog.readOnly')}</span>
        )}
      </label>

      {error === null ? null : (
        <p className="settings-callout settings-provider-error" role="alert">
          {ui('settings.provider.catalog.failed')}: {error}
        </p>
      )}

      {report === null ? (
        <p className="settings-note">{ui('settings.provider.catalog.idle')}</p>
      ) : (
        <>
          <div
            className={`settings-provider-catalog-summary${
              report.ok ? '' : ' is-error'
            }`}
            role="status"
            data-testid="settings-provider-catalog-summary"
          >
            <span
              className={`settings-badge ${
                report.ok ? 'settings-badge-accent' : 'settings-badge-error'
              }`}
            >
              {report.ok
                ? ui('settings.provider.catalog.ok')
                : ui('settings.provider.catalog.failed')}
            </span>
            <span>{report.message}</span>
            {report.status > 0 ? (
              <span className="muted">
                {ui('settings.provider.catalog.status', {
                  v1: String(report.status),
                  v2: String(report.latencyMs),
                })}
              </span>
            ) : null}
          </div>

          {report.ok && rows.length === 0 ? (
            <p className="settings-note" data-testid="settings-provider-catalog-empty">
              {ui('settings.provider.catalog.empty')}
            </p>
          ) : null}

          {rows.length > 0 ? (
            <>
              <div className="settings-provider-catalog-tools">
                <input
                  className="settings-input settings-provider-catalog-search"
                  data-testid="settings-provider-catalog-search"
                  value={query}
                  onChange={(event) => setQuery(event.target.value)}
                  placeholder={ui('settings.provider.catalog.search')}
                  spellCheck={false}
                  autoComplete="off"
                  aria-label={ui('settings.provider.catalog.search')}
                />
                <div className="settings-provider-catalog-filters" role="group">
                  <button
                    type="button"
                    className={`settings-provider-filter${filter === 'all' ? ' is-active' : ''}`}
                    onClick={() => setFilter('all')}
                  >
                    {ui('settings.provider.catalog.filterAll', {
                      v1: String(rows.length),
                    })}
                  </button>
                  {hasCapability('reasoning') ? (
                    <button
                      type="button"
                      className={`settings-provider-filter${
                        filter === 'reasoning' ? ' is-active' : ''
                      }`}
                      onClick={() => setFilter('reasoning')}
                    >
                      {ui('settings.provider.catalog.cap.reasoning')}
                    </button>
                  ) : null}
                  {hasCapability('tools') ? (
                    <button
                      type="button"
                      className={`settings-provider-filter${filter === 'tools' ? ' is-active' : ''}`}
                      onClick={() => setFilter('tools')}
                    >
                      {ui('settings.provider.catalog.cap.tools')}
                    </button>
                  ) : null}
                  {hasCapability('vision') ? (
                    <button
                      type="button"
                      className={`settings-provider-filter${
                        filter === 'vision' ? ' is-active' : ''
                      }`}
                      onClick={() => setFilter('vision')}
                    >
                      {ui('settings.provider.catalog.cap.vision')}
                    </button>
                  ) : null}
                </div>
              </div>

              {picked === '' ? null : (
                <p className="settings-note settings-provider-catalog-picked" role="status">
                  {ui('settings.provider.catalog.picked', { v1: picked })}
                </p>
              )}

              {visible.length === 0 ? (
                <p className="settings-note">{ui('settings.provider.catalog.noMatch')}</p>
              ) : (
                <ul className="settings-model-list" data-testid="settings-provider-catalog-models">
                  {visible.map((row) => {
                    const caps = catalogCapabilities(row);
                    const isCurrent = isConfigured(row);
                    return (
                      <li
                        className={`settings-model-card${isCurrent ? ' is-current' : ''}`}
                        key={row.id}
                        data-testid={`settings-provider-catalog-model-${row.id}`}
                      >
                        <div className="settings-model-card-head">
                          <code className="settings-model-id">{row.id}</code>
                          {isCurrent ? (
                            <span className="settings-badge settings-badge-accent">
                              {ui('settings.provider.catalog.current')}
                            </span>
                          ) : null}
                          {isCurrent || !isRunning ? null : (
                            <button
                              type="button"
                              className="button button-ghost settings-model-pick"
                              onClick={() => {
                                onPick(row.id);
                                setPicked(row.id);
                              }}
                            >
                              {ui('settings.provider.catalog.use')}
                            </button>
                          )}
                        </div>
                        {row.name === '' ? null : (
                          <p className="settings-model-name">{row.name}</p>
                        )}
                        <div className="settings-model-meta">
                          <span>
                            {ui('settings.provider.catalog.context')}{' '}
                            <strong>{tokenCount(row.contextWindowTokens)}</strong>
                          </span>
                          <span>
                            {ui('settings.provider.catalog.maxOutput')}{' '}
                            <strong>{tokenCount(row.maxOutputTokens)}</strong>
                          </span>
                        </div>
                        <div className="settings-model-caps">
                          {caps.length === 0 ? (
                            <span className="settings-model-unknown">
                              {ui('settings.provider.catalog.capUnknown')}
                            </span>
                          ) : (
                            caps.map((cap) => (
                              <span className="settings-model-cap" key={cap}>
                                {capabilityLabel(cap)}
                              </span>
                            ))
                          )}
                        </div>
                        {row.reasoning ? (
                          <p className="settings-model-reasoning">
                            {ui('settings.provider.catalog.reasoning')}{' '}
                            {row.reasoningEfforts.length === 0 ? (
                              <span className="settings-model-unknown">
                                {ui('settings.provider.catalog.reasoningUnknown')}
                              </span>
                            ) : (
                              row.reasoningEfforts.map((effort) => (
                                <span className="settings-model-effort" key={effort}>
                                  {effort}
                                </span>
                              ))
                            )}
                          </p>
                        ) : null}
                      </li>
                    );
                  })}
                </ul>
              )}
              {report.truncated ? (
                <p className="settings-note">{ui('settings.provider.catalog.truncated')}</p>
              ) : null}
            </>
          ) : null}

          <p className="settings-note settings-provider-catalog-note">
            {ui('settings.provider.catalog.note')}
          </p>
        </>
      )}

      <ProviderDefaults
        model={configured}
        api={api}
        initial={defaults}
        efforts={efforts}
        writer={writer}
      />
    </section>
  );
}

function authLabel(value: string): string {
  switch (value) {
    case 'oauth':
      return ui('settings.provider.auth.oauth');
    case 'api-key':
      return ui('settings.provider.auth.apiKey');
    case 'workbuddy':
      return ui('settings.provider.auth.workbuddy');
    case 'primary':
      return ui('settings.provider.auth.primary');
    default:
      return value === '' ? ui('settings.provider.unknown') : value;
  }
}

function credentialLabel(value: string): string {
  switch (value) {
    case 'token-file':
      return ui('settings.provider.credential.tokenFile');
    case 'environment':
    case 'global-environment':
      return ui('settings.provider.credential.environment');
    case 'plugin':
      return ui('settings.provider.credential.plugin');
    case 'missing':
      return ui('settings.provider.credential.missing');
    case 'inherited':
      return ui('settings.provider.inherit');
    default:
      return value === '' ? ui('settings.provider.unknown') : value;
  }
}

function endpointLabel(value: string): string {
  return value === '' ? ui('settings.provider.endpointDynamic') : value;
}

function protocolLabel(value: string): string {
  return value === '' ? ui('settings.provider.unknown') : value;
}

function tokenCount(value: number): string {
  return value > 0 ? value.toLocaleString('en-US') : ui('settings.provider.unknown');
}

function startupTokenCount(value: number): string {
  return value > 0 ? value.toLocaleString('en-US') : ui('settings.provider.notProbed');
}

function messageOf(error: unknown, fallback: string): string {
  return error instanceof Error && error.message !== '' ? error.message : fallback;
}

function loginStateLabel(state: string): string {
  switch (state) {
    case 'starting':
      return ui('settings.provider.oauth.starting');
    case 'waiting':
      return ui('settings.provider.oauth.waiting');
    case 'done':
      return ui('settings.provider.oauth.done');
    case 'failed':
      return ui('settings.provider.oauth.failed');
    default:
      return state;
  }
}

function isOAuthLine(line: ProviderLine): boolean {
  return line.auth === 'oauth' || line.auth === 'workbuddy';
}

function accountLabel(id: string): string {
  return id === '' ? ui('settings.provider.account.default') : id;
}

/** One provider card. Callers own the read fetch; writes live here. */
export function ProviderSection({
  report,
  loading,
  error,
  onRetry,
  writer,
  catalog,
  catalogDraft,
}: ProviderSectionProps) {
  const [model, setModel] = useState('');
  const [liveModel, setLiveModel] = useState(report?.model ?? '');
  const [account, setAccount] = useState('');
  const [notice, setNotice] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [busy, setBusy] = useState('');
  const [login, setLogin] = useState<ProviderOAuthStatus | null>(null);
  const [probe, setProbe] = useState<ProviderProbe | null>(null);
  const [probeError, setProbeError] = useState<string | null>(null);
  const [setupLine, setSetupLine] = useState<ProviderLine | null>(null);
  const [customEditing, setCustomEditing] = useState(false);

  useEffect(() => {
    setModel(report?.model ?? '');
    setLiveModel(report?.model ?? '');
  }, [report?.model, report?.provider]);

  useEffect(() => {
    // A new snapshot names the account the process started with. Do not reset
    // on every poll of the same line: the operator may be typing a new name.
    setAccount(report?.account ?? '');
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [report?.provider]);

  // 只显示已经配置过凭据的线路。编译期目录里还有几十条订阅套餐，但它们没有
  // 账号时只是候选目录，不应该把设置页变成一张平台清单；用户清空订阅后，这里
  // 只留下真正可用的线路和自定义平台。
  const visibleLines = (report?.lines ?? []).filter(
    (line) => line.accounts.length > 0 || line.active,
  );
  const showBuiltin = visibleLines.length > 0;
  const oauthLines = visibleLines.filter(isOAuthLine);

  useProviderLoginPolling(writer, login, setLogin, setNotice, setFailure);

  if (loading && report === null) {
    return (
      <p className="settings-note" data-testid="settings-provider-loading">
        {ui('settings.provider.loading')}
      </p>
    );
  }
  if (report === null) {
    return (
      <div className="settings-readonly" data-testid="settings-provider-error">
        <p className="settings-note">{error ?? ui('settings.provider.error')}</p>
        <button type="button" className="button button-ghost" onClick={onRetry}>
          {ui('settings.provider.retry')}
        </button>
      </div>
    );
  }
  if (!report.available) {
    return (
      <p className="settings-callout" data-testid="settings-provider-unavailable">
        {ui('settings.provider.unavailable')}
      </p>
    );
  }

  if (setupLine !== null) {
    return (
      <ProviderSetupPanel
        target={{
          kind: 'builtin',
          line: setupLine,
          currentModel: liveModel,
          credential: setupLine.active
            ? report.credential
            : setupLine.accounts.length > 0
              ? 'token-file'
              : 'missing',
          accountSeparated: report.accountSeparated,
          account,
        }}
        writer={writer}
        catalogDraft={catalogDraft}
        onBack={() => setSetupLine(null)}
        onSaved={(message) => {
          setSetupLine(null);
          setNotice(message);
          setFailure(null);
        }}
      />
    );
  }

  const disabled = busy !== '';

  async function switchLine(line: ProviderLine, targetAccount = account) {
    if (writer === undefined) return;
    setBusy(`select:${line.id}:${targetAccount}`);
    setNotice(null);
    setFailure(null);
    try {
      const result = await writer.selectProvider(
        line.id,
        model.trim(),
        targetAccount.trim(),
      );
      setNotice(result.message || ui('settings.provider.written'));
    } catch (writeError) {
      setFailure(messageOf(writeError, ui('settings.provider.writeFailed')));
    } finally {
      setBusy('');
    }
  }

  async function applyModel() {
    if (writer === undefined) return;
    const next = model.trim();
    if (next === '') return;
    setBusy('model');
    setNotice(null);
    setFailure(null);
    try {
      const result = await writer.selectModel(next);
      setLiveModel(result.model);
      setModel(result.model);
      setNotice(ui('settings.provider.model.applied', { v1: result.model }));
    } catch (writeError) {
      setFailure(messageOf(writeError, ui('settings.provider.writeFailed')));
    } finally {
      setBusy('');
    }
  }

  async function runProbe() {
    if (writer === undefined) return;
    setBusy('probe');
    setProbe(null);
    setProbeError(null);
    setNotice(null);
    setFailure(null);
    try {
      const result = await writer.probeProvider('', model.trim(), account.trim());
      setProbe(result);
    } catch (probeFailure) {
      setProbeError(messageOf(probeFailure, ui('settings.provider.probe.failed')));
    } finally {
      setBusy('');
    }
  }

  async function beginLogin(line: ProviderLine) {    if (writer === undefined) return;
    setBusy(`oauth:${line.id}:${account}`);
    setNotice(null);
    setFailure(null);
    setLogin(null);
    try {
      const start = await writer.startProviderOAuth(line.id, account.trim());
      setLogin({
        id: start.id,
        provider: start.provider,
        account: start.account,
        state: start.state,
        url: '',
        code: '',
        message: '',
      });
      // The command prints its URL on the thread's first line; read it once now
      // instead of making the operator wait for the first poll tick.
      try {
        const status = await writer.providerOAuthStatus(start.id);
        setLogin(status);
        if (status.state === 'done') {
          setNotice(status.message || ui('settings.provider.oauth.done'));
        } else if (status.state === 'failed') {
          setFailure(status.message || ui('settings.provider.oauth.failed'));
        }
      } catch {
        // The polling effect owns the retry; a first read that arrives before
        // the login has written anything is not a failure.
      }
    } catch (loginError) {
      setFailure(messageOf(loginError, ui('settings.provider.oauth.failed')));
    } finally {
      setBusy('');
    }
  }

  return (
    <div
      className={`settings-provider${customEditing ? ' is-custom-editing' : ''}`}
      data-testid="settings-provider"
    >
      {showBuiltin ? (
        <div className="settings-provider-head">
          <div>
            <h3 className="settings-provider-name">{report.label || report.provider}</h3>
            <p className="settings-provider-id">{report.provider}</p>
          </div>
          <span className="settings-badge settings-badge-accent">{ui('settings.provider.running')}</span>
        </div>
      ) : null}

      {error !== null ? (
        <p className="settings-note settings-provider-error" role="status">
          {error}
        </p>
      ) : null}

      {showBuiltin ? (
        <dl className="settings-kv settings-provider-facts">
          <dt>{ui('settings.provider.model')}</dt>
          <dd>{liveModel || ui('settings.provider.unknown')}</dd>
          <dt>{ui('settings.provider.api')}</dt>
          <dd>{protocolLabel(report.api)}</dd>
          <dt>{ui('settings.provider.endpoint')}</dt>
          <dd>{endpointLabel(report.endpoint)}</dd>
          <dt>{ui('settings.provider.auth')}</dt>
          <dd>{authLabel(report.auth)}</dd>
          <dt>{ui('settings.provider.account')}</dt>
          <dd data-testid="settings-provider-account-current">
            {accountLabel(report.account)}
          </dd>
          <dt>{ui('settings.provider.credential')}</dt>
          <dd>{credentialLabel(report.credential)}</dd>
          <dt>{ui('settings.provider.context')}</dt>
          <dd>{startupTokenCount(report.contextWindowTokens)}</dd>
          <dt>{ui('settings.provider.maxOutput')}</dt>
          <dd>{startupTokenCount(report.maxOutputTokens)}</dd>
        </dl>
      ) : null}

      {showBuiltin && catalog !== undefined ? (
        <ProviderCatalog
          load={catalog}
          lines={visibleLines}
          runningProvider={report.provider}
          runningAccount={report.account}
          configured={liveModel}
          onPick={setModel}
          defaults={liveModel === report.model ? report.defaults : EMPTY_DEFAULTS}
          api={report.api}
          writer={writer}
        />
      ) : null}

      {showBuiltin ? (
        <section className="settings-provider-block" aria-labelledby="settings-provider-probe-title">
          <h3 className="settings-group-title" id="settings-provider-probe-title">
            {ui('settings.provider.probe')}
          </h3>
          <p className="settings-note">{ui('settings.provider.probe.hint')}</p>
          {writer === undefined ? (
            <p className="settings-note">{ui('settings.provider.readonly')}</p>
          ) : (
            <div className="settings-provider-probe">
              <button
                type="button"
                className="button"
                data-testid="settings-provider-probe"
                disabled={busy !== ''}
                onClick={() => {
                  void runProbe();
                }}
              >
                {busy === 'probe' ? ui('settings.provider.probe.running') : ui('settings.provider.probe.run')}
              </button>
              {probeError !== null ? (
                <p className="settings-note settings-provider-error" role="alert">
                  {ui('settings.provider.probe.failed')}: {probeError}
                </p>
              ) : null}
              {probe !== null ? (
                <p
                  className={`settings-note settings-provider-probe-result${
                    probe.ok ? ' is-ok' : ' is-error'
                  }`}
                  role="status"
                  data-testid="settings-provider-probe-result"
                >
                  <strong>{probe.ok ? ui('settings.provider.probe.ok') : ui('settings.provider.probe.failed')}</strong>
                  {' · '}
                  {ui('settings.provider.probe.status', {
                    v1: String(probe.status),
                    v2: String(probe.latencyMs),
                  })}
                  {probe.message === '' ? null : ` · ${probe.message}`}
                </p>
              ) : null}
            </div>
          )}
        </section>
      ) : null}

      {showBuiltin ? (
        <section className="settings-provider-block" aria-labelledby="settings-provider-fallback-title">
          <h3 className="settings-group-title" id="settings-provider-fallback-title">
            {ui('settings.provider.fallback')}
          </h3>
          {report.fallback.length === 0 ? (
            <p className="settings-note">{ui('settings.provider.noFallback')}</p>
          ) : (
            <ul className="settings-list">
              {report.fallback.map((route, index) => (
                <li className="settings-list-item" key={`${route.name}-${index}`}>
                  <strong>{route.name}</strong>
                  <span>{route.provider}</span>
                  <span className="settings-list-detail">{route.model || ui('settings.provider.inherit')}</span>
                  <span className="settings-list-detail">{endpointLabel(route.endpoint)}</span>
                  <span className="settings-list-detail">
                    {authLabel(route.auth)} · {credentialLabel(route.credential)}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </section>
      ) : null}

      {!showBuiltin ? null : writer === undefined ? (
        <p className="settings-callout" data-testid="settings-provider-readonly">
          {ui('settings.provider.readonly')}
        </p>
      ) : (
        <>
          <section
            className="settings-provider-write"
            data-testid="settings-provider-switch"
            aria-labelledby="settings-provider-switch-title"
          >
            <div className="settings-provider-write-head">
              <h3 className="settings-group-title" id="settings-provider-switch-title">
                {ui('settings.provider.switch')}
              </h3>
              <p className="settings-note">{ui('settings.provider.switch.hint')}</p>
            </div>
            <div className="settings-provider-field">
              <label htmlFor="settings-provider-model">{ui('settings.provider.model')}</label>
              <span className="settings-provider-model-row">
                <input
                  id="settings-provider-model"
                  className="settings-input settings-provider-text"
                  data-testid="settings-provider-model"
                  value={model}
                  onChange={(event) => setModel(event.target.value)}
                  placeholder={liveModel}
                  spellCheck={false}
                  autoComplete="off"
                />
                <button
                  type="button"
                  className="button button-ghost"
                  data-testid="settings-provider-apply-model"
                  disabled={disabled || model.trim() === '' || model.trim() === liveModel}
                  onClick={() => {
                    void applyModel();
                  }}
                >
                  {busy === 'model'
                    ? ui('settings.provider.model.applying')
                    : ui('settings.provider.model.apply')}
                </button>
              </span>
            </div>
            <label className="settings-provider-field">
              <span>{ui('settings.provider.account')}</span>
              <input
                className="settings-input settings-provider-text"
                data-testid="settings-provider-account"
                value={account}
                onChange={(event) => setAccount(event.target.value)}
                placeholder={ui('settings.provider.account.placeholder')}
                spellCheck={false}
                autoComplete="off"
                disabled={disabled || !report.accountSeparated}
              />
              <span className="settings-note">
                {report.accountSeparated
                  ? ui('settings.provider.account.hint')
                  : ui('settings.provider.account.fixed')}
              </span>
            </label>

            {customEditing || visibleLines.length === 0 ? null : (
            <div data-testid="settings-provider-lines">
              <h3 className="settings-group-title">{ui('settings.provider.catalog')}</h3>
              <div className="settings-provider-lines">
                {visibleLines.map((line) => (
                    <article
                      className={`settings-provider-line-card${line.active ? ' is-active' : ''}`}
                      key={line.id}
                      data-testid={`settings-provider-line-${line.id}`}
                    >
                      <header className="settings-provider-line-head">
                        <span className="settings-provider-line-mark" aria-hidden="true">
                          {(line.label || line.id).slice(0, 1).toUpperCase()}
                        </span>
                        <span className="settings-provider-line-identity">
                          <span className="settings-provider-line-name">
                            {line.label || line.id}
                          </span>
                          <code className="settings-provider-line-id">{line.id}</code>
                        </span>
                        {line.active ? (
                          <span className="settings-badge settings-badge-accent">
                            {ui('settings.provider.current')}
                          </span>
                        ) : null}
                        <span className="settings-provider-line-actions">
                          {line.auth === 'api-key' ? (
                            <button
                              type="button"
                              className="button button-ghost"
                              data-testid={`settings-provider-configure-${line.id}`}
                              disabled={disabled}
                              onClick={() => setSetupLine(line)}
                            >
                              {line.accounts.length === 0
                                ? ui('settings.provider.line.initialize')
                                : ui('settings.provider.line.configure')}
                            </button>
                          ) : null}
                          {line.active ? null : (
                            <button
                              type="button"
                              className="button button-ghost"
                              data-testid={`settings-provider-switch-${line.id}`}
                              disabled={disabled}
                              onClick={() => {
                                void switchLine(line);
                              }}
                            >
                              {busy.startsWith(`select:${line.id}:`)
                                ? ui('settings.provider.switching')
                                : ui('settings.provider.switch.action')}
                            </button>
                          )}
                          {isOAuthLine(line) ? (
                            <button
                              type="button"
                              className="button button-ghost"
                              data-testid={`settings-provider-oauth-${line.id}`}
                              disabled={disabled}
                              onClick={() => {
                                void beginLogin(line);
                              }}
                            >
                              {busy.startsWith(`oauth:${line.id}:`)
                                ? ui('settings.provider.oauth.starting')
                                : ui('settings.provider.oauth.login')}
                            </button>
                          ) : null}
                        </span>
                      </header>
                      <dl className="settings-provider-line-facts">
                        <div>
                          <dt>{ui('settings.provider.api')}</dt>
                          <dd>{protocolLabel(line.api)}</dd>
                        </div>
                        <div>
                          <dt>{ui('settings.provider.endpoint')}</dt>
                          <dd title={endpointLabel(line.endpoint)}>{endpointLabel(line.endpoint)}</dd>
                        </div>
                        <div>
                          <dt>{ui('settings.provider.auth')}</dt>
                          <dd>{authLabel(line.auth)}</dd>
                        </div>
                      </dl>
                      {line.accounts.length > 0 ? (
                        <div className="settings-provider-line-accounts">
                          <span className="settings-provider-line-accounts-label">
                            {ui('settings.provider.account')}
                          </span>
                          <span className="settings-provider-accounts">
                            {line.accounts.map((stored) => (
                              <button
                                type="button"
                                className={`settings-provider-account${
                                  stored.active ? ' is-active' : ''
                                }`}
                                data-testid={`settings-provider-account-${line.id}-${
                                  stored.id === '' ? 'default' : stored.id
                                }`}
                                key={stored.id === '' ? 'default' : stored.id}
                                disabled={disabled || (line.active && stored.active)}
                                onClick={() => {
                                  setAccount(stored.id);
                                  void switchLine(line, stored.id);
                                }}
                              >
                                {accountLabel(stored.id)}
                              </button>
                            ))}
                          </span>
                        </div>
                      ) : null}
                    </article>
                  ))}
                </div>
            </div>
            )}
          </section>

          {oauthLines.length > 0 ? (
            <section
              className="settings-provider-write"
              data-testid="settings-provider-oauth"
              aria-labelledby="settings-provider-oauth-title"
            >
              <h3 className="settings-group-title" id="settings-provider-oauth-title">
                {ui('settings.provider.oauth.title')}
              </h3>
              <p className="settings-note">{ui('settings.provider.oauth.hint')}</p>
              <label className="settings-provider-field">
                <span>{ui('settings.provider.account')}</span>
                <input
                  className="settings-input settings-provider-text"
                  data-testid="settings-provider-oauth-account"
                  value={account}
                  onChange={(event) => setAccount(event.target.value)}
                  placeholder={ui('settings.provider.account.placeholder')}
                  spellCheck={false}
                  autoComplete="off"
                  disabled={disabled || !report.accountSeparated}
                />
              </label>
              {login !== null ? (
                <div className="settings-provider-login" data-testid="settings-provider-oauth-status">
                  <p className="settings-note">
                    {loginStateLabel(login.state)}
                    {` · ${accountLabel(login.account)}`}
                    {login.message !== '' ? ` · ${login.message}` : ''}
                  </p>
                  {login.url !== '' ? (
                    <a
                      className="settings-provider-login-link"
                      href={login.url}
                      target="_blank"
                      rel="noreferrer"
                    >
                      {ui('settings.provider.oauth.open')}
                    </a>
                  ) : null}
                  {login.code !== '' ? (
                    <p className="settings-provider-login-code">
                      {ui('settings.provider.oauth.code')} <code>{login.code}</code>
                    </p>
                  ) : null}
                </div>
              ) : null}
            </section>
          ) : null}

          {notice !== null ? (
            <p className="settings-callout" data-testid="settings-provider-notice" role="status">
              {notice}
            </p>
          ) : null}
          {failure !== null ? (
            <p className="settings-callout settings-provider-error" data-testid="settings-provider-write-error" role="alert">
              {failure}
            </p>
          ) : null}
          <p className="settings-note">{ui('settings.provider.write.note')}</p>
        </>
      )}

      <CustomProviderPanel
        writer={writer}
        catalogDraft={catalogDraft}
        onEditingChange={setCustomEditing}
      />

      {showBuiltin ? <p className="settings-note">{ui('settings.provider.note')}</p> : null}
    </div>
  );
}
