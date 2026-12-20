// 设置页里的「平台初始化」面板。
//
// 它既是新增/编辑自定义平台的落点，也是内置 API-key 线路的初始化入口。
// 关键边界：
//   * 表单在保存前就能向当前地址/协议/密钥请求 /models；请求结果只改草稿。
//   * 密钥只在提交时出现一次，保存后输入框清空，面板不回显任何凭据。
//   * Provider ID 创建后不可改；它是请求、会话和令牌文件名的稳定键。

import { useEffect, useMemo, useRef, useState } from 'react';
import type { DragEvent, FormEvent } from 'react';
import { createPortal } from 'react-dom';
import type { ProviderCatalog } from '../../api/providers/models';import type {
  CustomProvider,
  CustomProviderModel,
  CustomProviderRequest,
  CustomProvidersReply,
  ProviderCatalogDraftRequest,
  ProviderLine,
} from '../../api/providers/providers';
import type { ProviderWriter } from './ProviderSection';
import { t as ui } from '../../i18n';

const PROTOCOLS = [
  { value: 'openai', label: 'OpenAI Chat Completions' },
  { value: 'responses', label: 'OpenAI Responses' },
  { value: 'anthropic', label: 'Anthropic Messages' },
];

export type ProviderSetupTarget =
  | { kind: 'custom'; provider?: CustomProvider }
  | {
      kind: 'builtin';
      line: ProviderLine;
      currentModel: string;
      credential: string;
      accountSeparated: boolean;
      account: string;
    };

export interface ProviderSetupPanelProps {
  target: ProviderSetupTarget;
  writer?: ProviderWriter;
  catalogDraft?: (request: ProviderCatalogDraftRequest) => Promise<ProviderCatalog>;
  onBack(): void;
  onSaved(message: string, reply?: CustomProvidersReply): void;
  /** The custom platform page owns the tabs; built-in setup still needs a back link. */
  showBack?: boolean;
}

function EyeIcon({ open }: { open: boolean }) {
  return (
    <svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      <path d="M2.5 12s3.5-6 9.5-6 9.5 6 9.5 6-3.5 6-9.5 6-9.5-6-9.5-6Z" />
      <circle cx="12" cy="12" r="2.7" />
      {open ? null : <path d="m4 4 16 16" />}
    </svg>
  );
}

function messageOf(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message.trim() !== '') return error.message;
  if (typeof error === 'string' && error.trim() !== '') return error;
  return fallback;
}

function reveal(node: HTMLElement | null, options: ScrollIntoViewOptions): void {
  if (node !== null && typeof node.scrollIntoView === 'function') {
    node.scrollIntoView(options);
  }
}

function validBaseUrl(value: string): boolean {
  const url = value.trim();
  return (
    url.startsWith('https://') ||
    url.startsWith('http://127.0.0.1') ||
    url.startsWith('http://localhost')
  );
}

function validEnv(value: string): boolean {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(value.trim());
}

