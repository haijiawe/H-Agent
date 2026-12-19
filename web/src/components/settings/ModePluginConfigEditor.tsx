// 模式级插件配置：设置页里的 `plugins.json` 图形化编辑器。
//
// 一个模式只列出外部插件（内置插件没有模式配置）。每个外部插件一张卡片：
// 配置 JSON、环境变量键值对、权限收窄。保存走 PUT /api/workbenches/{slug}/plugins，
// 服务端先用 `load_mode_config` 同一套规则校验，再原子替换 plugins.json。
import { useEffect, useState } from 'react';
import type {
  WorkbenchPluginConfig,
  WorkbenchPluginsConfig,
  WorkbenchPluginsDraft,
} from '../../api/core/types';
import { saveWorkbenchPlugins, workbenchPlugins } from '../../api/workspace/workbenches';
import { t } from '../../i18n';

export interface ModePluginConfigEditorProps {
  slug: string;
  name: string;
  onBack(): void;
}

interface EnvRow {
  key: string;
  value: string;
}

interface EditorItem {
  id: string;
  name: string;
  description: string;
  status: string;
  version: string;
  declaredPermissions: string[];
  configText: string;
  env: EnvRow[];
  narrow: boolean;
  selected: string[];
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === 'string') : [];
}

function fromConfig(plugin: WorkbenchPluginConfig): EditorItem {
  const env: EnvRow[] = Object.entries(plugin.env ?? {}).map(([key, value]) => ({
    key,
    value,
  }));
  const permissions = Array.isArray(plugin.permissions) ? plugin.permissions : null;
  const declaredPermissions = strings(plugin.declaredPermissions);
  return {
    id: plugin.id,
    name: text(plugin.name) || plugin.id,
    description: text(plugin.description),
    status: text(plugin.status) || 'ready',
    version: text(plugin.version),
    declaredPermissions,
    configText: JSON.stringify(plugin.config ?? {}, null, 2),
    env,
    narrow: permissions !== null,
    selected: permissions ?? declaredPermissions,
  };
}

function itemsFromConfig(config: WorkbenchPluginsConfig): EditorItem[] {
  const plugins = Array.isArray(config.plugins) ? config.plugins : [];
  return plugins.map(fromConfig);
}

function parsePluginConfig(item: EditorItem): { value: unknown } | { error: string } {
  const textValue = item.configText.trim();
  if (textValue === '') return { value: {} };
  try {
    return { value: JSON.parse(textValue) };
  } catch (failure) {
    return {
      error: t('{v1} 的配置不是合法 JSON：{v2}', {
        v1: item.id,
        v2: errorText(failure),
      }),
    };
  }
}

function collectEnv(item: EditorItem): { value: Record<string, string> } | { error: string } {
  const value: Record<string, string> = {};
  const seen = new Map<string, string>();
  for (const row of item.env) {
    const key = row.key.trim();
    if (key === '' && row.value === '') continue;
    if (key === '') {
      return { error: t('{v1} 的环境变量名不能为空。', { v1: item.id }) };
    }
    const folded = key.toLowerCase();
    if (seen.has(folded)) {
      return {
        error: t('{v1} 的环境变量 {v2} 重复了。', { v1: item.id, v2: key }),
      };
    }
    seen.set(folded, key);
    value[key] = row.value;
  }
  return { value };
}

