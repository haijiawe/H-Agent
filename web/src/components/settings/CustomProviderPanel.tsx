// 运维自定义模型平台。内置线路是编译期目录，这里管理的是 config.json 里
// `customProviders` 的运营商数据：稳定的小写 id、端点、协议、模型和凭据来源。
//
// 三条边界：
//   * id 创建后不可改。它进入请求、会话和令牌文件名，改名会让旧凭据失联。
//   * 页面从不回显 key。保存后输入框立即清空，列表只显示 `token-file` /
//     `environment` / `missing` 这类来源。
//   * 新增/编辑是独立面板，不挤在卡片列表里；模型获取在面板内完成，保存前
//     只更新草稿。

import { useEffect, useState } from 'react';
import type { ProviderCatalog } from '../../api/providers/models';
import type {
  CustomProvider,
  CustomProvidersReply,
  ProviderCatalogDraftRequest,
  ProviderOAuthStatus,
  ProviderProbe,
} from '../../api/providers/providers';
import type { ProviderWriter } from './ProviderSection';
import { ProviderSetupPanel } from './ProviderSetupPanel';
import { t as ui } from '../../i18n';

function credentialText(value: string): string {
  switch (value) {
    case 'token-file':
      return ui('settings.provider.credential.tokenFile');
    case 'environment':
    case 'global-environment':
      return ui('settings.provider.credential.environment');
    case 'plugin':
      return ui('settings.provider.credential.plugin');
    default:
      return ui('settings.provider.credential.missing');
  }
}

function loginStateLabel(state: string): string {
  switch (state) {
    case 'starting':
      return ui('settings.provider.oauth.starting');
    case 'waiting':
      return ui('settings.provider.oauth.waiting');
    case 'done':
      return ui('settings.provider.oauth.done');
    default:
      return ui('settings.provider.oauth.failed');
  }
}

function messageOf(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message.trim() !== '') return error.message;
  if (typeof error === 'string' && error.trim() !== '') return error;
  return fallback;
}