function uniqueModels(rows: CustomProviderModel[]): CustomProviderModel[] {
  const out: CustomProviderModel[] = [];
  const seen = new Set<string>();
  for (const row of rows) {
    const id = row.id.trim();
    if (id === '' || seen.has(id)) continue;
    seen.add(id);
    out.push({ id, name: row.name.trim() });
  }
  return out;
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

function credentialLabel(value: string): string {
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

function ModelPicker({
  catalog,
  selected,
  multiple,
  onApply,
  onClose,
}: {
  catalog: ProviderCatalog;
  selected: string[];
  multiple: boolean;
  onApply: (ids: string[]) => void;
  onClose(): void;
}) {
  const [query, setQuery] = useState('');
  const [picked, setPicked] = useState<Set<string>>(() => new Set(selected));
  const searchField = useRef<HTMLInputElement | null>(null);
  const search = query.trim().toLowerCase();
  const rows = catalog.models.filter((row) => {
    if (search === '') return true;
    return `${row.id} ${row.name}`.toLowerCase().includes(search);
  });
  const ids = rows.map((row) => row.id);

  useEffect(() => {
    searchField.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') {
        event.preventDefault();
        onClose();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);

  const toggle = (id: string): void => {
    setPicked((current) => {
      const next = new Set(current);
      if (multiple) {
        if (next.has(id)) next.delete(id);
        else next.add(id);
      } else {
        next.clear();
        next.add(id);
      }
      return next;
    });
  };

  const allVisiblePicked = ids.length > 0 && ids.every((id) => picked.has(id));

  return createPortal(
    <div
      className="settings-model-picker-layer"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <section
        className="settings-model-picker"
        data-testid="settings-model-picker"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-model-picker-title"
      >
        <header className="settings-model-picker-head">
          <div className="settings-model-picker-title">
            <strong id="settings-model-picker-title">
              {multiple
                ? ui('settings.custom.pickerTitle')
                : ui('settings.custom.pickerSingleTitle')}
            </strong>
            <p className="settings-note">
              {multiple
                ? ui('settings.custom.pickerHint')
                : ui('settings.custom.pickerSingleHint')}
            </p>
          </div>
          <button
            type="button"
            className="settings-model-picker-close"
            data-testid="settings-model-picker-close"
            aria-label={ui('settings.custom.pickerClose')}
            onClick={onClose}
          >
            ×
          </button>
        </header>
        <input
          className="settings-input settings-provider-text settings-model-picker-search"
          data-testid="settings-model-picker-search"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder={ui('settings.custom.pickerSearch')}
          spellCheck={false}
          autoComplete="off"
          aria-label={ui('settings.custom.pickerSearch')}
          ref={searchField}
        />
        <div className="settings-model-picker-tools">
          <button
            type="button"
            className="button button-ghost"
            data-testid="settings-model-picker-all"
            onClick={() => {
              setPicked((current) => {
                const next = new Set(current);
                if (allVisiblePicked) {
                  for (const id of ids) next.delete(id);
                } else {
                  for (const id of ids) next.add(id);
                }
                return next;
              });
            }}
            disabled={ids.length === 0}
          >
            {allVisiblePicked ? ui('settings.custom.pickerClear') : ui('settings.custom.pickerAll')}
          </button>
        </div>
        {rows.length === 0 ? (
          <p className="settings-note" data-testid="settings-model-picker-empty">
            {ui('settings.custom.pickerEmpty')}
          </p>
        ) : (
          <div className="settings-model-picker-list" role="group">
            {rows.map((row) => (
              <label
                className={`settings-model-picker-row${
                  picked.has(row.id) ? ' is-picked' : ''
                }`}
                key={row.id}
                data-testid={`settings-model-picker-row-${row.id}`}
              >
                <input
                  type={multiple ? 'checkbox' : 'radio'}
                  name="settings-model-picker-choice"
                  checked={picked.has(row.id)}
                  onChange={() => toggle(row.id)}
                />
                <span className="settings-model-picker-copy">
                  <code className="settings-model-id">{row.id}</code>
                </span>
              </label>
            ))}
          </div>
        )}
        <footer className="settings-model-picker-actions">
          <button type="button" className="button button-ghost" onClick={onClose}>
            {ui('settings.custom.pickerCancel')}
          </button>
          <button
            type="button"
            className="button button-primary"
            data-testid="settings-model-picker-apply"
            onClick={() => onApply([...picked])}
          >
            {multiple ? ui('settings.custom.pickerApply') : ui('settings.custom.pickerChoose')}
          </button>
        </footer>
      </section>
    </div>,
    document.querySelector('.settings-layer') ?? document.body,
  );
}

function ModelDirectory({
  models,
  onChange,
  model,
  onModelChange,
  multiple,
  onDiscover,
  busy,
  discovered,
  failure,
  pickerOpen,
  onPickerOpen,
  onPickerClose,
  onApply,
}: {
  models: CustomProviderModel[];
  onChange: (models: CustomProviderModel[]) => void;
  model: string;
  onModelChange: (model: string) => void;
  multiple: boolean;
  onDiscover: () => void;
  busy: boolean;
  discovered: ProviderCatalog | null;
  failure: string | null;
  pickerOpen: boolean;
  onPickerOpen: () => void;
  onPickerClose: () => void;
  onApply: (ids: string[]) => void;
}) {
  const selected = multiple ? models.map((row) => row.id) : model === '' ? [] : [model];
  const [dragIndex, setDragIndex] = useState<number | null>(null);

  function moveModel(from: number, to: number): void {
    if (from === to || from < 0 || to < 0 || from >= models.length || to >= models.length) {
      return;
    }
    const next = models.slice();
    const [row] = next.splice(from, 1);
    if (row === undefined) return;
    next.splice(to, 0, row);
    onChange(next);
  }
  return (
    <section className="settings-model-directory" data-testid="settings-model-directory">
      <header className="settings-model-directory-head">
        <div>
          <h4>{ui('settings.custom.modelDirectory')}</h4>
          <p className="settings-note">{ui('settings.custom.modelDirectoryHint')}</p>
        </div>
        <button
          type="button"
          className="button"
          data-testid="settings-custom-discover"
          disabled={busy}
          onClick={onDiscover}
        >
          {busy ? ui('settings.custom.discovering') : ui('settings.custom.discover')}
        </button>
      </header>

      {failure === null ? null : (
        <p className="settings-note settings-provider-error" role="alert">
          {failure}
        </p>
      )}
      {discovered === null ? null : (
        <p
          className={`settings-note settings-model-directory-status${
            discovered.ok ? ' is-ok' : ' is-error'
          }`}
          role="status"
        >
          {discovered.ok
            ? ui('settings.custom.fetchStatus', {
                v1: String(discovered.models.length),
              })
            : ui('settings.custom.fetchFailed')}
          {discovered.status > 0
            ? ` · ${ui('settings.provider.catalog.status', {
                v1: String(discovered.status),
                v2: String(discovered.latencyMs),
              })}`
            : ''}
          {discovered.message === '' ? '' : ` · ${discovered.message}`}
        </p>
      )}

      {multiple ? (
        <div className="settings-model-rows">
          {models.length === 0 ? (
            <p className="settings-note">{ui('settings.custom.modelsEmpty')}</p>
          ) : (
            models.map((row, index) => (
              <div
                className={`settings-model-row${dragIndex === index ? ' is-dragging' : ''}`}
                key={index}
                onDragOver={(event: DragEvent<HTMLDivElement>) => {
                  event.preventDefault();
                  event.dataTransfer.dropEffect = 'move';
                }}
                onDrop={(event: DragEvent<HTMLDivElement>) => {
                  event.preventDefault();
                  const from = Number(event.dataTransfer.getData('text/plain'));
                  if (Number.isInteger(from)) moveModel(from, index);
                  setDragIndex(null);
                }}
              >
                <span
                  className="settings-model-drag"
                  title={ui('settings.custom.dragModel')}
                  draggable
                  onDragStart={(event: DragEvent<HTMLSpanElement>) => {
                    setDragIndex(index);
                    event.dataTransfer.effectAllowed = 'move';
                    event.dataTransfer.setData('text/plain', String(index));
                  }}
                  onDragEnd={() => setDragIndex(null)}
                  aria-hidden="true"
                >
                  ⠿
                </span>
                <input
                  className="settings-input settings-provider-text"
                  data-testid={`settings-custom-model-id-${index}`}
                  value={row.id}
                  onChange={(event) => {
                    const next = models.slice();
                    next[index] = { ...row, id: event.target.value };
                    onChange(next);
                  }}
                  placeholder="deepseek-chat"
                  spellCheck={false}
                  autoComplete="off"
                  aria-label={ui('settings.custom.modelId')}
                />
                <input
                  className="settings-input settings-provider-text"
                  data-testid={`settings-custom-model-name-${index}`}
                  value={row.name}
                  onChange={(event) => {
                    const next = models.slice();
                    next[index] = { ...row, name: event.target.value };
                    onChange(next);
                  }}
                  placeholder={ui('settings.custom.modelName')}
                  autoComplete="off"
                  aria-label={ui('settings.custom.modelName')}
                />
                <button
                  type="button"
                  className="button button-ghost settings-model-row-remove"
                  data-testid={`settings-custom-model-remove-${index}`}
                  onClick={() => onChange(models.filter((_, at) => at !== index))}
                  aria-label={ui('settings.custom.removeModel')}
                  title={ui('settings.custom.removeModel')}
                >
                  ×
                </button>
              </div>
            ))
          )}
          <button
            type="button"
            className="button button-ghost settings-model-add"
            data-testid="settings-custom-add-model"
            onClick={() => onChange([...models, { id: '', name: '' }])}
          >
            + {ui('settings.custom.addModel')}
          </button>
        </div>
      ) : (
        <label className="settings-provider-field settings-model-single">
          <span>{ui('settings.custom.modelId')}</span>
          <span className="settings-provider-model-row">
            <input
              className="settings-input settings-provider-text"
              data-testid="settings-builtin-model"
              value={model}
              onChange={(event) => onModelChange(event.target.value)}
              placeholder="deepseek-v4"
              spellCheck={false}
              autoComplete="off"
            />
            {discovered !== null && discovered.ok && discovered.models.length > 0 ? (
              <button
                type="button"
                className="button button-ghost"
                data-testid="settings-builtin-model-pick"
                onClick={onPickerOpen}
              >
                {ui('settings.custom.pickerChoose')}
              </button>
            ) : null}
          </span>
          <span className="settings-note">{ui('settings.custom.modelSingleHint')}</span>
        </label>
      )}

      {pickerOpen && discovered !== null ? (
        <ModelPicker
          catalog={discovered}
          selected={selected}
          multiple={multiple}
          onApply={onApply}
          onClose={onPickerClose}
        />
      ) : null}
    </section>
  );
}

export function ProviderSetupPanel({
  target,
  writer,
  catalogDraft,
  onBack,
  onSaved,
  showBack = true,
}: ProviderSetupPanelProps) {
  const custom = target.kind === 'custom' ? target.provider : undefined;
  const builtin = target.kind === 'builtin' ? target.line : undefined;
  const [id, setId] = useState(custom?.id ?? '');
  const [label, setLabel] = useState(custom?.label ?? '');
  const [api, setApi] = useState(custom?.api ?? 'openai');
  const [baseUrl, setBaseUrl] = useState(custom?.baseUrl ?? '');
  const [apiKeyEnv, setApiKeyEnv] = useState(custom?.apiKeyEnv ?? '');
  const [models, setModels] = useState<CustomProviderModel[]>(custom?.models ?? []);
  const [key, setKey] = useState('');
  const [showKey, setShowKey] = useState(false);
  const [model, setModel] = useState(
    target.kind === 'builtin' ? target.currentModel : (custom?.activeModel ?? ''),
  );
  const [account, setAccount] = useState(
    target.kind === 'builtin' ? target.account : '',
  );
  const [busy, setBusy] = useState('');
  const [failure, setFailure] = useState<string | null>(null);
  const [discovered, setDiscovered] = useState<ProviderCatalog | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const first = useRef<HTMLInputElement | null>(null);
  const panel = useRef<HTMLElement | null>(null);

  const isCustom = target.kind === 'custom';
  const editing = custom !== undefined;
  const title = isCustom
    ? editing
      ? ui('settings.custom.editTitle', { v1: custom.label || custom.id })
      : ui('settings.custom.addTitle')
    : ui('settings.provider.setup.title', { v1: builtin?.label || builtin?.id || '' });

  useEffect(() => {
    const frame = requestAnimationFrame(() => {
      first.current?.focus({ preventScroll: true });
      // The custom page owns the tabs; scroll the whole page into view so the
      // tabs do not slide above the viewport when the first field takes focus.
      const target = showBack
        ? panel.current
        : ((panel.current?.closest('.settings-custom') as HTMLElement | null) ?? panel.current);
      reveal(target, { block: 'start' });
    });
    return () => cancelAnimationFrame(frame);
  }, [showBack]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape' && busy === '') {
        event.preventDefault();
        onBack();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [busy, onBack]);

  const credentialKnown = isCustom
    ? custom !== undefined && custom.credential !== 'missing'
    : target.kind === 'builtin' && target.credential !== 'missing';

  const hints = useMemo(() => {
    if (isCustom) {
      return [ui('settings.custom.apiKeyEnvHint')];
    }
    return [ui('settings.provider.setup.builtin.hint')];
  }, [isCustom]);

  function draftRequest(): ProviderCatalogDraftRequest | null {
    if (isCustom) {
      if (baseUrl.trim() === '') {
        setFailure(ui('settings.custom.urlRequired'));
        return null;
      }
      if (!validBaseUrl(baseUrl)) {
        setFailure(ui('settings.custom.urlHttpsRequired'));
        return null;
      }
      if (apiKeyEnv.trim() !== '' && !validEnv(apiKeyEnv)) {
        setFailure(ui('settings.custom.envInvalid'));
        return null;
      }
      if (key.trim() === '' && apiKeyEnv.trim() === '' && !credentialKnown) {
        setFailure(ui('settings.custom.fetchCredentialRequired'));
        return null;
      }
      return {
        provider: id.trim(),
        api,
        baseUrl: baseUrl.trim(),
        apiKeyEnv: apiKeyEnv.trim(),
        key: key.trim(),
      };
    }
    if (target.kind !== 'builtin') return null;
    const endpoint = target.line.endpoint.trim();
    const loopback =
      endpoint.startsWith('127.0.0.1') || endpoint.startsWith('localhost');
    return {
      provider: target.line.id,
      api: target.line.api,
      baseUrl: endpoint === '' ? '' : `${loopback ? 'http' : 'https'}://${endpoint}`,
      apiKeyEnv: '',
      key: key.trim(),
    };
  }

  async function discover(): Promise<void> {
    if (catalogDraft === undefined) {
      setFailure(ui('settings.custom.discoverUnavailable'));
      return;
    }
    const request = draftRequest();
    if (request === null) return;
    setBusy('discover');
    setFailure(null);
    setDiscovered(null);
    setPickerOpen(false);
    try {
      const reply = await catalogDraft(request);
      setDiscovered(reply);
      if (!reply.ok) {
        setFailure(reply.message || ui('settings.custom.discoverFailed'));
        return;
      }
      if (reply.models.length === 0) {
        setFailure(ui('settings.custom.discoverEmpty'));
        return;
      }
      setPickerOpen(true);
    } catch (error) {
      setFailure(messageOf(error, ui('settings.custom.discoverFailed')));
    } finally {
      setBusy('');
    }
  }

  function applyPicked(ids: string[]): void {
    const picked = (discovered?.models ?? []).filter((row) => ids.includes(row.id));
    if (isCustom) {
      const returned = new Set((discovered?.models ?? []).map((row) => row.id));
      const next: CustomProviderModel[] = [];
      // A configured model the endpoint did not return is kept: discovery
      // updates only what the endpoint can see. Fetched models that were
      // unchecked are removed.
      for (const row of models) {
        if (!returned.has(row.id) || ids.includes(row.id)) next.push(row);
      }
      for (const row of picked) {
        if (!next.some((model) => model.id === row.id)) {
          next.push({ id: row.id, name: row.name });
        }
      }
      setModels(next);
    } else if (picked[0] !== undefined) {
      setModel(picked[0].id);
    }
    setPickerOpen(false);
  }

  function validateCustom(): CustomProviderRequest | null {
    if (!/^[a-z0-9][a-z0-9_-]{0,63}$/.test(id.trim())) {
      setFailure(ui('settings.custom.idInvalid'));
      return null;
    }
    if (label.trim() === '') {
      setFailure(ui('settings.custom.labelRequired'));
      return null;
    }
    if (!validBaseUrl(baseUrl)) {
      setFailure(ui('settings.custom.urlHttpsRequired'));
      return null;
    }
    if (apiKeyEnv.trim() !== '' && !validEnv(apiKeyEnv)) {
      setFailure(ui('settings.custom.envInvalid'));
      return null;
    }
    const cleaned = uniqueModels(models);
    if (cleaned.length === 0) {
      setFailure(ui('settings.custom.modelsRequired'));
      return null;
    }
    if (
      key.trim() === '' &&
      apiKeyEnv.trim() === '' &&
      !credentialKnown
    ) {
      setFailure(ui('settings.custom.credentialRequired'));
      return null;
    }
    return {
      id: id.trim(),
      label: label.trim(),
      api,
      baseUrl: baseUrl.trim(),
      apiKeyEnv: apiKeyEnv.trim(),
      models: cleaned,
    };
  }

  async function save(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (writer === undefined) return;
    if (isCustom) {
      if (writer.saveCustomProvider === undefined) return;
      const request = validateCustom();
      if (request === null) return;
      setBusy('save');
      setFailure(null);
      try {
        let reply = await writer.saveCustomProvider(request);
        const firstModel = request.models[0]?.id;
        if (key.trim() !== '' && firstModel !== undefined && writer.setProviderKey !== undefined) {
          await writer.setProviderKey(request.id, key.trim(), firstModel, '');
          if (writer.customProviders !== undefined) {
            reply = await writer.customProviders();
          }
          onSaved(ui('settings.custom.savedWithKey', { v1: request.label }), reply);
        } else {
          onSaved(reply.message || ui('settings.custom.saved', { v1: request.label }), reply);
        }
        setKey('');
      } catch (error) {
        setFailure(messageOf(error, ui('settings.provider.writeFailed')));
      } finally {
        setBusy('');
      }
      return;
    }
    if (target.kind !== 'builtin') return;
    if (model.trim() === '') {
      setFailure(ui('settings.custom.modelRequired'));
      return;
    }
    setBusy('save');
    setFailure(null);
    try {
      let message = '';
      if (key.trim() !== '' && writer.setProviderKey !== undefined) {
        const reply = await writer.setProviderKey(
          target.line.id,
          key.trim(),
          model.trim(),
          account.trim(),
        );
        message = reply.message;
      } else {
        const reply = await writer.selectProvider(
          target.line.id,
          model.trim(),
          account.trim(),
        );
        message = reply.message;
      }
      setKey('');
      onSaved(message || ui('settings.provider.setup.saved', { v1: target.line.label }));
    } catch (error) {
      setFailure(messageOf(error, ui('settings.provider.writeFailed')));
    } finally {
      setBusy('');
    }
  }

  return (
    <section
      ref={panel}
      className="settings-provider-setup"
      data-testid="settings-provider-setup"
      aria-labelledby="settings-provider-setup-title"
    >
      <header className="settings-provider-setup-head">
        {showBack ? (
          <button
            type="button"
            className="settings-provider-setup-back"
            data-testid="settings-provider-setup-back"
            onClick={onBack}
            disabled={busy !== ''}
          >
            ← {ui('settings.custom.back')}
          </button>
        ) : null}
        <div>
          <h3 id="settings-provider-setup-title">{title}</h3>
          <p className="settings-note">
            {isCustom
              ? ui('settings.custom.hint')
              : ui('settings.provider.setup.builtin.lead')}
          </p>
        </div>
      </header>

      <form className="settings-provider-setup-form" onSubmit={(event) => void save(event)}>
        {isCustom ? (
          <div className="settings-provider-setup-grid">
            <label className="settings-provider-field">
              <span>{ui('settings.custom.id')}</span>
              <input
                ref={first}
                className="settings-input settings-provider-text"
                data-testid="settings-custom-id"
                value={id}
                onChange={(event) => setId(event.target.value)}
                placeholder="company-gateway"
                spellCheck={false}
                autoComplete="off"
                disabled={editing}
              />
              <span className="settings-note">{ui('settings.custom.idHint')}</span>
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.custom.label')}</span>
              <input
                className="settings-input settings-provider-text"
                data-testid="settings-custom-label"
                value={label}
                onChange={(event) => setLabel(event.target.value)}
                placeholder={ui('settings.custom.labelPlaceholder')}
                autoComplete="off"
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.custom.baseUrl')}</span>
              <input
                className="settings-input settings-provider-text"
                data-testid="settings-custom-base-url"
                value={baseUrl}
                onChange={(event) => setBaseUrl(event.target.value)}
                placeholder="https://gateway.example.com/v1"
                spellCheck={false}
                autoComplete="off"
              />
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.custom.protocol')}</span>
              <select
                className="settings-input settings-provider-text"
                data-testid="settings-custom-api"
                value={api}
                onChange={(event) => setApi(event.target.value)}
              >
                {PROTOCOLS.map((protocol) => (
                  <option key={protocol.value} value={protocol.value}>
                    {protocol.label}
                  </option>
                ))}
              </select>
            </label>
            <label className="settings-provider-field">
              <span>{ui('settings.custom.key')}</span>
              <span className="settings-secret-input">
                <input
                  className="settings-input settings-provider-text"
                  data-testid="settings-custom-key"
                  type={showKey ? 'text' : 'password'}
                  value={key}
                  onChange={(event) => setKey(event.target.value)}
                  autoComplete="off"
                  spellCheck={false}
                  placeholder={
                    editing
                      ? ui('settings.custom.keyKeepPlaceholder')
                      : ui('settings.custom.keyPlaceholder')
                  }
                />
                <button
                  type="button"
                  className="settings-secret-toggle"
                  data-testid="settings-custom-key-toggle"
                  aria-label={showKey ? ui('settings.custom.hideKey') : ui('settings.custom.showKey')}
                  title={showKey ? ui('settings.custom.hideKey') : ui('settings.custom.showKey')}
                  aria-pressed={showKey}
                  onClick={() => setShowKey((current) => !current)}
                >
                  <EyeIcon open={showKey} />
                </button>
              </span>
              <span className="settings-note">
                {editing ? ui('settings.custom.keyEditHint') : ui('settings.custom.keyHint')}
              </span>
            </label>
            <details className="settings-provider-advanced">
              <summary>{ui('settings.custom.advanced')}</summary>
              <label className="settings-provider-field">
                <span>{ui('settings.custom.apiKeyEnv')}</span>
                <input
                  className="settings-input settings-provider-text"
                  data-testid="settings-custom-key-env"
                  value={apiKeyEnv}
                  onChange={(event) => setApiKeyEnv(event.target.value)}
                  placeholder="COMPANY_LLM_KEY"
                  spellCheck={false}
                  autoComplete="off"
                />
                <span className="settings-note">{ui('settings.custom.apiKeyEnvHint')}</span>
              </label>
            </details>
          </div>
        ) : target.kind === 'builtin' ? (
          <>
            <div className="settings-provider-setup-facts" data-testid="settings-provider-setup-facts">
              <div>
                <span>{ui('settings.provider.api')}</span>
                <strong>{protocolLabel(target.line.api)}</strong>
              </div>
              <div>
                <span>{ui('settings.provider.endpoint')}</span>
                <strong title={target.line.endpoint}>
                  {target.line.endpoint || ui('settings.provider.endpointDynamic')}
                </strong>
              </div>
              <div>
                <span>{ui('settings.provider.credential')}</span>
                <strong>{credentialLabel(target.credential)}</strong>
              </div>
            </div>
            <div className="settings-provider-setup-grid">
              <label className="settings-provider-field">
                <span>{ui('settings.provider.key.value')}</span>
                <span className="settings-secret-input">
                  <input
                    ref={first}
                    className="settings-input settings-provider-text"
                    data-testid="settings-provider-setup-key"
                    type={showKey ? 'text' : 'password'}
                    value={key}
                    onChange={(event) => setKey(event.target.value)}
                    autoComplete="off"
                    spellCheck={false}
                    placeholder={ui('settings.provider.setup.builtin.keyPlaceholder')}
                  />
                  <button
                    type="button"
                    className="settings-secret-toggle"
                    data-testid="settings-provider-setup-key-toggle"
                    aria-label={showKey ? ui('settings.custom.hideKey') : ui('settings.custom.showKey')}
                    title={showKey ? ui('settings.custom.hideKey') : ui('settings.custom.showKey')}
                    aria-pressed={showKey}
                    onClick={() => setShowKey((current) => !current)}
                  >
                    <EyeIcon open={showKey} />
                  </button>
                </span>
                <span className="settings-note">{ui('settings.provider.setup.builtin.keyHint')}</span>
              </label>
              {target.accountSeparated ? (
                <label className="settings-provider-field">
                  <span>{ui('settings.provider.account')}</span>
                  <input
                    className="settings-input settings-provider-text"
                    data-testid="settings-provider-setup-account"
                    value={account}
                    onChange={(event) => setAccount(event.target.value)}
                    placeholder={ui('settings.provider.account.placeholder')}
                    spellCheck={false}
                    autoComplete="off"
                  />
                  <span className="settings-note">{ui('settings.provider.account.hint')}</span>
                </label>
              ) : null}
            </div>
          </>
        ) : null}

        <ModelDirectory
          models={models}
          onChange={setModels}
          model={model}
          onModelChange={setModel}
          multiple={isCustom}
          onDiscover={() => void discover()}
          busy={busy === 'discover'}
          discovered={discovered}
          failure={failure}
          pickerOpen={pickerOpen}
          onPickerOpen={() => setPickerOpen(true)}
          onPickerClose={() => setPickerOpen(false)}
          onApply={applyPicked}
        />

        {hints.map((hint) => (
          <p className="settings-note" key={hint}>
            {hint}
          </p>
        ))}

        <footer className="settings-provider-setup-actions">
          <button
            type="button"
            className="button button-ghost"
            onClick={onBack}
            disabled={busy !== ''}
          >
            {ui('settings.custom.cancel')}
          </button>
          <button
            type="submit"
            className="button button-primary"
            data-testid={isCustom ? 'settings-custom-save' : 'settings-provider-setup-save'}
            disabled={busy !== ''}
          >
            {busy === 'save'
              ? ui('settings.custom.saving')
              : isCustom
                ? editing
                  ? ui('settings.custom.saveChanges')
                  : ui('settings.custom.create')
                : ui('settings.provider.setup.save')}
          </button>
        </footer>
        <p className="settings-note settings-provider-setup-note">
          {isCustom ? ui('settings.custom.restartHint') : ui('settings.provider.write.note')}
        </p>
      </form>
    </section>
  );
}
