// 扩展与集成：连接器、Webhook、IM 桥、分享链接、Forge 绑定、桌面策略与语音。
//
// 每个面板独立读取自己的路由，任一接口不可用时只在该卡片里报错，不拖垮其他面板。
// 所有网络调用都走 api/control/periphery.ts，由 core/client.ts 统一附带 token。
import { useCallback, useEffect, useState } from 'react';
import type { FormEvent } from 'react';
import { t as ui } from '../../i18n';
import {
  bindForge,
  clearComputerActivity,
  connectConnectorAccount,
  createShare,
  disconnectConnectorAccount,
  getComputer,
  getConnectorAccounts,
  getConnectors,
  getForge,
  getIm,
  getShares,
  getVoiceStatus,
  getWebhooks,
  installConnector,
  pollIm,
  refreshAllForge,
  refreshForge,
  removeConnector,
  removeForge,
  removeImConnector,
  removeWebhook,
  revokeShare,
  saveComputerPolicy,
  sendIm,
  sharePageUrl,
  upsertImConnector,
  upsertWebhook,
  verifyConnector,
  type ComputerPolicy,
  type ComputerReport,
  type ConnectorAccount,
  type ConnectorReport,
  type ForgeBinding,
  type ForgeReport,
  type ImConnectorInput,
  type ImReport,
  type ShareCreated,
  type ShareRow,
  type VoiceStatus,
  type WebhookReport,
  type WebhookSourceRow,
} from '../../api/control/periphery';

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function formatTime(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return '—';
  try {
    return new Date(value).toLocaleString();
  } catch {
    return String(value);
  }
}

function lines(value: string): string[] {
  return value
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line !== '');
}

function Card({
  titleKey,
  leadKey,
  testId,
  children,
}: {
  titleKey: string;
  leadKey: string;
  testId: string;
  children: React.ReactNode;
}) {
  return (
    <section className="settings-general-block" data-testid={testId}>
      <div className="settings-general-head">
        <h3>{ui(titleKey)}</h3>
        <p>{ui(leadKey)}</p>
      </div>
      {children}
    </section>
  );
}

// ---- connectors -----------------------------------------------------------