export function ModePluginConfigEditor({ slug, name, onBack }: ModePluginConfigEditorProps) {
  const [items, setItems] = useState<EditorItem[] | null>(null);
  const [path, setPath] = useState('');
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setProblem(null);
    void workbenchPlugins(slug)
      .then((config) => {
        if (cancelled) return;
        setItems(itemsFromConfig(config));
        setPath(text(config.path));
      })
      .catch((failure) => {
        if (cancelled) return;
        setProblem(errorText(failure));
        setItems(null);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [slug, reloadKey]);

  const updateItem = (id: string, change: (item: EditorItem) => EditorItem): void => {
    setItems((current) =>
      current === null
        ? current
        : current.map((item) => (item.id === id ? change(item) : item)),
    );
  };

  const save = async (): Promise<void> => {
    if (items === null) return;
    const draft: WorkbenchPluginsDraft = { plugins: [] };
    for (const item of items) {
      const parsed = parsePluginConfig(item);
      if ('error' in parsed) {
        setProblem(parsed.error);
        setNotice(null);
        return;
      }
      const env = collectEnv(item);
      if ('error' in env) {
        setProblem(env.error);
        setNotice(null);
        return;
      }
      const declared = new Set(item.declaredPermissions);
      const permissions = item.narrow
        ? item.selected.filter((permission) => declared.has(permission))
        : null;
      draft.plugins.push({
        id: item.id,
        config: parsed.value,
        env: env.value,
        permissions,
      });
    }
    setBusy(true);
    setProblem(null);
    setNotice(null);
    try {
      const saved = await saveWorkbenchPlugins(slug, draft);
      setItems(itemsFromConfig(saved));
      setPath(text(saved.path));
      setNotice(t('已保存插件配置；下一轮对话即生效，无需重启。'));
    } catch (failure) {
      setProblem(errorText(failure));
    } finally {
      setBusy(false);
    }
  };

  const back = (
    <button
      type="button"
      className="button"
      data-testid="mode-plugins-back"
      onClick={onBack}
      disabled={busy}
    >
      {t('返回')}
    </button>
  );

  if (loading && items === null) {
    return (
      <section className="settings-general-block" data-testid="mode-plugins-editor">
        <div className="settings-general-head">
          <h3>{t('插件配置 · {v1}', { v1: name })}</h3>
        </div>
        <p className="settings-note">{t('正在读取插件配置…')}</p>
        <div className="settings-actions">{back}</div>
      </section>
    );
  }

  if (items === null) {
    return (
      <section className="settings-general-block" data-testid="mode-plugins-editor">
        <div className="settings-general-head">
          <h3>{t('插件配置 · {v1}', { v1: name })}</h3>
        </div>
        {problem !== null && (
          <p className="settings-error" role="alert" data-testid="mode-plugins-error">
            {problem}
          </p>
        )}
        <div className="settings-actions">
          {back}
          <button
            type="button"
            className="button"
            onClick={() => setReloadKey((value) => value + 1)}
          >
            {t('重试')}
          </button>
        </div>
      </section>
    );
  }

  return (
    <section
      className="settings-general-block"
      data-testid="mode-plugins-editor"
      data-slug={slug}
    >
      <div className="settings-general-head">
        <h3>{t('插件配置 · {v1}', { v1: name })}</h3>
        <p>
          {t('这里编辑该模式的 plugins.json：每个外部插件可单独设置 config、环境变量与被收窄的权限；保存后下一轮对话生效。')}
        </p>
        {path !== '' && <p><code className="settings-pack-code">{path}</code></p>}
      </div>
      {notice !== null && (
        <p className="settings-note" role="status" data-testid="mode-plugins-notice">
          {notice}
        </p>
      )}
      {problem !== null && (
        <p className="settings-error" role="alert" data-testid="mode-plugins-error">
          {problem}
        </p>
      )}
      {items.length === 0 ? (
        <p className="settings-note">
          {t('该模式的 plugins: 里还没有外部插件。先在智能体定义里把已安装插件名加入“插件”列表，再回来配置。')}
        </p>
      ) : (
        <div className="settings-card-list">
          {items.map((item) => (
            <article
              className="settings-card"
              key={item.id}
              data-testid="mode-plugins-card"
              data-plugin={item.id}
            >
              <div className="settings-card-title">
                <span>{item.name}</span>
                <code className="settings-pack-code">{item.id}</code>
                {item.status === 'missing' && (
                  <span className="settings-badge settings-badge-danger">{t('缺失')}</span>
                )}
                {item.version !== '' && (
                  <span className="settings-pack-code">v{item.version}</span>
                )}
              </div>
              <p className="settings-card-text">{item.description}</p>
              <p className="settings-pack-facts">
                <span>
                  {t('声明权限 {v1}', {
                    v1:
                      item.declaredPermissions.length === 0
                        ? t('无')
                        : item.declaredPermissions.join(', '),
                  })}
                </span>
              </p>
              <label className="settings-field">
                <span className="settings-label">{t('配置 JSON')}</span>
                <textarea
                  className="input settings-admin-textarea is-body"
                  data-testid={`mode-plugins-config-${item.id}`}
                  value={item.configText}
                  disabled={busy}
                  spellCheck={false}
                  onChange={(event) => {
                    const value = event.currentTarget.value;
                    updateItem(item.id, (current) => ({ ...current, configText: value }));
                  }}
                />
              </label>
              <div className="settings-field">
                <span className="settings-label">{t('环境变量')}</span>
                {item.env.length === 0 ? (
                  <p className="settings-note">{t('没有额外环境变量。')}</p>
                ) : (
                  item.env.map((row, index) => (
                    <div className="settings-actions" key={index}>
                      <input
                        className="settings-input"
                        aria-label={t('环境变量名')}
                        data-testid={`mode-plugins-env-key-${item.id}-${index}`}
                        value={row.key}
                        placeholder="KEY"
                        disabled={busy}
                        onChange={(event) => {
                          const value = event.currentTarget.value;
                          updateItem(item.id, (current) => ({
                            ...current,
                            env: current.env.map((entry, at) =>
                              at === index ? { ...entry, key: value } : entry,
                            ),
                          }));
                        }}
                      />
                      <input
                        className="settings-input"
                        aria-label={t('环境变量值')}
                        data-testid={`mode-plugins-env-value-${item.id}-${index}`}
                        value={row.value}
                        placeholder="value"
                        disabled={busy}
                        onChange={(event) => {
                          const value = event.currentTarget.value;
                          updateItem(item.id, (current) => ({
                            ...current,
                            env: current.env.map((entry, at) =>
                              at === index ? { ...entry, value } : entry,
                            ),
                          }));
                        }}
                      />
                      <button
                        type="button"
                        className="button"
                        data-testid={`mode-plugins-env-remove-${item.id}-${index}`}
                        disabled={busy}
                        onClick={() => {
                          updateItem(item.id, (current) => ({
                            ...current,
                            env: current.env.filter((_, at) => at !== index),
                          }));
                        }}
                      >
                        {t('移除')}
                      </button>
                    </div>
                  ))
                )}
                <div className="settings-actions">
                  <button
                    type="button"
                    className="button"
                    data-testid={`mode-plugins-env-add-${item.id}`}
                    disabled={busy}
                    onClick={() => {
                      updateItem(item.id, (current) => ({
                        ...current,
                        env: [...current.env, { key: '', value: '' }],
                      }));
                    }}
                  >
                    {t('添加环境变量')}
                  </button>
                </div>
              </div>
              <div className="settings-field">
                <span className="settings-label">{t('权限')}</span>
                {item.declaredPermissions.length === 0 ? (
                  <p className="settings-note">
                    {t('该插件未声明权限，模式配置不能为它增加权限。')}
                  </p>
                ) : (
                  <>
                    <label className="settings-check settings-check-wide">
                      <input
                        type="checkbox"
                        data-testid={`mode-plugins-narrow-${item.id}`}
                        checked={item.narrow}
                        disabled={busy}
                        onChange={(event) => {
                          const checked = event.currentTarget.checked;
                          updateItem(item.id, (current) => ({
                            ...current,
                            narrow: checked,
                            selected: checked
                              ? current.selected.filter((permission) =>
                                  current.declaredPermissions.includes(permission),
                                )
                              : current.declaredPermissions,
                          }));
                        }}
                      />
                      <span>{t('仅授予所选权限（收窄插件声明的权限）')}</span>
                    </label>
                    {!item.narrow ? (
                      <p className="settings-note">
                        {t('当前使用插件声明的全部权限：{v1}', {
                          v1: item.declaredPermissions.join(', '),
                        })}
                      </p>
                    ) : (
                      <div className="settings-card-list">
                        {item.declaredPermissions.map((permission) => (
                          <label className="settings-check" key={permission}>
                            <input
                              type="checkbox"
                              data-testid={`mode-plugins-permission-${item.id}-${permission}`}
                              checked={item.selected.includes(permission)}
                              disabled={busy}
                              onChange={(event) => {
                                const checked = event.currentTarget.checked;
                                updateItem(item.id, (current) => ({
                                  ...current,
                                  selected: checked
                                    ? [...current.selected, permission].filter(
                                        (entry, at, all) => all.indexOf(entry) === at,
                                      )
                                    : current.selected.filter((entry) => entry !== permission),
                                }));
                              }}
                            />
                            <span>{permission}</span>
                          </label>
                        ))}
                      </div>
                    )}
                  </>
                )}
              </div>
            </article>
          ))}
        </div>
      )}
      <div className="settings-actions">
        {back}
        {items.length > 0 && (
          <button
            type="button"
            className="button button-primary"
            data-testid="mode-plugins-save"
            onClick={() => void save()}
            disabled={busy}
          >
            {busy ? t('保存中…') : t('保存插件配置')}
          </button>
        )}
      </div>
    </section>
  );
}