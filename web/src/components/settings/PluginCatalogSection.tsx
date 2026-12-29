// 插件目录：一句「这台机器上现在能装什么能力」的答案。
//
// 目录合并三类来源：编译进二进制的内置预设模块、<dataDir>/plugins 与
// market/bundles 下的进程插件、以及声明了 contributes.ui 的界面插件。
// 发现过程不启动任何插件进程。模式通过 WORKBENCH.md 的 plugins: 列表组合
// 它们；文件修改后下一轮对话自动生效，也可以在这里点一次重新扫描。
import { useEffect, useRef, useState } from 'react';
import type { PluginCatalog, PluginInfo } from '../../api/core/types';
import type { PluginImportReply } from '../../api/core/client';
import {
  callPluginTool,
  importPlugin,
  pluginCatalog,
  reloadPluginCatalog,
  setPluginEnabled,
} from '../../api/workspace/workbenches';
import { t } from '../../i18n';
import { PluginSlot, usePluginRuntimeSnapshot } from '../../plugins/runtime';

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function summary(values: readonly string[] | undefined): string {
  if (values === undefined || values.length === 0) return '—';
  if (values.length === 1 && values[0] === '*') return t('全部');
  return values.join(', ');
}

function toolsLabel(values: readonly string[]): string {
  if (values.length === 1 && values[0] === '*') return t('工具 全部');
  return t('工具 {v1} 个', { v1: String(values.length) });
}

function panelUrl(plugin: PluginInfo): string | null {
  if (plugin.ui === undefined) return null;
  const entry = plugin.ui.entry.split('/').map(encodeURIComponent).join('/');
  const revision = plugin.ui.revision ?? '';
  const query = revision === '' ? '' : `?rev=${encodeURIComponent(revision)}`;
  return `/api/periphery/ui/${encodeURIComponent(plugin.id)}/${entry}${query}`;
}

const DEFAULT_PANEL_POLL_MS = 800;

function safeHomepage(value: string | undefined): string | null {
  const trimmed = (value ?? '').trim();
  return /^https?:\/\//i.test(trimmed) ? trimmed : null;
}

type PluginGroupKey = 'builtin' | 'external';