function ConnectorsPanel() {
  const [report, setReport] = useState<ConnectorReport>({ connectors: [], templates: [] });
  const [accounts, setAccounts] = useState<ConnectorAccount[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [command, setCommand] = useState('');
  const [accountId, setAccountId] = useState('');
  const [accountLabel, setAccountLabel] = useState('');
  const [accountAuthUrl, setAccountAuthUrl] = useState('');
  const [accountConnector, setAccountConnector] = useState('');
  const [busy, setBusy] = useState(false);

  const reload = useCallback(() => {
    getConnectors().then(
      (next) => {
        setReport(next);
        setAccountConnector((current) => {
          if (current !== '' && next.connectors.some((row) => row.name === current)) return current;
          return next.connectors[0]?.name ?? '';
        });
        setError(null);
      },
      (err: unknown) => setError(errorText(err)),
    );
    getConnectorAccounts().then(
      (next) => setAccounts(next),
      () => setAccounts([]),
    );
  }, []);

  useEffect(() => {
    reload();
  }, [reload]);

  const run = (action: () => Promise<void>, done: string) => {
    setBusy(true);
    setStatus(null);
    action().then(
      () => {
        setBusy(false);
        setStatus(done);
        reload();
      },
      (err: unknown) => {
        setBusy(false);
        setError(errorText(err));
      },
    );
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const trimmed = name.trim();
    if (trimmed === '') return;
    run(
      () => installConnector(trimmed, command.trim() === '' ? {} : { command: command.trim() }),
      ui('settings.periphery.connectors.installed'),
    );
  };

  const submitAccount = (event: FormEvent) => {
    event.preventDefault();
    const trimmedId = accountId.trim();
    if (trimmedId === '' || accountConnector === '') return;
    run(
      () =>
        connectConnectorAccount({
          id: trimmedId,
          connector: accountConnector,
          ...(accountLabel.trim() !== '' ? { label: accountLabel.trim() } : {}),
          ...(accountAuthUrl.trim() !== '' ? { authUrl: accountAuthUrl.trim() } : {}),
        }),
      ui('settings.periphery.connectors.connected'),
    );
  };

  const installed = new Set(report.connectors.map((row) => row.name));

  return (
    <Card
      titleKey="settings.periphery.connectors.title"
      leadKey="settings.periphery.connectors.lead"
      testId="periphery-connectors"
    >
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      {status !== null ? <p className="settings-note" role="status">{status}</p> : null}
      <ul className="settings-list" data-testid="periphery-connectors-list">
        {report.connectors.map((row) => (
          <li key={row.name} className="settings-list-item" data-testid="periphery-connector">
            <div className="settings-list-item-head">
              <code className="settings-pack-code">{row.name}</code>
              <strong>{row.command}</strong>
              <span className="settings-note">
                {row.available ? ui('settings.periphery.connectors.available') : ui('settings.periphery.connectors.missing')}
              </span>
            </div>
            {row.description ? <p>{row.description}</p> : null}
            <p className="settings-note">
              {ui('settings.periphery.connectors.pin', {
                v1: row.pinnedVersion ?? '—',
                v2: row.skillPin === 'unpinned' ? ui('settings.periphery.connectors.unpinned') : row.skillPin,
              })}
            </p>
            <div className="settings-row settings-row-actions">
              <button
                type="button"
                className="button"
                disabled={busy}
                onClick={() =>
                  run(
                    () =>
                      verifyConnector(row.name).then((check) => {
                        if (!check.ok) throw new Error(ui('settings.periphery.connectors.verifyFailed'));
                      }),
                    ui('settings.periphery.connectors.verified'),
                  )
                }
              >
                {ui('settings.periphery.connectors.verify')}
              </button>
              <button
                type="button"
                className="button"
                disabled={busy}
                onClick={() => run(() => removeConnector(row.name), ui('settings.periphery.connectors.removed'))}
              >
                {ui('settings.periphery.remove')}
              </button>
            </div>
          </li>
        ))}
        {report.connectors.length === 0 ? (
          <li className="settings-note">{ui('settings.periphery.connectors.empty')}</li>
        ) : null}
      </ul>
      <div className="settings-row">
        <strong className="settings-label">{ui('settings.periphery.connectors.templates')}</strong>
        <div className="settings-list">
          {report.templates.map((tpl) => (
            <div key={tpl.name} className="settings-list-item" data-testid="periphery-connector-template">
              <div className="settings-list-item-head">
                <code className="settings-pack-code">{tpl.name}</code>
                <strong>{tpl.command}</strong>
                <button
                  type="button"
                  className="button"
                  disabled={busy || installed.has(tpl.name)}
                  onClick={() =>
                    run(
                      () => installConnector(tpl.name, { command: tpl.command, description: tpl.description }),
                      ui('settings.periphery.connectors.installed'),
                    )
                  }
                >
                  {installed.has(tpl.name) ? ui('settings.periphery.connectors.installedBadge') : ui('settings.periphery.install')}
                </button>
              </div>
              <p>{tpl.description}</p>
            </div>
          ))}
        </div>
      </div>
      <form className="settings-provider-defaults-grid" onSubmit={submit}>
        <label className="settings-provider-field">
          <span>{ui('settings.periphery.connectors.name')}</span>
          <input
            className="settings-input settings-provider-text"
            value={name}
            onChange={(event) => setName(event.target.value)}
            placeholder={ui('settings.periphery.connectors.namePlaceholder')}
            aria-label={ui('settings.periphery.connectors.name')}
          />
        </label>
        <label className="settings-provider-field">
          <span>{ui('settings.periphery.connectors.command')}</span>
          <input
            className="settings-input settings-provider-text"
            value={command}
            onChange={(event) => setCommand(event.target.value)}
            placeholder={ui('settings.periphery.connectors.commandPlaceholder')}
            aria-label={ui('settings.periphery.connectors.command')}
          />
        </label>
        <div className="settings-row settings-row-actions">
          <button type="submit" className="button" disabled={busy || name.trim() === ''}>
            {ui('settings.periphery.install')}
          </button>
        </div>
      </form>
      <div className="settings-row" data-testid="periphery-connector-accounts">
        <strong className="settings-label">{ui('settings.periphery.connectors.accounts')}</strong>
        <ul className="settings-list">
          {accounts.map((account) => (
            <li key={account.id} className="settings-list-item" data-testid="periphery-connector-account">
              <div className="settings-list-item-head">
                <code className="settings-pack-code">{account.id}</code>
                <strong>{account.connector}</strong>
                <span className="settings-note">
                  {ui('settings.periphery.connectors.accountRow', {
                    v1: account.label || '—',
                    v2:
                      account.status === 'linked'
                        ? ui('settings.periphery.connectors.accountLinked')
                        : ui('settings.periphery.connectors.accountConfigured'),
                    v3: account.busy
                      ? ui('settings.periphery.connectors.accountBusy')
                      : account.trustedHosts.join(', ') || '—',
                  })}
                </span>
              </div>
              <button
                type="button"
                className="button"
                disabled={busy}
                onClick={() =>
                  run(
                    () => disconnectConnectorAccount(account.id),
                    ui('settings.periphery.connectors.disconnected'),
                  )
                }
              >
                {ui('settings.periphery.connectors.disconnect')}
              </button>
            </li>
          ))}
          {accounts.length === 0 ? (
            <li className="settings-note">{ui('settings.periphery.connectors.accountsEmpty')}</li>
          ) : null}
        </ul>
        <form className="settings-provider-defaults-grid" onSubmit={submitAccount}>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.connectors.accountId')}</span>
            <input
              className="settings-input settings-provider-text"
              value={accountId}
              onChange={(event) => setAccountId(event.target.value)}
              aria-label={ui('settings.periphery.connectors.accountId')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.connectors.accountLabel')}</span>
            <input
              className="settings-input settings-provider-text"
              value={accountLabel}
              onChange={(event) => setAccountLabel(event.target.value)}
              aria-label={ui('settings.periphery.connectors.accountLabel')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.connectors.authUrl')}</span>
            <input
              className="settings-input settings-provider-text"
              value={accountAuthUrl}
              onChange={(event) => setAccountAuthUrl(event.target.value)}
              aria-label={ui('settings.periphery.connectors.authUrl')}
            />
          </label>
          <div className="settings-provider-field">
            <span>{ui('settings.periphery.connectors.accountConnector')}</span>
            <select
              className="settings-input settings-provider-text"
              value={accountConnector}
              onChange={(event) => setAccountConnector(event.target.value)}
              aria-label={ui('settings.periphery.connectors.accountConnector')}
            >
              {report.connectors.map((row) => (
                <option key={row.name} value={row.name}>{row.name}</option>
              ))}
            </select>
          </div>
          <div className="settings-row settings-row-actions">
            <button
              type="submit"
              className="button"
              disabled={busy || accountId.trim() === '' || accountConnector === ''}
            >
              {ui('settings.periphery.connectors.connect')}
            </button>
          </div>
        </form>
      </div>
    </Card>
  );
}

// ---- webhooks -------------------------------------------------------------

function WebhooksPanel() {
  const [report, setReport] = useState<WebhookReport>({ sources: [], deliveries: [], configPath: '' });
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [editing, setEditing] = useState<WebhookSourceRow | null>(null);
  const [form, setForm] = useState({
    name: '',
    secret: '',
    header: '',
    deliveryHeader: '',
    enabled: true,
    workspace: '',
    model: '',
    profile: '',
    workbench: '',
    prompt: '',
  });

  const reload = useCallback(() => {
    getWebhooks().then(
      (next) => {
        setReport(next);
        setError(null);
      },
      (err: unknown) => setError(errorText(err)),
    );
  }, []);

  useEffect(() => {
    reload();
  }, [reload]);

  const reset = () => {
    setEditing(null);
    setForm({ name: '', secret: '', header: '', deliveryHeader: '', enabled: true, workspace: '', model: '', profile: '', workbench: '', prompt: '' });
  };

  const edit = (row: WebhookSourceRow) => {
    setEditing(row);
    setForm({
      name: row.name,
      secret: '',
      header: row.header,
      deliveryHeader: row.deliveryHeader ?? '',
      enabled: row.enabled,
      workspace: row.workspace ?? '',
      model: row.model ?? '',
      profile: row.profile ?? '',
      workbench: row.workbench ?? '',
      prompt: row.prompt ?? '',
    });
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const name = (editing?.name ?? form.name).trim();
    if (name === '') return;
    const nullable = (value: string): string | null => (value.trim() === '' ? null : value.trim());
    upsertWebhook(name, {
      ...(form.secret.trim() === '' ? {} : { secret: form.secret.trim() }),
      header: form.header.trim(),
      enabled: form.enabled,
      deliveryHeader: nullable(form.deliveryHeader),
      workspace: nullable(form.workspace),
      model: nullable(form.model),
      profile: nullable(form.profile),
      workbench: nullable(form.workbench),
      prompt: nullable(form.prompt),
    }).then(
      () => {
        setStatus(ui('settings.periphery.webhooks.saved'));
        setError(null);
        reset();
        reload();
      },
      (err: unknown) => setError(errorText(err)),
    );
  };

  const labels: [keyof typeof form, string][] = [
    ['workspace', 'settings.periphery.webhooks.workspace'],
    ['model', 'settings.periphery.webhooks.model'],
    ['profile', 'settings.periphery.webhooks.profile'],
    ['workbench', 'settings.periphery.webhooks.workbench'],
    ['deliveryHeader', 'settings.periphery.webhooks.deliveryHeader'],
    ['prompt', 'settings.periphery.webhooks.prompt'],
  ];

  return (
    <Card
      titleKey="settings.periphery.webhooks.title"
      leadKey="settings.periphery.webhooks.lead"
      testId="periphery-webhooks"
    >
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      {status !== null ? <p className="settings-note" role="status">{status}</p> : null}
      <ul className="settings-list" data-testid="periphery-webhooks-list">
        {report.sources.map((row) => (
          <li key={row.name} className="settings-list-item" data-testid="periphery-webhook">
            <div className="settings-list-item-head">
              <code className="settings-pack-code">{row.name}</code>
              <span className="settings-note">
                {row.enabled ? ui('settings.periphery.enabled') : ui('settings.periphery.disabled')}
              </span>
              <span className="settings-note">{row.hasSecret ? ui('settings.periphery.secretSet') : ui('settings.periphery.secretMissing')}</span>
            </div>
            <p>{ui('settings.periphery.webhooks.rowMeta', { v1: row.header, v2: row.workspace ?? '—', v3: row.model ?? '—' })}</p>
            <div className="settings-row settings-row-actions">
              <button type="button" className="button" onClick={() => edit(row)}>
                {ui('settings.periphery.edit')}
              </button>
              <button
                type="button"
                className="button"
                onClick={() =>
                  removeWebhook(row.name).then(
                    () => {
                      reload();
                      setStatus(ui('settings.periphery.webhooks.removed'));
                    },
                    (err: unknown) => setError(errorText(err)),
                  )
                }
              >
                {ui('settings.periphery.remove')}
              </button>
            </div>
          </li>
        ))}
        {report.sources.length === 0 ? (
          <li className="settings-note">{ui('settings.periphery.webhooks.empty')}</li>
        ) : null}
      </ul>
      <form className="settings-provider-defaults" onSubmit={submit}>
        <h4 className="settings-group-title">
          {editing !== null ? ui('settings.periphery.webhooks.editTitle', { v1: editing.name }) : ui('settings.periphery.webhooks.addTitle')}
        </h4>
        <div className="settings-provider-defaults-grid">
          {editing === null ? (
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.name')}</span>
              <input
                className="settings-input settings-provider-text"
                value={form.name}
                onChange={(event) => setForm({ ...form, name: event.target.value })}
                aria-label={ui('settings.periphery.name')}
              />
            </label>
          ) : null}
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.secret')}</span>
            <input
              type="password"
              className="settings-input settings-provider-text"
              value={form.secret}
              onChange={(event) => setForm({ ...form, secret: event.target.value })}
              placeholder={editing !== null ? ui('settings.periphery.secretKeep') : ''}
              aria-label={ui('settings.periphery.secret')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.webhooks.header')}</span>
            <input
              className="settings-input settings-provider-text"
              value={form.header}
              onChange={(event) => setForm({ ...form, header: event.target.value })}
              placeholder="X-Hub-Signature-256"
              aria-label={ui('settings.periphery.webhooks.header')}
            />
          </label>
          {labels.map(([key, labelKey]) => (
            <label key={key} className="settings-provider-field">
              <span>{ui(labelKey)}</span>
              <input
                className="settings-input settings-provider-text"
                value={String(form[key])}
                onChange={(event) => setForm({ ...form, [key]: event.target.value })}
                aria-label={ui(labelKey)}
              />
            </label>
          ))}
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.webhooks.enabled')}</span>
            <input
              type="checkbox"
              checked={form.enabled}
              onChange={(event) => setForm({ ...form, enabled: event.target.checked })}
              aria-label={ui('settings.periphery.webhooks.enabled')}
            />
          </label>
        </div>
        <div className="settings-provider-defaults-actions">
          <button type="submit" className="button" disabled={editing === null && form.name.trim() === ''}>
            {ui('settings.periphery.save')}
          </button>
          {editing !== null ? (
            <button type="button" className="button" onClick={reset}>
              {ui('settings.periphery.cancel')}
            </button>
          ) : null}
        </div>
      </form>
      <div className="settings-row">
        <strong className="settings-label">{ui('settings.periphery.webhooks.deliveries')}</strong>
        <ul className="settings-list" data-testid="periphery-webhook-deliveries">
          {report.deliveries.slice(0, 12).map((row, index) => (
            <li key={`${row.source}-${row.ts}-${index}`} className="settings-list-item">
              <div className="settings-list-item-head">
                <code className="settings-pack-code">{row.source}</code>
                <span>{row.status}</span>
                <span className="settings-note">{formatTime(row.ts)}</span>
              </div>
              <p className="settings-note">
                {row.error ?? ui('settings.periphery.webhooks.deliveryOk', { v1: row.sessionId ?? '—', v2: String(row.seq ?? 0) })}
              </p>
            </li>
          ))}
          {report.deliveries.length === 0 ? (
            <li className="settings-note">{ui('settings.periphery.webhooks.noDeliveries')}</li>
          ) : null}
        </ul>
      </div>
    </Card>
  );
}

// ---- IM bridge ------------------------------------------------------------

const EMPTY_IM = {
  name: '',
  secret: '',
  authMode: 'secret' as 'secret' | 'hmac' | 'none',
  secretHeader: 'X-H-Agent-Secret',
  signatureHeader: 'X-Hub-Signature-256',
  signaturePrefix: 'sha256=',
  timestampHeader: '',
  maxSkewSecs: '300',
  enabled: true,
  workspace: '',
  model: '',
  replyUrl: '',
  replyToken: '',
  replyTemplate: '',
  autoReply: false,
  chatIdField: 'chatId',
  textField: 'text',
  messageIdField: 'messageId',
  sessionIdField: 'sessionId',
};

function ImPanel() {
  const [report, setReport] = useState<ImReport>({ connectors: [], chats: [], configPath: '' });
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [editingName, setEditingName] = useState<string | null>(null);
  const [form, setForm] = useState(EMPTY_IM);
  const [sendTo, setSendTo] = useState('');
  const [sendChat, setSendChat] = useState('');
  const [sendText, setSendText] = useState('');

  const reload = useCallback(() => {
    getIm().then(
      (next) => {
        setReport(next);
        setError(null);
      },
      (err: unknown) => setError(errorText(err)),
    );
  }, []);

  useEffect(() => {
    reload();
  }, [reload]);

  const reset = () => {
    setEditingName(null);
    setForm(EMPTY_IM);
  };

  const edit = (name: string) => {
    const row = report.connectors.find((item) => item.name === name);
    if (row === undefined) return;
    setEditingName(row.name);
    setForm({
      name: row.name,
      secret: '',
      authMode: row.authMode,
      secretHeader: row.secretHeader,
      signatureHeader: row.signatureHeader,
      signaturePrefix: row.signaturePrefix,
      timestampHeader: row.timestampHeader ?? '',
      maxSkewSecs: String(row.maxSkewSecs),
      enabled: row.enabled,
      workspace: row.workspace ?? '',
      model: row.model ?? '',
      replyUrl: '',
      replyToken: '',
      replyTemplate: row.replyTemplate ?? '',
      autoReply: row.autoReply,
      chatIdField: row.chatIdField,
      textField: row.textField,
      messageIdField: row.messageIdField,
      sessionIdField: row.sessionIdField,
    });
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const name = (editingName ?? form.name).trim();
    if (name === '') return;
    const nullable = (value: string): string | null => (value.trim() === '' ? null : value.trim());
    const input: ImConnectorInput = {
      ...(form.secret.trim() === '' ? {} : { secret: form.secret.trim() }),
      enabled: form.enabled,
      authMode: form.authMode,
      secretHeader: form.secretHeader.trim(),
      signatureHeader: form.signatureHeader.trim(),
      signaturePrefix: form.signaturePrefix,
      timestampHeader: nullable(form.timestampHeader),
      maxSkewSecs: Math.max(0, Number.parseInt(form.maxSkewSecs, 10) || 0),
      workspace: nullable(form.workspace),
      model: nullable(form.model),
      replyUrl: nullable(form.replyUrl),
      ...(form.replyToken.trim() === '' ? {} : { replyToken: form.replyToken.trim() }),
      replyTemplate: nullable(form.replyTemplate),
      autoReply: form.autoReply,
      chatIdField: form.chatIdField.trim(),
      textField: form.textField.trim(),
      messageIdField: form.messageIdField.trim(),
      sessionIdField: form.sessionIdField.trim(),
    };
    upsertImConnector(name, input).then(
      () => {
        setStatus(ui('settings.periphery.im.saved'));
        setError(null);
        reset();
        reload();
      },
      (err: unknown) => setError(errorText(err)),
    );
  };

  const poll = () => {
    pollIm().then(
      (result) => {
        setStatus(
          ui('settings.periphery.im.pollResult', {
            v1: String(result.delivered),
            v2: String(result.chatsChecked),
            v3: String(result.errors.length),
          }),
        );
        setError(result.errors.length > 0 ? result.errors.join('; ') : null);
        reload();
      },
      (err: unknown) => setError(errorText(err)),
    );
  };

  const testSend = (event: FormEvent) => {
    event.preventDefault();
    if (sendTo === '' || sendChat.trim() === '' || sendText.trim() === '') return;
    sendIm(sendTo, sendChat.trim(), sendText).then(
      (result) => {
        setStatus(ui('settings.periphery.im.sendResult', { v1: String(result.status) }));
        setError(null);
        setSendText('');
      },
      (err: unknown) => setError(errorText(err)),
    );
  };

  const fields: [keyof typeof form, string, string][] = [
    ['secretHeader', 'settings.periphery.im.secretHeader', 'X-H-Agent-Secret'],
    ['signatureHeader', 'settings.periphery.im.signatureHeader', 'X-Hub-Signature-256'],
    ['signaturePrefix', 'settings.periphery.im.signaturePrefix', 'sha256='],
    ['timestampHeader', 'settings.periphery.im.timestampHeader', 'X-Timestamp'],
    ['maxSkewSecs', 'settings.periphery.im.maxSkewSecs', '300'],
    ['chatIdField', 'settings.periphery.im.chatIdField', 'chatId'],
    ['textField', 'settings.periphery.im.textField', 'text'],
    ['messageIdField', 'settings.periphery.im.messageIdField', 'messageId'],
    ['sessionIdField', 'settings.periphery.im.sessionIdField', 'sessionId'],
  ];

  return (
    <Card
      titleKey="settings.periphery.im.title"
      leadKey="settings.periphery.im.lead"
      testId="periphery-im"
    >
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      {status !== null ? <p className="settings-note" role="status">{status}</p> : null}
      <div className="settings-row settings-row-actions">
        <button type="button" className="button" onClick={poll}>
          {ui('settings.periphery.im.pollNow')}
        </button>
      </div>
      <ul className="settings-list" data-testid="periphery-im-list">
        {report.connectors.map((row) => (
          <li key={row.name} className="settings-list-item" data-testid="periphery-im-connector">
            <div className="settings-list-item-head">
              <code className="settings-pack-code">{row.name}</code>
              <span className="settings-note">{row.authMode}</span>
              <span className="settings-note">{row.enabled ? ui('settings.periphery.enabled') : ui('settings.periphery.disabled')}</span>
              <span className="settings-note">{ui('settings.periphery.im.chatCount', { v1: String(row.chats) })}</span>
            </div>
            <p className="settings-note">
              {ui('settings.periphery.im.rowMeta', {
                v1: row.hasSecret ? ui('settings.periphery.secretSet') : ui('settings.periphery.secretMissing'),
                v2: row.hasReplyUrl ? ui('settings.periphery.im.replyUrlSet') : ui('settings.periphery.im.replyUrlMissing'),
                v3: row.autoReply ? ui('settings.periphery.im.autoOn') : ui('settings.periphery.im.autoOff'),
              })}
            </p>
            <div className="settings-row settings-row-actions">
              <button type="button" className="button" onClick={() => edit(row.name)}>
                {ui('settings.periphery.edit')}
              </button>
              <button
                type="button"
                className="button"
                onClick={() =>
                  removeImConnector(row.name).then(
                    () => {
                      setStatus(ui('settings.periphery.im.removed'));
                      reload();
                    },
                    (err: unknown) => setError(errorText(err)),
                  )
                }
              >
                {ui('settings.periphery.remove')}
              </button>
            </div>
          </li>
        ))}
        {report.connectors.length === 0 ? (
          <li className="settings-note">{ui('settings.periphery.im.empty')}</li>
        ) : null}
      </ul>
      {report.chats.length > 0 ? (
        <ul className="settings-list" data-testid="periphery-im-chats">
          {report.chats.map((chat) => (
            <li key={`${chat.connector}:${chat.chatId}`} className="settings-list-item">
              <span className="settings-note">
                {ui('settings.periphery.im.chatRow', {
                  v1: chat.connector,
                  v2: chat.chatId,
                  v3: chat.sessionId,
                  v4: String(chat.lastDeliveredSeq),
                })}
              </span>
            </li>
          ))}
        </ul>
      ) : null}
      <form className="settings-provider-defaults" onSubmit={submit}>
        <h4 className="settings-group-title">
          {editingName !== null ? ui('settings.periphery.im.editTitle', { v1: editingName }) : ui('settings.periphery.im.addTitle')}
        </h4>
        <div className="settings-provider-defaults-grid">
          {editingName === null ? (
            <label className="settings-provider-field">
              <span>{ui('settings.periphery.name')}</span>
              <input
                className="settings-input settings-provider-text"
                value={form.name}
                onChange={(event) => setForm({ ...form, name: event.target.value })}
                aria-label={ui('settings.periphery.name')}
              />
            </label>
          ) : null}
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.secret')}</span>
            <input
              type="password"
              className="settings-input settings-provider-text"
              value={form.secret}
              onChange={(event) => setForm({ ...form, secret: event.target.value })}
              placeholder={editingName !== null ? ui('settings.periphery.secretKeep') : ''}
              aria-label={ui('settings.periphery.secret')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.authMode')}</span>
            <select
              className="settings-input settings-provider-text"
              value={form.authMode}
              onChange={(event) => setForm({ ...form, authMode: event.target.value as typeof form.authMode })}
              aria-label={ui('settings.periphery.im.authMode')}
            >
              <option value="secret">secret</option>
              <option value="hmac">hmac</option>
              <option value="none">none</option>
            </select>
          </label>
          {fields.map(([key, labelKey, placeholder]) => (
            <label key={key} className="settings-provider-field">
              <span>{ui(labelKey)}</span>
              <input
                className="settings-input settings-provider-text"
                value={String(form[key])}
                placeholder={placeholder}
                onChange={(event) => setForm({ ...form, [key]: event.target.value })}
                aria-label={ui(labelKey)}
              />
            </label>
          ))}
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.workspace')}</span>
            <input
              className="settings-input settings-provider-text"
              value={form.workspace}
              onChange={(event) => setForm({ ...form, workspace: event.target.value })}
              aria-label={ui('settings.periphery.im.workspace')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.model')}</span>
            <input
              className="settings-input settings-provider-text"
              value={form.model}
              onChange={(event) => setForm({ ...form, model: event.target.value })}
              aria-label={ui('settings.periphery.im.model')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.replyUrl')}</span>
            <input
              className="settings-input settings-provider-text"
              value={form.replyUrl}
              placeholder={editingName !== null ? ui('settings.periphery.im.replyUrlKeep') : 'https://…'}
              onChange={(event) => setForm({ ...form, replyUrl: event.target.value })}
              aria-label={ui('settings.periphery.im.replyUrl')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.replyToken')}</span>
            <input
              type="password"
              className="settings-input settings-provider-text"
              value={form.replyToken}
              placeholder={editingName !== null ? ui('settings.periphery.secretKeep') : ''}
              onChange={(event) => setForm({ ...form, replyToken: event.target.value })}
              aria-label={ui('settings.periphery.im.replyToken')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.replyTemplate')}</span>
            <textarea
              className="settings-input settings-provider-text"
              rows={2}
              value={form.replyTemplate}
              placeholder='{"chatId":"{{chatId}}","text":"{{text}}"}'
              onChange={(event) => setForm({ ...form, replyTemplate: event.target.value })}
              aria-label={ui('settings.periphery.im.replyTemplate')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.enabled')}</span>
            <input
              type="checkbox"
              checked={form.enabled}
              onChange={(event) => setForm({ ...form, enabled: event.target.checked })}
              aria-label={ui('settings.periphery.enabled')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.autoReply')}</span>
            <input
              type="checkbox"
              checked={form.autoReply}
              onChange={(event) => setForm({ ...form, autoReply: event.target.checked })}
              aria-label={ui('settings.periphery.im.autoReply')}
            />
          </label>
        </div>
        <div className="settings-provider-defaults-actions">
          <button type="submit" className="button" disabled={editingName === null && form.name.trim() === ''}>
            {ui('settings.periphery.save')}
          </button>
          {editingName !== null ? (
            <button type="button" className="button" onClick={reset}>
              {ui('settings.periphery.cancel')}
            </button>
          ) : null}
        </div>
      </form>
      <form className="settings-provider-defaults" onSubmit={testSend}>
        <h4 className="settings-group-title">{ui('settings.periphery.im.testSend')}</h4>
        <div className="settings-provider-defaults-grid">
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.connector')}</span>
            <select
              className="settings-input settings-provider-text"
              value={sendTo}
              onChange={(event) => setSendTo(event.target.value)}
              aria-label={ui('settings.periphery.im.connector')}
            >
              <option value="">—</option>
              {report.connectors.map((row) => (
                <option key={row.name} value={row.name}>{row.name}</option>
              ))}
            </select>
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.chatId')}</span>
            <input
              className="settings-input settings-provider-text"
              value={sendChat}
              onChange={(event) => setSendChat(event.target.value)}
              aria-label={ui('settings.periphery.im.chatId')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.im.message')}</span>
            <input
              className="settings-input settings-provider-text"
              value={sendText}
              onChange={(event) => setSendText(event.target.value)}
              aria-label={ui('settings.periphery.im.message')}
            />
          </label>
        </div>
        <div className="settings-provider-defaults-actions">
          <button type="submit" className="button" disabled={sendTo === '' || sendChat.trim() === '' || sendText.trim() === ''}>
            {ui('settings.periphery.im.send')}
          </button>
        </div>
      </form>
    </Card>
  );
}

// ---- shares ---------------------------------------------------------------

function SharesPanel() {
  const [shares, setShares] = useState<ShareRow[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<ShareCreated | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [sessionId, setSessionId] = useState('');
  const [tier, setTier] = useState<'view' | 'chat'>('view');
  const [label, setLabel] = useState('');
  const [ttl, setTtl] = useState('');

  const reload = useCallback(() => {
    getShares().then(
      (next) => {
        setShares(next);
        setError(null);
      },
      (err: unknown) => setError(errorText(err)),
    );
  }, []);

  useEffect(() => {
    reload();
  }, [reload]);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (sessionId.trim() === '') return;
    const ttlSecs = Number.parseInt(ttl, 10);
    createShare({
      sessionId: sessionId.trim(),
      tier,
      ...(label.trim() === '' ? {} : { label: label.trim() }),
      ...(Number.isFinite(ttlSecs) && ttlSecs > 0 ? { ttlSecs } : {}),
    }).then(
      (share) => {
        setCreated(share);
        setError(null);
        setStatus(ui('settings.periphery.shares.created'));
        reload();
      },
      (err: unknown) => setError(errorText(err)),
    );
  };

  return (
    <Card
      titleKey="settings.periphery.shares.title"
      leadKey="settings.periphery.shares.lead"
      testId="periphery-shares"
    >
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      {status !== null ? <p className="settings-note" role="status">{status}</p> : null}
      {created !== null ? (
        <div className="settings-general-block" data-testid="periphery-share-created">
          <p className="settings-note">{ui('settings.periphery.shares.linkReady', { v1: created.tier })}</p>
          <code className="settings-pack-code" data-testid="periphery-share-link">{sharePageUrl(created.token)}</code>
          <div className="settings-row settings-row-actions">
            <button
              type="button"
              className="button"
              onClick={() => {
                const url = sharePageUrl(created.token);
                if (navigator.clipboard) {
                  void navigator.clipboard.writeText(url).then(
                    () => setStatus(ui('settings.periphery.shares.copied')),
                    () => setError(ui('settings.periphery.shares.copyFailed')),
                  );
                }
              }}
            >
              {ui('settings.periphery.shares.copy')}
            </button>
          </div>
        </div>
      ) : null}
      <form className="settings-provider-defaults" onSubmit={submit}>
        <div className="settings-provider-defaults-grid">
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.shares.sessionId')}</span>
            <input
              className="settings-input settings-provider-text"
              value={sessionId}
              onChange={(event) => setSessionId(event.target.value)}
              aria-label={ui('settings.periphery.shares.sessionId')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.shares.tier')}</span>
            <select
              className="settings-input settings-provider-text"
              value={tier}
              onChange={(event) => setTier(event.target.value === 'chat' ? 'chat' : 'view')}
              aria-label={ui('settings.periphery.shares.tier')}
            >
              <option value="view">{ui('settings.periphery.shares.tierView')}</option>
              <option value="chat">{ui('settings.periphery.shares.tierChat')}</option>
            </select>
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.shares.label')}</span>
            <input
              className="settings-input settings-provider-text"
              value={label}
              onChange={(event) => setLabel(event.target.value)}
              aria-label={ui('settings.periphery.shares.label')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.shares.ttl')}</span>
            <input
              className="settings-input settings-provider-text"
              inputMode="numeric"
              value={ttl}
              placeholder={ui('settings.periphery.shares.ttlPlaceholder')}
              onChange={(event) => setTtl(event.target.value)}
              aria-label={ui('settings.periphery.shares.ttl')}
            />
          </label>
        </div>
        <div className="settings-provider-defaults-actions">
          <button type="submit" className="button" disabled={sessionId.trim() === ''}>
            {ui('settings.periphery.shares.create')}
          </button>
        </div>
      </form>
      <ul className="settings-list" data-testid="periphery-shares-list">
        {shares.map((row) => (
          <li key={row.id} className="settings-list-item" data-testid="periphery-share">
            <div className="settings-list-item-head">
              <code className="settings-pack-code">{row.sessionId}</code>
              <span className="settings-note">{row.tier}</span>
              <span className="settings-note">
                {row.revoked
                  ? ui('settings.periphery.shares.revoked')
                  : row.expired
                    ? ui('settings.periphery.shares.expired')
                    : ui('settings.periphery.shares.active')}
              </span>
            </div>
            <p className="settings-note">
              {ui('settings.periphery.shares.rowMeta', {
                v1: row.label || '—',
                v2: formatTime(row.expiresAt),
              })}
            </p>
            <button
              type="button"
              className="button"
              disabled={row.revoked}
              onClick={() =>
                revokeShare(row.id).then(
                  () => {
                    setStatus(ui('settings.periphery.shares.revokedDone'));
                    reload();
                  },
                  (err: unknown) => setError(errorText(err)),
                )
              }
            >
              {ui('settings.periphery.shares.revoke')}
            </button>
          </li>
        ))}
        {shares.length === 0 ? (
          <li className="settings-note">{ui('settings.periphery.shares.empty')}</li>
        ) : null}
      </ul>
    </Card>
  );
}

// ---- forge ----------------------------------------------------------------

function ForgePanel() {
  const [report, setReport] = useState<ForgeReport>({ bindings: [], configPath: '' });
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [url, setUrl] = useState('');
  const [sessionId, setSessionId] = useState('');
  const [provider, setProvider] = useState<'auto' | 'github' | 'gitlab'>('auto');
  const [title, setTitle] = useState('');

  const reload = useCallback(() => {
    getForge().then(
      (next) => {
        setReport(next);
        setError(null);
      },
      (err: unknown) => setError(errorText(err)),
    );
  }, []);

  useEffect(() => {
    reload();
  }, [reload]);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (url.trim() === '') return;
    bindForge({
      url: url.trim(),
      provider,
      ...(sessionId.trim() === '' ? {} : { sessionId: sessionId.trim() }),
      ...(title.trim() === '' ? {} : { title: title.trim() }),
    }).then(
      () => {
        setStatus(ui('settings.periphery.forge.bound'));
        setError(null);
        setUrl('');
        setTitle('');
        reload();
      },
      (err: unknown) => setError(errorText(err)),
    );
  };

  const refreshOne = (binding: ForgeBinding) => {
    refreshForge(binding.id).then(
      () => {
        setStatus(ui('settings.periphery.forge.refreshed'));
        reload();
      },
      (err: unknown) => {
        setError(errorText(err));
        reload();
      },
    );
  };

  const refreshAll = () => {
    refreshAllForge().then(
      (result) => {
        setStatus(
          ui('settings.periphery.forge.refreshAllDone', {
            v1: String(result.checked),
            v2: String(result.refreshed),
          }),
        );
        setError(result.errors.length > 0 ? result.errors.join('; ') : null);
        reload();
      },
      (err: unknown) => setError(errorText(err)),
    );
  };

  return (
    <Card
      titleKey="settings.periphery.forge.title"
      leadKey="settings.periphery.forge.lead"
      testId="periphery-forge"
    >
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      {status !== null ? <p className="settings-note" role="status">{status}</p> : null}
      <div className="settings-row settings-row-actions">
        <button type="button" className="button" onClick={refreshAll}>
          {ui('settings.periphery.forge.refreshAll')}
        </button>
      </div>
      <form className="settings-provider-defaults" onSubmit={submit}>
        <div className="settings-provider-defaults-grid">
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.forge.url')}</span>
            <input
              className="settings-input settings-provider-text"
              value={url}
              placeholder="https://github.com/owner/repo/pull/1"
              onChange={(event) => setUrl(event.target.value)}
              aria-label={ui('settings.periphery.forge.url')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.forge.sessionId')}</span>
            <input
              className="settings-input settings-provider-text"
              value={sessionId}
              onChange={(event) => setSessionId(event.target.value)}
              aria-label={ui('settings.periphery.forge.sessionId')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.forge.provider')}</span>
            <select
              className="settings-input settings-provider-text"
              value={provider}
              onChange={(event) => setProvider(event.target.value as typeof provider)}
              aria-label={ui('settings.periphery.forge.provider')}
            >
              <option value="auto">auto</option>
              <option value="github">github</option>
              <option value="gitlab">gitlab</option>
            </select>
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.forge.titleLabel')}</span>
            <input
              className="settings-input settings-provider-text"
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              aria-label={ui('settings.periphery.forge.titleLabel')}
            />
          </label>
        </div>
        <div className="settings-provider-defaults-actions">
          <button type="submit" className="button" disabled={url.trim() === ''}>
            {ui('settings.periphery.forge.bind')}
          </button>
        </div>
      </form>
      <ul className="settings-list" data-testid="periphery-forge-list">
        {report.bindings.map((row) => (
          <li key={row.id} className="settings-list-item" data-testid="periphery-forge-binding">
            <div className="settings-list-item-head">
              <span>{row.provider}</span>
              <code className="settings-pack-code">{row.repo}#{row.number}</code>
              <span className="settings-note">{row.state || '—'}</span>
              {row.draft ? <span className="settings-note">{ui('settings.periphery.forge.draft')}</span> : null}
            </div>
            <p>{row.title || row.url}</p>
            <p className="settings-note">
              {ui('settings.periphery.forge.rowMeta', {
                v1: row.author || '—',
                v2: row.sourceBranch || '—',
                v3: row.targetBranch || '—',
                v4: row.sessionId || '—',
              })}
            </p>
            {row.mergeable !== undefined ? (
              <p className="settings-note">{ui('settings.periphery.forge.mergeable', { v1: row.mergeable })}</p>
            ) : null}
            {row.lastError !== undefined ? (
              <p className="settings-note settings-provider-error" role="alert">{row.lastError}</p>
            ) : null}
            <div className="settings-row settings-row-actions">
              <button type="button" className="button" onClick={() => refreshOne(row)}>
                {ui('settings.periphery.forge.refresh')}
              </button>
              <button
                type="button"
                className="button"
                onClick={() =>
                  removeForge(row.id).then(
                    () => {
                      setStatus(ui('settings.periphery.forge.removed'));
                      reload();
                    },
                    (err: unknown) => setError(errorText(err)),
                  )
                }
              >
                {ui('settings.periphery.remove')}
              </button>
            </div>
          </li>
        ))}
        {report.bindings.length === 0 ? (
          <li className="settings-note">{ui('settings.periphery.forge.empty')}</li>
        ) : null}
      </ul>
    </Card>
  );
}

// ---- desktop computer policy ---------------------------------------------

function ComputerPanel() {
  const [report, setReport] = useState<ComputerReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [mode, setMode] = useState<'allow-all' | 'allowlist'>('allow-all');
  const [apps, setApps] = useState('');
  const [windows, setWindows] = useState('');
  const [authorizedApps, setAuthorizedApps] = useState('');
  const [authorizedWindows, setAuthorizedWindows] = useState('');
  const [allowSystemInput, setAllowSystemInput] = useState(false);

  const reload = useCallback(() => {
    getComputer().then(
      (next) => {
        setReport(next);
        setMode(next.policy.mode);
        setApps(next.policy.allowedApps.join('\n'));
        setWindows(next.policy.allowedWindows.join('\n'));
        setAuthorizedApps(next.policy.authorizedApps.join('\n'));
        setAuthorizedWindows(next.policy.authorizedWindows.join('\n'));
        setAllowSystemInput(next.policy.allowSystemInput);
        setError(null);
      },
      (err: unknown) => setError(errorText(err)),
    );
  }, []);

  useEffect(() => {
    reload();
  }, [reload]);

  const save = (event: FormEvent) => {
    event.preventDefault();
    const policy: ComputerPolicy = {
      mode,
      allowedApps: lines(apps),
      allowedWindows: lines(windows),
      authorizedApps: lines(authorizedApps),
      authorizedWindows: lines(authorizedWindows),
      allowSystemInput,
    };
    saveComputerPolicy(policy).then(
      () => {
        setStatus(ui('settings.periphery.computer.saved'));
        setError(null);
        reload();
      },
      (err: unknown) => setError(errorText(err)),
    );
  };

  return (
    <Card
      titleKey="settings.periphery.computer.title"
      leadKey="settings.periphery.computer.lead"
      testId="periphery-computer"
    >
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      {status !== null ? <p className="settings-note" role="status">{status}</p> : null}
      <form className="settings-provider-defaults" onSubmit={save}>
        <div className="settings-provider-defaults-grid">
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.computer.mode')}</span>
            <select
              className="settings-input settings-provider-text"
              value={mode}
              onChange={(event) => setMode(event.target.value === 'allowlist' ? 'allowlist' : 'allow-all')}
              aria-label={ui('settings.periphery.computer.mode')}
            >
              <option value="allow-all">{ui('settings.periphery.computer.modeAllowAll')}</option>
              <option value="allowlist">{ui('settings.periphery.computer.modeAllowlist')}</option>
            </select>
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.computer.allowedApps')}</span>
            <textarea
              className="settings-input settings-provider-text"
              rows={3}
              value={apps}
              placeholder={'chrome.exe\nnotepad.exe'}
              onChange={(event) => setApps(event.target.value)}
              aria-label={ui('settings.periphery.computer.allowedApps')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.computer.allowedWindows')}</span>
            <textarea
              className="settings-input settings-provider-text"
              rows={3}
              value={windows}
              placeholder={'*H-Agent*'}
              onChange={(event) => setWindows(event.target.value)}
              aria-label={ui('settings.periphery.computer.allowedWindows')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.computer.authorizedApps')}</span>
            <textarea
              className="settings-input settings-provider-text"
              rows={3}
              value={authorizedApps}
              placeholder={'chrome.exe\nnotepad.exe'}
              onChange={(event) => setAuthorizedApps(event.target.value)}
              aria-label={ui('settings.periphery.computer.authorizedApps')}
            />
          </label>
          <label className="settings-provider-field">
            <span>{ui('settings.periphery.computer.authorizedWindows')}</span>
            <textarea
              className="settings-input settings-provider-text"
              rows={3}
              value={authorizedWindows}
              placeholder={'* - Notepad\n*H-Agent*'}
              onChange={(event) => setAuthorizedWindows(event.target.value)}
              aria-label={ui('settings.periphery.computer.authorizedWindows')}
            />
          </label>
        </div>
        <label className="settings-row">
          <input
            type="checkbox"
            checked={allowSystemInput}
            onChange={(event) => setAllowSystemInput(event.target.checked)}
          />
          <span>{ui('settings.periphery.computer.allowSystemInput')}</span>
        </label>
        <p className="settings-note">{ui('settings.periphery.computer.allowSystemInputHint')}</p>
        <p className="settings-note">{ui('settings.periphery.computer.allowlistHint')}</p>
        <div className="settings-provider-defaults-actions">
          <button type="submit" className="button">{ui('settings.periphery.save')}</button>
        </div>
      </form>
      <div className="settings-row">
        <div className="settings-list-item-head">
          <strong className="settings-label">{ui('settings.periphery.computer.activity')}</strong>
          <div className="settings-row settings-row-actions">
            <button type="button" className="button" onClick={reload}>{ui('settings.periphery.refresh')}</button>
            <button
              type="button"
              className="button"
              onClick={() =>
                clearComputerActivity().then(
                  () => {
                    setStatus(ui('settings.periphery.computer.cleared'));
                    reload();
                  },
                  (err: unknown) => setError(errorText(err)),
                )
              }
            >
              {ui('settings.periphery.computer.clear')}
            </button>
          </div>
        </div>
        <ul className="settings-list" data-testid="periphery-computer-activity">
          {(report?.activity ?? []).slice(0, 20).map((row, index) => (
            <li key={`${row.ts}-${index}`} className="settings-list-item">
              <div className="settings-list-item-head">
                <span>{row.action}</span>
                <span>{row.target}</span>
                <span className="settings-note">
                  {row.allowed ? ui('settings.periphery.computer.allowed') : ui('settings.periphery.computer.denied')}
                </span>
                <span className="settings-note">{formatTime(row.ts)}</span>
              </div>
              {row.reason ? <p className="settings-note">{row.reason}</p> : null}
            </li>
          ))}
          {(report?.activity ?? []).length === 0 ? (
            <li className="settings-note">{ui('settings.periphery.computer.noActivity')}</li>
          ) : null}
        </ul>
      </div>
    </Card>
  );
}

// ---- voice status ---------------------------------------------------------

function VoicePanel() {
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    getVoiceStatus().then(setStatus, (err: unknown) => setError(errorText(err)));
  }, []);

  return (
    <Card
      titleKey="settings.periphery.voice.title"
      leadKey="settings.periphery.voice.lead"
      testId="periphery-voice"
    >
      {error !== null ? <p className="settings-note settings-provider-error" role="alert">{error}</p> : null}
      {status !== null ? (
        <div data-testid="periphery-voice-status">
          <p className="settings-note">
            {status.configured ? ui('settings.periphery.voice.ready') : ui('settings.periphery.voice.notConfigured')}
          </p>
          {status.hint !== undefined ? <code className="settings-pack-code">{status.hint}</code> : null}
          <p className="settings-note">
            {ui('settings.periphery.voice.meta', {
              v1: String(status.maxBytes),
              v2: status.accepts.join(', '),
            })}
          </p>
        </div>
      ) : null}
    </Card>
  );
}

export function PeripherySection() {
  return (
    <div className="periphery-settings" data-testid="settings-periphery">
      <ConnectorsPanel />
      <WebhooksPanel />
      <ImPanel />
      <SharesPanel />
      <ForgePanel />
      <ComputerPanel />
      <VoicePanel />
    </div>
  );
}