// The model field shared by the landing composer and the classic session
// composer.
//
// The page used to ask for a raw id in a bare text input — you had to remember
// `workbuddy/deepseek-v4.1-flash` and spell it exactly. The host shell already
// reads the live upstream catalogue for its picker; this is the same list, with
// the same rule: never invent a model, never fall back to a saved allowlist.
//
// It stays a native <select>: one control, keyboard and screen-reader
// behaviour for free, and the browser's own popup on touch. When the catalogue
// cannot be read the field degrades to the old text input instead of locking —
// a live server that still answers is better than a dead dropdown.
import { useEffect, useRef, useState } from 'react';
import type { JSX } from 'react';
import type { AgentApi } from '../../api/core/client';
import type { ProviderCatalog, ProviderCatalogModel } from '../../api/providers/models';
import { t as ui } from '../../i18n';
import { usePluginModelDirectories } from '../../plugins/runtime';

/** Only the three reads/writes this control makes. */
type ModelApi = Pick<AgentApi, 'providerCatalog' | 'selectModel' | 'currentModel'>;

export interface ModelChipProps {
  api: ModelApi;
  /**
   * Controlled id. Omit it to let the chip own the label — a session composer
   * has no reliable start value, so the chip asks `/api/providers/model`.
   */
  value?: string;
  /** Called for every pick, before any persist attempt. */
  onChange?: (model: string) => void;
  /**
   * Optional process-level switch. Omitted on the landing page, where the pick
   * only travels with the create request; supplied in a session, where the
   * running runner has to move to the new id for the next turn.
   */
  persist?: (model: string) => Promise<{ model: string }>;
  disabled?: boolean;
  testId?: string;
  className?: string;
  /** Adds a "default" row for the empty id (landing page only). */
  allowDefault?: boolean;
}

function contextLabel(row: ProviderCatalogModel): string {
  if (row.contextWindowTokens <= 0) return '';
  const tokens = row.contextWindowTokens;
  // 一亿 token 级的窗口写成 1049K 读不出量级，改成 1M / 1.3M。
  if (tokens >= 1_000_000) {
    const millions = tokens / 1_000_000;
    return `${millions >= 10 ? Math.round(millions) : millions.toFixed(1).replace(/\.0$/, '')}M`;
  }
  const thousands = tokens / 1000;
  return thousands >= 10 ? `${Math.round(thousands)}K` : `${thousands.toFixed(1)}K`;
}

function optionLabel(row: ProviderCatalogModel): string {
  const name = row.name.trim() === '' ? row.id : row.name.trim();
  const ctx = contextLabel(row);
  return ctx === '' ? name : `${name} · ${ctx}`;
}

export function ModelChip({
  api,
  value,
  onChange,
  persist,
  disabled = false,
  testId,
  className,
  allowDefault = false,
}: ModelChipProps): JSX.Element {
  const [catalog, setCatalog] = useState<ProviderCatalog | null>(null);
  const [inner, setInner] = useState('');
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const live = useRef(true);
  // 插件通过 ctx.modelDirectories.register 贡献的模型目录：和宿主目录合并，
  // 同 id 以宿主条目为准，插件只补缺。
  const pluginDirectories = usePluginModelDirectories();

  const current = value ?? inner;
  const pick = (next: string): void => {
    if (value === undefined) setInner(next);
    onChange?.(next);
  };

  const load = (): void => {
    setLoading(true);
    setError(null);
    api.providerCatalog('', '').then(
      (reply) => {
        if (!live.current) return;
        setCatalog(reply);
        setLoading(false);
        if (!reply.ok && reply.models.length === 0) {
          setError(reply.message === '' ? ui('morrow.composer.modelLoadFailed') : reply.message);
        }
      },
      (cause: unknown) => {
        if (!live.current) return;
        setLoading(false);
        setError(cause instanceof Error ? cause.message : String(cause));
      },
    );
  };

  useEffect(() => {
    live.current = true;
    load();
    return () => {
      live.current = false;
    };
    // The api object is created once per app; the catalogue is read once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  // A session record may predate the live switch, so an empty label asks the
  // process what it is actually running — the same call the host shell makes.
  useEffect(() => {
    if (current !== '' || allowDefault) return;
    let alive = true;
    api.currentModel().then(
      (reply) => {
        if (alive && reply.model !== '') pick(reply.model);
      },
      () => {
        // No route, no label. The picker still works.
      },
    );
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, current, allowDefault]);

  const hostModels = loading ? [] : (catalog?.models ?? []);
  const seenIds = new Set(hostModels.map((row) => row.id));
  const extraModels: ProviderCatalogModel[] = [];
  for (const directory of pluginDirectories) {
    for (const model of directory.models) {
      if (seenIds.has(model.id)) continue;
      seenIds.add(model.id);
      extraModels.push({
        id: model.id,
        name: model.name ?? model.id,
        contextWindowTokens: model.contextWindowTokens ?? 0,
        maxOutputTokens: 0,
        reasoning: false,
        reasoningEfforts: [],
        capabilities: [],
        configured: true,
      });
    }
  }
  const models = [...hostModels, ...extraModels];
  const known = models.some((row) => row.id === current);
  const rows = models;

  if (rows.length === 0) {
    // Degraded: no catalogue (loading, empty, or unreadable). Type the id the
    // old way; the title always says why the list is missing.
    return (
      <span className={`model-chip model-chip-plain${className === undefined ? '' : ` ${className}`}`}>
        <input
          type="text"
          className="model-chip-input mono"
          data-testid={testId}
          value={current}
          placeholder={loading ? ui('读取中…') : ui('默认模型')}
          aria-label={ui('ui.98fd0cbd9c')}
          title={error ?? undefined}
          spellCheck={false}
          disabled={disabled}
          onChange={(event) => pick(event.currentTarget.value)}
        />
        {error !== null && (
          <button
            type="button"
            className="model-chip-retry"
            title={error}
            onClick={load}
          >
            {ui('重试')}
          </button>
        )}
      </span>
    );
  }

  return (
    <span className={`model-chip${className === undefined ? '' : ` ${className}`}`}>
      <select
        className="model-chip-select"
        data-testid={testId}
        value={current}
        aria-label={ui('ui.98fd0cbd9c')}
        title={failure ?? (error ?? undefined)}
        disabled={disabled || busy}
        onChange={(event) => {
          const next = event.currentTarget.value;
          pick(next);
          // 空 id 是「默认模型」那一行，它不是一次切换：不能拿空串去问服务端。
          if (persist === undefined || next === '') return;
          setBusy(true);
          setFailure(null);
          persist(next).then(
            (reply) => {
              if (!live.current) return;
              setBusy(false);
              pick(reply.model);
            },
            (cause: unknown) => {
              if (!live.current) return;
              setBusy(false);
              setFailure(cause instanceof Error ? cause.message : String(cause));
              // Put the control back where the process actually is: a select
              // showing the id it refused would be a lie about the next turn.
              api.currentModel().then(
                (reply) => {
                  if (live.current && reply.model !== '') pick(reply.model);
                },
                () => pick(current),
              );
            },
          );
        }}
      >
        {allowDefault && <option value="">{ui('默认模型')}</option>}
        {!known && current !== '' && <option value={current}>{current}</option>}
        {rows.map((row) => (
          <option key={row.id} value={row.id}>{optionLabel(row)}</option>
        ))}
      </select>
      {failure !== null && <span className="model-chip-error" role="alert">{failure}</span>}
    </span>
  );
}