export function PluginCatalogSection({
  refreshKey = 0,
  onUpdatePlugin,
  panelPollMs = DEFAULT_PANEL_POLL_MS,
}: {
  /** Bumped by the surrounding settings page after a market install/remove. */
  refreshKey?: number;
  /**
   * Start a creator conversation that checks the plugin's upstream page and
   * updates the installed plugin. Resolves to null on success or an error note.
   */
  onUpdatePlugin?: (plugin: PluginInfo) => Promise<string | null>;
  /** Poll interval for the open iframe panel's asset revision (tests set this low). */
  panelPollMs?: number;
} = {}) {
  const [catalog, setCatalog] = useState<PluginCatalog | null>(null);
  const runtime = usePluginRuntimeSnapshot();
  const [loading, setLoading] = useState(true);
  const [reloading, setReloading] = useState(false);
  const [toggling, setToggling] = useState<string | null>(null);
  const [updatingPlugin, setUpdatingPlugin] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [openPlugin, setOpenPlugin] = useState<PluginInfo | null>(null);
  const [installOpen, setInstallOpen] = useState(false);
  const [installPath, setInstallPath] = useState('');
  const [installName, setInstallName] = useState('');
  const [installForce, setInstallForce] = useState(false);
  const [installTrust, setInstallTrust] = useState(false);
  const [installPreview, setInstallPreview] = useState<PluginImportReply | null>(null);
  const [installBusy, setInstallBusy] = useState<'preview' | 'install' | null>(null);
  const [installError, setInstallError] = useState<string | null>(null);
  const [installNotice, setInstallNotice] = useState<string | null>(null);
  // Native UI runs inside the host page instead of the iframe sandbox, so
  // enabling one starts a separate explicit high-trust confirmation.
  const [confirmNativePlugin, setConfirmNativePlugin] = useState<PluginInfo | null>(null);
  const [collapsedGroups, setCollapsedGroups] = useState<Record<PluginGroupKey, boolean>>({
    builtin: true,
    external: false,
  });
  const closeButtonRef = useRef<HTMLButtonElement | null>(null);
  const cancelNativeButtonRef = useRef<HTMLButtonElement | null>(null);
  const panelFrameRef = useRef<HTMLIFrameElement | null>(null);

  useEffect(() => {
    if (openPlugin === null) return;
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      event.stopImmediatePropagation();
      setOpenPlugin(null);
    };
    document.addEventListener('keydown', onKeyDown, true);
    closeButtonRef.current?.focus();
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [openPlugin]);

  useEffect(() => {
    if (confirmNativePlugin === null) return;
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      setConfirmNativePlugin(null);
    };
    document.addEventListener('keydown', onKeyDown, true);
    cancelNativeButtonRef.current?.focus();
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [confirmNativePlugin]);

  // 插件停用等同 DSH 卸载插件：清掉已经打开的静态界面层，不留下可交互残留。
  useEffect(() => {
    if (openPlugin === null) return;
    if (catalog === null) return;
    const fresh = catalog.plugins.find((plugin) => plugin.id === openPlugin.id);
    if (fresh === undefined || !fresh.enabled || fresh.ui === undefined) {
      setOpenPlugin(null);
    }
  }, [catalog, openPlugin]);

  useEffect(() => {
    if (openPlugin === null || openPlugin.ui === undefined) return;
    const pluginId = openPlugin.id;
    const onMessage = (event: MessageEvent): void => {
      const frame = panelFrameRef.current;
      if (frame === null || event.source !== frame.contentWindow) return;
      const data = event.data as Record<string, unknown> | null;
      if (data === null || data.source !== 'h-agent-plugin-ui') {
        return;
      }
      if (data.type === 'plugin-open-url') {
        const params =
          typeof data.params === 'object' && data.params !== null
            ? (data.params as Record<string, unknown>)
            : {};
        const raw = typeof params.url === 'string' ? params.url.trim() : '';
        if (/^https?:\/\//i.test(raw)) {
          window.open(raw, '_blank', 'noopener,noreferrer');
        }
        return;
      }
      if (data.type !== 'plugin-call') {
        return;
      }
      const id = data.id;
      if (typeof id !== 'number' && typeof id !== 'string') return;
      const reply = (payload: Record<string, unknown>): void => {
        try {
          frame.contentWindow?.postMessage(
            { source: 'h-agent-plugin-host', type: 'plugin-call-reply', id, ...payload },
            '*',
          );
        } catch {
          // The panel closed between the click and the reply.
        }
      };
      if (typeof data.plugin === 'string' && data.plugin !== pluginId) {
        reply({ ok: false, error: '面板与插件不匹配' });
        return;
      }
      const params =
        typeof data.params === 'object' && data.params !== null
          ? (data.params as Record<string, unknown>)
          : {};
      const tool = typeof params.tool === 'string' ? params.tool.trim() : '';
      if (tool === '') {
        reply({ ok: false, error: '缺少工具名' });
        return;
      }
      const args =
        typeof params.arguments === 'object' && params.arguments !== null
          ? (params.arguments as Record<string, unknown>)
          : {};
      void callPluginTool(pluginId, tool, args)
        .then((result) => reply({ ok: true, result }))
        .catch((failure: unknown) => reply({ ok: false, error: errorText(failure) }));
    };
    window.addEventListener('message', onMessage);
    return () => {
      window.removeEventListener('message', onMessage);
    };
  }, [openPlugin]);

  useEffect(() => {
    let live = true;
    pluginCatalog()
      .then((value) => {
        if (!live) return;
        setCatalog(value);
        setError(null);
      })
      .catch((failure: unknown) => {
        if (live) setError(t('插件目录读取失败：{v1}', { v1: errorText(failure) }));
      })
      .finally(() => {
        if (live) setLoading(false);
      });
    return () => {
      live = false;
    };
  }, [refreshKey]);

  // 面板打开期间轮询插件目录：ui/ 里的资产变化会改变 revision，iframe 的 src
  // 因此换成新查询参数并原地重载；插件被停用或删除时直接关层。
  useEffect(() => {
    if (openPlugin === null || openPlugin.ui === undefined) return;
    if (panelPollMs <= 0) return;
    const pluginId = openPlugin.id;
    let live = true;
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'hidden') return;
      pluginCatalog()
        .then((value) => {
          if (!live) return;
          setCatalog((previous) =>
            JSON.stringify(previous) === JSON.stringify(value) ? previous : value,
          );
          setOpenPlugin((current) => {
            if (current === null || current.id !== pluginId) return current;
            const fresh = value.plugins.find((plugin) => plugin.id === pluginId);
            if (fresh === undefined || !fresh.enabled || fresh.ui === undefined) {
              return null;
            }
            if (fresh.name === current.name && current.ui !== undefined) {
              const currentUi = current.ui;
              if (
                fresh.ui.entry === currentUi.entry &&
                fresh.ui.title === currentUi.title &&
                fresh.ui.revision === currentUi.revision
              ) {
                return current;
              }
            }
            return fresh;
          });
        })
        .catch(() => {
          // 瞬时读取失败保留当前面板，下一个周期再试。
        });
    }, panelPollMs);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [openPlugin?.id, openPlugin?.ui?.entry, panelPollMs]);

  const reload = async (): Promise<void> => {
    setReloading(true);
    setError(null);
    try {
      const value = await reloadPluginCatalog();
      setCatalog(value);
      window.dispatchEvent(new Event('h-agent:plugins-changed'));
    } catch (failure) {
      setError(t('重新扫描失败：{v1}', { v1: errorText(failure) }));
    } finally {
      setReloading(false);
    }
  };

  const toggleGroup = (key: PluginGroupKey): void => {
    setCollapsedGroups((current) => ({ ...current, [key]: !current[key] }));
  };

  const togglePlugin = async (
    plugin: PluginInfo,
    enabled: boolean,
    trustNativeUi = false,
  ): Promise<void> => {
    setToggling(plugin.id);
    setError(null);
    try {
      if (trustNativeUi) await setPluginEnabled(plugin.id, enabled, true);
      else await setPluginEnabled(plugin.id, enabled);
      if (!enabled) {
        setOpenPlugin((current) => (current !== null && current.id === plugin.id ? null : current));
      }
      setCatalog(await pluginCatalog());
      window.dispatchEvent(new Event('h-agent:plugins-changed'));
    } catch (failure) {
      setError(t('插件开关更新失败：{v1}', { v1: errorText(failure) }));
    } finally {
      setToggling(null);
    }
  };

  const promptKindLabel = (kind: string): string => {
    switch (kind) {
      case 'context':
        return t('上下文提示词');
      case 'skill':
        return t('技能提示词');
      case 'command':
        return t('命令提示词');
      case 'expert':
        return t('专家提示词');
      default:
        return kind;
    }
  };

  const confirmNativeEnable = async (): Promise<void> => {
    const plugin = confirmNativePlugin;
    if (plugin === null) return;
    setConfirmNativePlugin(null);
    await togglePlugin(plugin, true, true);
  };

  const pluginImportFields = () => ({
    path: installPath.trim(),
    ...(installName.trim() === '' ? {} : { name: installName.trim() }),
    force: installForce,
  });

  const previewPlugin = async (): Promise<void> => {
    if (installPath.trim() === '') return;
    setInstallBusy('preview');
    setInstallError(null);
    setInstallNotice(null);
    setInstallPreview(null);
    try {
      const reply = await importPlugin({ ...pluginImportFields(), dryRun: true });
      setInstallPreview(reply);
      setInstallTrust(false);
    } catch (failure) {
      setInstallError(t('检查插件失败：{v1}', { v1: errorText(failure) }));
    } finally {
      setInstallBusy(null);
    }
  };

  const installPlugin = async (): Promise<void> => {
    if (installPath.trim() === '' || installPreview === null) return;
    if (installPreview.nativeUi && !installTrust) {
      setInstallError(t('此插件包含原生 UI，请先勾选信任确认'));
      return;
    }
    setInstallBusy('install');
    setInstallError(null);
    setInstallNotice(null);
    try {
      const reply = await importPlugin({
        ...pluginImportFields(),
        dryRun: false,
        trustNativeUi: installTrust,
      });
      setCatalog(await pluginCatalog());
      window.dispatchEvent(new Event('h-agent:plugins-changed'));
      setInstallNotice(t('已安装插件：{v1} {v2}', { v1: reply.name, v2: reply.version }));
      setInstallPreview(null);
      setInstallPath('');
      setInstallName('');
      setInstallForce(false);
      setInstallTrust(false);
      setInstallOpen(false);
    } catch (failure) {
      setInstallError(t('安装插件失败：{v1}', { v1: errorText(failure) }));
    } finally {
      setInstallBusy(null);
    }
  };

  const plugins: PluginInfo[] = catalog?.plugins ?? [];
  const errors = catalog?.errors ?? [];
  const notes = catalog?.notes ?? [];
  const groups = [
    {
      key: 'builtin' as const,
      title: t('内置插件'),
      items: plugins.filter((plugin) => plugin.source === 'builtin'),
    },
    {
      key: 'external' as const,
      title: t('外部插件'),
      items: plugins.filter((plugin) => plugin.source !== 'builtin'),
    },
  ].filter((group) => group.items.length > 0);

  const updatePlugin = async (plugin: PluginInfo): Promise<void> => {
    if (onUpdatePlugin === undefined) return;
    setUpdatingPlugin(plugin.id);
    setUpdateError(null);
    try {
      const failure = await onUpdatePlugin(plugin);
      if (failure !== null) setUpdateError(failure);
    } catch (failure: unknown) {
      setUpdateError(t('更新会话创建失败：{v1}', { v1: errorText(failure) }));
    } finally {
      setUpdatingPlugin(null);
    }
  };

  return (
    <div className="settings-general-block" data-testid="settings-plugin-catalog">
      <div className="settings-general-head">
        <h3>{t('插件列表')}</h3>
        <p>
          {t(
            '插件为 agent 增加工具、界面面板和提示词。内置插件随应用提供；外部插件来自本地安装或插件市场。',
          )}
        </p>
      </div>
      <div className="settings-actions">
        <button
          type="button"
          className="button"
          data-testid="settings-plugin-reload"
          onClick={() => void reload()}
          disabled={reloading || loading}
        >
          {reloading ? t('扫描中…') : t('重新扫描插件')}
        </button>
        <button
          type="button"
          className="button"
          data-testid="settings-plugin-install-toggle"
          aria-expanded={installOpen}
          onClick={() => {
            setInstallOpen((current) => !current);
            setInstallError(null);
          }}
          disabled={loading}
        >
          {installOpen ? t('收起安装') : t('安装本地插件')}
        </button>
      </div>
      {installNotice !== null && (
        <p className="settings-note" role="status" data-testid="settings-plugin-install-notice">
          {installNotice}
        </p>
      )}
      {installOpen && (
        <form
          className="settings-form-grid settings-form-grid-single settings-plugin-install"
          data-testid="settings-plugin-install"
          onSubmit={(event) => {
            event.preventDefault();
            void previewPlugin();
          }}
        >
          <label className="settings-field">
            {t('本地插件路径')}
            <input
              className="settings-input"
              data-testid="settings-plugin-install-path"
              value={installPath}
              placeholder={t('服务端机器上的目录、压缩包、npm 包名或 git 地址')}
              onChange={(event) => {
                setInstallPath(event.target.value);
                setInstallPreview(null);
                setInstallTrust(false);
                setInstallError(null);
              }}
              autoComplete="off"
            />
          </label>
          <label className="settings-field">
            {t('安装为名称（可选）')}
            <input
              className="settings-input"
              data-testid="settings-plugin-install-name"
              value={installName}
              onChange={(event) => {
                setInstallName(event.target.value);
                setInstallPreview(null);
              }}
              autoComplete="off"
            />
          </label>
          <label className="settings-check settings-check-wide">
            <input
              type="checkbox"
              data-testid="settings-plugin-install-force"
              checked={installForce}
              onChange={(event) => setInstallForce(event.target.checked)}
            />
            <span>{t('覆盖已有导入')}</span>
          </label>
          <div className="settings-actions">
            <button
              type="submit"
              className="button"
              data-testid="settings-plugin-install-preview"
              disabled={installBusy !== null || installPath.trim() === ''}
            >
              {installBusy === 'preview' ? t('检查中…') : t('检查插件')}
            </button>
            <button
              type="button"
              className="button button-primary"
              data-testid="settings-plugin-install-submit"
              disabled={
                installBusy !== null ||
                installPath.trim() === '' ||
                installPreview === null ||
                (installPreview.nativeUi && !installTrust)
              }
              onClick={() => void installPlugin()}
            >
              {installBusy === 'install' ? t('安装中…') : t('安装插件')}
            </button>
          </div>
          {installError !== null && (
            <p className="settings-error" role="alert" data-testid="settings-plugin-install-error">
              {installError}
            </p>
          )}
          {installPreview !== null && (
            <div
              className="settings-note settings-plugin-install-preview"
              data-testid="settings-plugin-install-preview-result"
            >
              <p>
                <strong>{installPreview.name}</strong>
                {installPreview.version === '' ? null : ` v${installPreview.version}`}
                {installPreview.description === '' ? null : ` — ${installPreview.description}`}
              </p>
              <p data-testid="settings-plugin-install-permissions">
                {installPreview.permissions.length === 0
                  ? t('未声明权限')
                  : t('权限声明：{v1}', { v1: installPreview.permissions.join(', ') })}
              </p>
              {installPreview.nativeUi && (
                <>
                  <p>
                    {t('此插件包含原生 UI 模块，会直接运行在宿主页面中，需要显式信任后才能安装。')}
                  </p>
                  <label className="settings-check settings-check-wide">
                    <input
                      type="checkbox"
                      data-testid="settings-plugin-install-trust"
                      checked={installTrust}
                      onChange={(event) => setInstallTrust(event.target.checked)}
                    />
                    <span>{t('我信任此插件的原生 UI')}</span>
                  </label>
                </>
              )}
              {installPreview.skills.length > 0 && (
                <p>{t('技能：{v1}', { v1: installPreview.skills.join(', ') })}</p>
              )}
              {installPreview.experts.length > 0 && (
                <p>{t('专家：{v1}', { v1: installPreview.experts.join(', ') })}</p>
              )}
              {installPreview.mcpServers.length > 0 && (
                <p>{t('MCP 服务：{v1}', { v1: installPreview.mcpServers.join(', ') })}</p>
              )}
              {installPreview.compatibility !== undefined && installPreview.compatibility.gaps.length > 0 && (
                <p>{t('兼容缺口：{v1}', { v1: installPreview.compatibility.gaps.join('；') })}</p>
              )}
              {installPreview.warnings.length > 0 && (
                <ul>
                  {installPreview.warnings.map((item) => (
                    <li key={item}>{t('警告：{v1}', { v1: item })}</li>
                  ))}
                </ul>
              )}
              {installPreview.skipped.length > 0 && (
                <ul>
                  {installPreview.skipped.map((item) => (
                    <li key={item}>{t('跳过：{v1}', { v1: item })}</li>
                  ))}
                </ul>
              )}
              <div data-testid="settings-plugin-install-files">
                <p>
                  {installPreview.filesTruncated
                    ? t('文件清单（仅显示前 {v1} 项）', { v1: installPreview.files.length })
                    : t('文件清单（{v1} 项）', { v1: installPreview.files.length })}
                </p>
                {installPreview.files.length === 0 ? (
                  <p>{t('暂无包内文件')}</p>
                ) : (
                  <ul>
                    {installPreview.files.map((file) => (
                      <li key={file}>
                        <code>{file}</code>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
              <div data-testid="settings-plugin-install-prompts">
                <p>{t('提示词预览（{v1} 项）', { v1: installPreview.prompts.length })}</p>
                {installPreview.prompts.length === 0 ? (
                  <p>{t('暂无提示词')}</p>
                ) : (
                  installPreview.prompts.map((prompt, index) => (
                    <details
                      key={`${prompt.kind}:${prompt.name}:${index}`}
                      data-testid="settings-plugin-install-prompt"
                    >
                      <summary>
                        {promptKindLabel(prompt.kind)} · {prompt.name}
                        {prompt.truncated ? ` (${t('已截断')})` : ''}
                      </summary>
                      <p>{t('来源：{v1}', { v1: prompt.source })}</p>
                      <pre>{prompt.text}</pre>
                    </details>
                  ))
                )}
                {installPreview.promptsTruncated && <p>{t('提示词预览已截断')}</p>}
              </div>
            </div>
          )}
        </form>
      )}
      {error !== null && (
        <p className="settings-error" role="alert" data-testid="settings-plugin-error">
          {error}
        </p>
      )}
      {updateError !== null && (
        <p className="settings-error" role="alert" data-testid="settings-plugin-update-error">
          {updateError}
        </p>
      )}
      {notes.length > 0 && (
        <p className="settings-note" role="status" data-testid="settings-plugin-notes">
          {notes.join(' · ')}
        </p>
      )}
      {errors.length > 0 && (
        <ul className="settings-note" role="alert" data-testid="settings-plugin-manifest-errors">
          {errors.map((item) => (
            <li key={item}>{item}</li>
          ))}
        </ul>
      )}
      {loading && catalog === null ? (
        <p className="settings-note">{t('正在读取插件目录…')}</p>
      ) : plugins.length === 0 ? (
        <p className="settings-note">{t('没有找到插件。')}</p>
      ) : (
        <div className="settings-plugin-groups" data-testid="settings-plugin-catalog-list">
          {groups.map((group) => {
            const expanded = !collapsedGroups[group.key];
            const listId = `settings-plugin-group-${group.key}-list`;
            return (
              <section
                className="settings-plugin-group"
                key={group.key}
                data-testid="settings-plugin-group"
                data-group={group.key}
              >
                <button
                  type="button"
                  className="settings-plugin-group-toggle"
                  data-testid={`settings-plugin-group-toggle-${group.key}`}
                  aria-expanded={expanded}
                  aria-controls={listId}
                  onClick={() => toggleGroup(group.key)}
                >
                  <span className="settings-plugin-group-caret" aria-hidden="true">▾</span>
                  <span className="settings-plugin-group-title">{group.title}</span>
                  <span className="settings-plugin-group-count">
                    {group.key === 'external'
                      ? t('{v1} 个已安装', { v1: String(group.items.length) })
                      : group.items.length}
                  </span>
                </button>
                <div
                  className="settings-plugin-list"
                  id={listId}
                  data-testid={`settings-plugin-group-list-${group.key}`}
                  hidden={!expanded}
                >
                  {group.items.map((plugin) => {
                    const hasTools = plugin.tools !== undefined && plugin.tools.length > 0;
                    const hasPermissions =
                      plugin.permissions !== undefined && plugin.permissions.length > 0;
                    const hasNativeUi = plugin.client !== undefined;
                    const uiAvailable = plugin.enabled && plugin.ui !== undefined;
                    const hasMeta = hasTools || hasPermissions || uiAvailable || hasNativeUi;
                    const hasPanel = uiAvailable;
                    const panelTitle = plugin.ui?.title || plugin.ui?.entry || plugin.name;
                    const toggleable = plugin.source === 'process' || plugin.source === 'market';
                    const homepage = safeHomepage(plugin.homepage);
                    const isGitHub = homepage !== null && /^https?:\/\/(www\.)?github\.com\//i.test(homepage);
                    const canUpdate = homepage !== null && onUpdatePlugin !== undefined;
                    const hasActions = toggleable || hasPanel || homepage !== null || canUpdate;
                    const extensionCounts = [
                      runtime.presets.filter((item) => item.plugin === plugin.id).length > 0 ? `预设 ${runtime.presets.filter((item) => item.plugin === plugin.id).length}` : '',
                      runtime.widgets.filter((item) => item.plugin === plugin.id).length > 0 ? `小组件 ${runtime.widgets.filter((item) => item.plugin === plugin.id).length}` : '',
                      runtime.planModes.filter((item) => item.plugin === plugin.id).length > 0 ? `计划扩展 ${runtime.planModes.filter((item) => item.plugin === plugin.id).length}` : '',
                      runtime.codemodes.filter((item) => item.plugin === plugin.id).length > 0 ? `代码模式 ${runtime.codemodes.filter((item) => item.plugin === plugin.id).length}` : '',
                    ].filter((value) => value !== '');
                    return (
                      <article
                        className={`settings-plugin-row${hasPanel ? ' settings-plugin-row-clickable' : ''}`}
                        key={plugin.id}
                        data-testid="settings-plugin-card"
                        data-plugin={plugin.id}
                        data-source={plugin.source}
                        data-has-panel={hasPanel ? 'true' : undefined}
                        data-enabled={toggleable ? (plugin.enabled ? 'true' : 'false') : undefined}
                        role={hasPanel ? 'button' : undefined}
                        tabIndex={hasPanel ? 0 : undefined}
                        aria-label={hasPanel ? t('打开 {v1} 面板', { v1: panelTitle }) : undefined}
                        title={hasPanel ? t('打开 {v1} 面板', { v1: panelTitle }) : undefined}
                        onClick={hasPanel ? () => setOpenPlugin(plugin) : undefined}
                        onKeyDown={
                          hasPanel
                            ? (event) => {
                                if (event.key !== 'Enter' && event.key !== ' ') return;
                                event.preventDefault();
                                setOpenPlugin(plugin);
                              }
                            : undefined
                        }
                      >
                        <div className="settings-plugin-row-head">
                          <span
                            className="settings-plugin-row-name"
                            title={plugin.path || plugin.name}
                          >
                            {plugin.name}
                          </span>
                          {plugin.id !== plugin.name && (
                            <code className="settings-pack-code">{plugin.id}</code>
                          )}
                          {plugin.status !== 'ready' && (
                            <span className="settings-badge settings-badge-danger">{plugin.status}</span>
                          )}
                          {plugin.version && plugin.source !== 'builtin' && (
                            <span className="settings-pack-code">v{plugin.version}</span>
                          )}
                          {hasActions && (
                            <div className="settings-plugin-row-actions">
                              {homepage !== null && (
                                <a
                                  className="settings-plugin-row-link"
                                  href={homepage}
                                  target="_blank"
                                  rel="noopener noreferrer"
                                  data-testid={`settings-plugin-homepage-${plugin.id}`}
                                  title={t('打开上游项目页：{v1}', { v1: homepage })}
                                  onClick={(event) => event.stopPropagation()}
                                  onKeyDown={(event) => event.stopPropagation()}
                                >
                                  {isGitHub ? 'GitHub' : t('项目页')}{' '}
                                  <span className="settings-plugin-row-arrow" aria-hidden="true">↗</span>
                                </a>
                              )}
                              {canUpdate && (
                                <button
                                  type="button"
                                  className="settings-plugin-row-update"
                                  data-testid={`settings-plugin-update-${plugin.id}`}
                                  disabled={updatingPlugin !== null}
                                  title={t('新开一个创造模式会话，让 agent 检查上游链接并更新这个插件')}
                                  onClick={(event) => {
                                    event.stopPropagation();
                                    void updatePlugin(plugin);
                                  }}
                                  onKeyDown={(event) => event.stopPropagation()}
                                >
                                  {updatingPlugin === plugin.id ? t('打开中…') : t('更新')}
                                </button>
                              )}
                              {toggleable && (
                                <button
                                  type="button"
                                  role="switch"
                                  aria-checked={plugin.enabled}
                                  aria-label={t('切换 {v1} 插件开关', { v1: plugin.name })}
                                  title={
                                    plugin.enabled
                                      ? t('全局启用中，点击停用')
                                      : t('全局已停用，点击启用')
                                  }
                                  className={`settings-plugin-switch${plugin.enabled ? ' is-on' : ''}`}
                                  data-testid={`settings-plugin-toggle-${plugin.id}`}
                                  disabled={toggling !== null}
                                  onClick={(event) => {
                                    event.stopPropagation();
                                    if (!plugin.enabled && hasNativeUi) {
                                      setConfirmNativePlugin(plugin);
                                      return;
                                    }
                                    void togglePlugin(plugin, !plugin.enabled);
                                  }}
                                  onKeyDown={(event) => event.stopPropagation()}
                                >
                                  <span className="settings-plugin-switch-thumb" aria-hidden="true" />
                                </button>
                              )}
                              {hasPanel && (
                                <span className="settings-plugin-row-open" aria-hidden="true">
                                  {t('打开面板')} <span className="settings-plugin-row-arrow">↗</span>
                                </span>
                              )}
                            </div>
                          )}
                        </div>
                        <p className="settings-plugin-row-text" title={plugin.description}>
                          {plugin.description}
                        </p>
                        {hasMeta && (
                          <div className="settings-plugin-row-meta">
                            {hasTools && (
                              <span
                                className="settings-plugin-row-tools"
                                title={summary(plugin.tools)}
                              >
                                {toolsLabel(plugin.tools ?? [])}
                              </span>
                            )}
                            {hasPermissions && (
                              <span title={summary(plugin.permissions)}>
                                {t('权限 {v1} 项', {
                                  v1: String(plugin.permissions?.length ?? 0),
                                })}
                              </span>
                            )}
                            {uiAvailable && plugin.ui && (
                              <span>
                                {t('界面面板 {v1}', { v1: plugin.ui.title || plugin.ui.entry })}
                              </span>
                            )}
                            {hasNativeUi && (
                              <span
                                className="settings-plugin-native-badge"
                                data-testid={`settings-plugin-native-ui-${plugin.id}`}
                                title={t('原生 UI 在宿主页面内运行，拥有与内置界面相同的访问能力，不受 iframe 沙箱隔离')}
                              >
                                {t('原生 UI（宿主页面内运行 · 高信任）')}
                              </span>
                            )}
                          </div>
                        )}
                        {(extensionCounts.length > 0 || runtime.contributions.some((item) => item.plugin === plugin.id && item.slot === 'plugins.item')) && (
                          <div
                            className="settings-plugin-row-extensions"
                            onClick={(event) => event.stopPropagation()}
                            onKeyDown={(event) => event.stopPropagation()}
                          >
                            {extensionCounts.length > 0 && (
                              <div className="settings-plugin-row-extension-counts" data-testid={`settings-plugin-extensions-${plugin.id}`}>
                                {extensionCounts.map((label) => (
                                  <span key={label} className="settings-plugin-extension-badge">{label}</span>
                                ))}
                              </div>
                            )}
                            <PluginSlot name="plugins.item" only={{ plugin: plugin.id }} props={{ plugin }} />
                          </div>
                        )}
                      </article>
                    );
                  })}
                </div>
              </section>
            );
          })}
        </div>
      )}
      {confirmNativePlugin !== null && (
        <div
          className="settings-plugin-panel-layer"
          data-testid="settings-plugin-native-confirm-layer"
          role="presentation"
          onMouseDown={(event) => {
            if (event.target === event.currentTarget) setConfirmNativePlugin(null);
          }}
        >
          <section
            className="settings-plugin-native-confirm"
            data-testid="settings-plugin-native-confirm"
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="settings-plugin-native-confirm-title"
            aria-describedby="settings-plugin-native-confirm-desc"
          >
            <h3 id="settings-plugin-native-confirm-title">{t('启用原生 UI 插件？')}</h3>
            <p id="settings-plugin-native-confirm-desc">
              {t(
                '{v1} 的原生界面会直接运行在当前页面内，与内置界面拥有相同的访问能力（可调用宿主接口和已认证 API），不受 iframe 沙箱隔离。只在你信任这个插件的代码来源时继续。',
                { v1: confirmNativePlugin.name },
              )}
            </p>
            <p className="settings-note">
              {t('普通面板（界面面板）运行在受限 iframe 沙箱中；原生 UI 的权限更高，因此需要单独确认。')}
            </p>
            <div className="settings-plugin-native-confirm-actions">
              <button
                type="button"
                className="button"
                data-testid="settings-plugin-native-confirm-cancel"
                onClick={() => setConfirmNativePlugin(null)}
                ref={cancelNativeButtonRef}
              >
                {t('取消')}
              </button>
              <button
                type="button"
                className="button button-danger"
                data-testid="settings-plugin-native-confirm-confirm"
                disabled={toggling !== null}
                onClick={() => void confirmNativeEnable()}
              >
                {t('信任并启用')}
              </button>
            </div>
          </section>
        </div>
      )}
      {openPlugin !== null && openPlugin.enabled && openPlugin.ui !== undefined && (
        <div
          className="settings-plugin-panel-layer"
          data-testid="settings-plugin-panel-layer"
          role="presentation"
          onMouseDown={(event) => {
            if (event.target === event.currentTarget) setOpenPlugin(null);
          }}
        >
          <section
            className="settings-plugin-panel-dialog"
            data-testid="settings-plugin-panel"
            data-plugin={openPlugin.id}
            role="dialog"
            aria-modal="true"
            aria-labelledby="settings-plugin-panel-title"
          >
            <header className="settings-plugin-panel-head">
              <div className="settings-plugin-panel-title">
                <code className="settings-pack-code">{openPlugin.id}</code>
                <h3 id="settings-plugin-panel-title">
                  {openPlugin.ui.title || openPlugin.name}
                </h3>
              </div>
              <button
                type="button"
                className="settings-dialog-close"
                data-testid="settings-plugin-panel-close"
                aria-label={t('关闭')}
                onClick={() => setOpenPlugin(null)}
                ref={closeButtonRef}
              >
                ×
              </button>
            </header>
            <iframe
              className="settings-plugin-panel-frame"
              title={openPlugin.ui.title || openPlugin.name}
              src={panelUrl(openPlugin) ?? undefined}
              sandbox="allow-scripts"
              allow="clipboard-write"
              ref={panelFrameRef}
            />
          </section>
        </div>
      )}
    </div>
  );
}