function hostOf(url: string): string {
  const value = url.trim();
  if (value === '') return '';
  try {
    return new URL(value).host;
  } catch {
    return value.replace(/^[a-z]+:\/\//i, '').split('/')[0] ?? value;
  }
}

function protocolLabel(value: string): string {
  switch (value) {
    case 'openai':
      return ui('settings.custom.protocol.openai');
    case 'responses':
      return ui('settings.custom.protocol.responses');
    case 'anthropic':
      return ui('settings.custom.protocol.anthropic');
    default:
      return value;
  }
}

export interface CustomProviderPanelProps {
  writer?: ProviderWriter;
  catalogDraft?: (request: ProviderCatalogDraftRequest) => Promise<ProviderCatalog>;
  /** Tell the section to hide the built-in catalogue while the setup page is open. */
  onEditingChange?: (editing: boolean) => void;
}

export function CustomProviderPanel({
  writer,
  catalogDraft,
  onEditingChange,
}: CustomProviderPanelProps) {
  const [providers, setProviders] = useState<CustomProvider[]>([]);
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [busy, setBusy] = useState('');
  const [confirming, setConfirming] = useState<string | null>(null);
  const [probes, setProbes] = useState<Record<string, ProviderProbe>>({});
  const [probeErrors, setProbeErrors] = useState<Record<string, string>>({});
  const [login, setLogin] = useState<ProviderOAuthStatus | null>(null);

  const writable =
    writer !== undefined &&
    writer.customProviders !== undefined &&
    writer.saveCustomProvider !== undefined &&
    writer.deleteCustomProvider !== undefined;

  // Plugin-managed platforms own their OAuth/account pool; the host only polls
  // the job started through /api/providers/oauth and shows its instructions.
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

  async function beginLogin(provider: CustomProvider): Promise<void> {
    if (writer === undefined) return;
    setBusy(`oauth:${provider.id}`);
    setNotice(null);
    setFailure(null);
    setLogin(null);
    try {
      const start = await writer.startProviderOAuth(provider.id, '');
      setLogin({
        id: start.id,
        provider: start.provider,
        account: start.account,
        state: start.state,
        url: '',
        code: '',
        message: '',
      });
      try {
        const status = await writer.providerOAuthStatus(start.id);
        setLogin(status);
        if (status.state === 'failed') {
          setFailure(status.message || ui('settings.provider.oauth.failed'));
        }
      } catch {
        // The polling effect owns the retry; an empty first read is not fatal.
      }
    } catch (loginError) {
      setFailure(messageOf(loginError, ui('settings.provider.oauth.failed')));
    } finally {
      setBusy('');
    }
  }

  useEffect(() => {
    onEditingChange?.(editing !== null);
  }, [editing, onEditingChange]);

  useEffect(() => {
    if (writer === undefined || writer.customProviders === undefined) return;
    let live = true;
    setLoading(true);
    writer.customProviders().then(
      (reply) => {
        if (!live) return;
        setProviders(reply.providers);
        setFailure(null);
      },
      (error: unknown) => {
        if (!live) return;
        setFailure(messageOf(error, ui('settings.custom.loadFailed')));
      },
    ).finally(() => {
      if (live) setLoading(false);
    });
    return () => {
      live = false;
    };
  }, [writer]);

  const openNew = (): void => {
    setEditing('');
    setNotice(null);
    setFailure(null);
  };

  const openEdit = (provider: CustomProvider): void => {
    setEditing(provider.id);
    setNotice(null);
    setFailure(null);
  };

  const tabs = (
    <div className="settings-model-tabs" role="tablist" aria-label={ui('settings.custom.tabsLabel')}>
      <button
        type="button"
        role="tab"
        aria-selected={editing === null}
        className={`settings-model-tab${editing === null ? ' is-active' : ''}`}
        data-testid={
          editing === null ? 'settings-provider-tab-providers' : 'settings-provider-setup-back'
        }
        onClick={() => {
          setEditing(null);
          setNotice(null);
          setFailure(null);
        }}
      >
        {ui('settings.custom.tabProviders')}
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={editing !== null}
        className={`settings-model-tab${editing !== null ? ' is-active' : ''}`}
        data-testid="settings-provider-tab-custom"
        onClick={() => {
          if (editing === null) openNew();
        }}
      >
        {ui('settings.custom.tabCustom')}
      </button>
    </div>
  );

  if (!writable) {
    return (
      <section className="settings-provider-block" data-testid="settings-custom-readonly">
        <h3 className="settings-group-title">{ui('settings.custom.title')}</h3>
        <p className="settings-note">{ui('settings.provider.readonly')}</p>
      </section>
    );
  }

  if (editing !== null) {
    const provider = editing === '' ? undefined : providers.find((row) => row.id === editing);
    return (
      <section className="settings-custom settings-model-page" data-testid="settings-custom">
        {tabs}
        <ProviderSetupPanel
          target={{ kind: 'custom', provider }}
          writer={writer}
          catalogDraft={catalogDraft}
          showBack={false}
          onBack={() => setEditing(null)}
          onSaved={(message: string, reply?: CustomProvidersReply) => {
            if (reply !== undefined) setProviders(reply.providers);
            setEditing(null);
            setNotice(message);
            setFailure(null);
          }}
        />
      </section>
    );
  }

  async function activate(provider: CustomProvider, modelId?: string): Promise<void> {
    if (writer?.selectProvider === undefined) return;
    if (provider.models.length === 0) {
      setFailure(ui('settings.custom.noModelToActivate'));
      return;
    }
    const chosen =
      provider.models.find((model) => model.id === modelId) ?? provider.models[0];
    if (chosen === undefined) {
      setFailure(ui('settings.custom.noModelToActivate'));
      return;
    }
    setBusy(`activate:${provider.id}`);
    setFailure(null);
    setNotice(null);
    try {
      if (provider.active && writer.selectModel !== undefined) {
        // Same line, different model: the host can rebuild the next turn
        // without a process restart.
        const switched = await writer.selectModel(chosen.id);
        setNotice(switched.message || ui('settings.custom.activated', { v1: provider.label }));
      } else {
        const result = await writer.selectProvider(provider.id, chosen.id, '');
        setNotice(result.message || ui('settings.custom.activated', { v1: provider.label }));
      }
      // The activation changed the active model on the server. Re-read the
      // rows so the badge and the selected chip move together instead of
      // leaving the previous card looking active.
      if (writer.customProviders !== undefined) {
        writer.customProviders().then(
          (reply) => setProviders(reply.providers),
          () => {
            // The switch already succeeded; a stale badge is not a failure.
          },
        );
      }
    } catch (error) {
      setFailure(messageOf(error, ui('settings.provider.writeFailed')));
    } finally {
      setBusy('');
    }
  }

  async function probe(provider: CustomProvider): Promise<void> {
    if (writer?.probeProvider === undefined) return;
    const model =
      provider.active && (provider.activeModel ?? '').trim() !== ''
        ? (provider.activeModel ?? '').trim()
        : (provider.models[0]?.id ?? '');
    if (model === '') {
      setFailure(ui('settings.custom.noModelToProbe'));
      return;
    }
    setBusy(`probe:${provider.id}`);
    setFailure(null);
    setNotice(null);
    try {
      const reply = await writer.probeProvider(provider.id, model, '');
      setProbes((current) => ({ ...current, [provider.id]: reply }));
      setProbeErrors((current) => {
        const next = { ...current };
        delete next[provider.id];
        return next;
      });
    } catch (error) {
      setProbeErrors((current) => ({
        ...current,
        [provider.id]: messageOf(error, ui('settings.custom.probeFailed')),
      }));
      setProbes((current) => {
        const next = { ...current };
        delete next[provider.id];
        return next;
      });
    } finally {
      setBusy('');
    }
  }

  async function remove(provider: CustomProvider): Promise<void> {
    if (writer?.deleteCustomProvider === undefined) return;
    setBusy(`delete:${provider.id}`);
    setFailure(null);
    setNotice(null);
    try {
      const reply = await writer.deleteCustomProvider(provider.id);
      setProviders(reply.providers);
      setConfirming(null);
      setNotice(reply.message || ui('settings.custom.deleted', { v1: provider.label }));
    } catch (error) {
      setFailure(messageOf(error, ui('settings.custom.deleteFailed')));
    } finally {
      setBusy('');
    }
  }

  return (
    <section className="settings-provider-block settings-custom" data-testid="settings-custom">
      {tabs}
      <p className="settings-note settings-custom-list-hint">
        {ui('settings.custom.listHint')}
      </p>

      {loading ? <p className="settings-note">{ui('settings.custom.loading')}</p> : null}
      {providers.length > 0 ? (
        <div className="settings-custom-grid-cards">
          {providers.map((provider) => (
            <article
              className={`settings-custom-card${provider.active ? ' is-active' : ''}`}
              key={provider.id}
              data-testid={`settings-custom-card-${provider.id}`}
            >
              <header className="settings-custom-card-head">
                <span className="settings-provider-line-mark" aria-hidden="true">
                  {(provider.label || provider.id).slice(0, 1).toUpperCase()}
                </span>
                <span className="settings-provider-line-identity">
                  <span className="settings-provider-line-name">{provider.label || provider.id}</span>
                  <code className="settings-provider-line-id">{provider.id}</code>
                </span>
                {provider.active ? (
                  <span className="settings-badge settings-badge-accent">
                    {ui('settings.provider.current')}
                  </span>
                ) : null}
              </header>
              <dl className="settings-provider-line-facts">
                <div>
                  <dt>{ui('settings.provider.api')}</dt>
                  <dd>{protocolLabel(provider.api)}</dd>
                </div>
                <div>
                  <dt>{ui('settings.provider.endpoint')}</dt>
                  <dd title={provider.baseUrl}>{hostOf(provider.baseUrl)}</dd>
                </div>
                <div>
                  <dt>{ui('settings.provider.credential')}</dt>
                  <dd
                    className={
                      provider.credential === 'missing' ? 'settings-custom-credential-missing' : ''
                    }
                  >
                    {credentialText(provider.credential)}
                  </dd>
                </div>
              </dl>
              {provider.providerStatus !== undefined ? (
                <div
                  className={`settings-provider-status is-${provider.providerStatus.level}`}
                  data-testid={`settings-custom-status-${provider.id}`}
                  data-level={provider.providerStatus.level}
                  role="status"
                >
                  <span className="settings-provider-status-dot" aria-hidden="true" />
                  <span className="settings-provider-status-summary">
                    {provider.providerStatus.summary}
                  </span>
                  {provider.providerStatus.details.length > 0 ? (
                    <span className="settings-provider-status-details">
                      {provider.providerStatus.details.join(' · ')}
                    </span>
                  ) : null}
                </div>
              ) : null}
              {login !== null && login.provider === provider.id ? (
                <div
                  className="settings-provider-login"
                  data-testid={`settings-custom-login-status-${provider.id}`}
                >
                  <span>
                    {loginStateLabel(login.state)}
                    {login.message !== '' ? ` · ${login.message}` : ''}
                  </span>
                  {login.url !== '' ? (
                    <a
                      className="settings-provider-login-link"
                      href={login.url}
                      target="_blank"
                      rel="noopener noreferrer"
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
              <div className="settings-custom-models-list" aria-label={ui('settings.custom.models')}>
                {provider.models.map((model) => {
                  const current = provider.active && provider.activeModel === model.id;
                  return (
                    <button
                      type="button"
                      className={`settings-custom-chip${current ? ' is-current' : ''}`}
                      key={model.id}
                      data-testid={`settings-custom-model-${provider.id}-${model.id}`}
                      aria-pressed={current}
                      disabled={busy !== ''}
                      title={model.name || model.id}
                      onClick={() => void activate(provider, model.id)}
                    >
                      {model.id}
                    </button>
                  );
                })}
              </div>
              {probes[provider.id] !== undefined ? (
                <p
                  className={`settings-note settings-custom-probe-result${
                    probes[provider.id]?.ok ? ' is-ok' : ' is-error'
                  }`}
                  data-testid={`settings-custom-probe-result-${provider.id}`}
                  role="status"
                >
                  <strong>
                    {probes[provider.id]?.ok
                      ? ui('settings.provider.probe.ok')
                      : ui('settings.provider.probe.failed')}
                  </strong>{' '}
                  {ui('settings.provider.probe.status', {
                    v1: String(probes[provider.id]?.status ?? 0),
                    v2: String(probes[provider.id]?.latencyMs ?? 0),
                  })}
                  {probes[provider.id]?.message
                    ? ` · ${probes[provider.id]?.message}`
                    : ''}
                </p>
              ) : null}
              {probeErrors[provider.id] !== undefined ? (
                <p
                  className="settings-note settings-custom-probe-result is-error"
                  data-testid={`settings-custom-probe-error-${provider.id}`}
                  role="alert"
                >
                  {ui('settings.custom.probeFailed')}: {probeErrors[provider.id]}
                </p>
              ) : null}
              <footer className="settings-custom-card-actions">
                {provider.active ? null : (
                  <button
                    type="button"
                    className="button button-ghost"
                    data-testid={`settings-custom-activate-${provider.id}`}
                    disabled={busy !== ''}
                    onClick={() => void activate(provider)}
                  >
                    {busy === `activate:${provider.id}`
                      ? ui('settings.provider.switching')
                      : ui('settings.custom.activate')}
                  </button>
                )}
                {provider.auth === 'plugin' && writer?.startProviderOAuth !== undefined ? (
                  <button
                    type="button"
                    className="button button-ghost"
                    data-testid={`settings-custom-login-${provider.id}`}
                    disabled={busy !== ''}
                    onClick={() => void beginLogin(provider)}
                  >
                    {busy === `oauth:${provider.id}`
                      ? ui('settings.provider.oauth.starting')
                      : ui('settings.provider.oauth.login')}
                  </button>
                ) : null}
                <button
                  type="button"
                  className="button button-ghost"
                  data-testid={`settings-custom-probe-${provider.id}`}
                  disabled={busy !== '' || provider.models.length === 0}
                  onClick={() => void probe(provider)}
                >
                  {busy === `probe:${provider.id}`
                    ? ui('settings.custom.probing')
                    : ui('settings.custom.probe')}
                </button>
                <button
                  type="button"
                  className="button button-ghost"
                  data-testid={`settings-custom-edit-${provider.id}`}
                  disabled={busy !== ''}
                  onClick={() => openEdit(provider)}
                >
                  {ui('settings.custom.edit')}
                </button>
                {confirming === provider.id ? (
                  <>
                    <button
                      type="button"
                      className="button button-ghost settings-custom-danger"
                      data-testid={`settings-custom-delete-confirm-${provider.id}`}
                      disabled={busy !== ''}
                      onClick={() => void remove(provider)}
                    >
                      {busy === `delete:${provider.id}`
                        ? ui('settings.custom.deleting')
                        : ui('settings.custom.deleteConfirm')}
                    </button>
                    <button
                      type="button"
                      className="button button-ghost"
                      onClick={() => setConfirming(null)}
                    >
                      {ui('settings.custom.cancel')}
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    className="button button-ghost settings-custom-delete"
                    data-testid={`settings-custom-delete-${provider.id}`}
                    disabled={busy !== '' || provider.active}
                    title={provider.active ? ui('settings.custom.deleteActiveHint') : undefined}
                    onClick={() => setConfirming(provider.id)}
                  >
                    {ui('settings.custom.delete')}
                  </button>
                )}
              </footer>
            </article>
          ))}
        </div>
      ) : null}

      {!loading ? (
        <button
          type="button"
          className="settings-custom-empty-add"
          data-testid="settings-custom-add"
          disabled={busy !== ''}
          onClick={openNew}
        >
          <span aria-hidden="true">＋</span>
          {ui('settings.custom.add')}
        </button>
      ) : null}

      {notice !== null ? (
        <p className="settings-callout" data-testid="settings-custom-notice" role="status">
          {notice}
        </p>
      ) : null}
      {failure !== null ? (
        <p
          className="settings-callout settings-provider-error"
          data-testid="settings-custom-error"
          role="alert"
        >
          {failure}
        </p>
      ) : null}
    </section>
  );
}
