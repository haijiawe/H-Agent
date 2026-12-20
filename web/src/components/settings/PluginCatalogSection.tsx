// 插件目录：一句「这台机器上现在能装什么能力」的答案。
//
// 目录合并三类来源：编译进二进制的内置预设模块、<dataDir>/plugins 与
// market/bundles 下的进程插件、以及声明了 contributes.ui 的界面插件。
// 发现过程不启动任何插件进程。模式通过 WORKBENCH.md 的 plugins: 列表组合
// 它们；文件修改后下一轮对话自动生效，也可以在这里点一次重新扫描。
import { useEffect, useState } from 'react';
import type { PluginCatalog, PluginInfo } from '../../api/core/types';
import {
  pluginCatalog,
  reloadPluginCatalog,
} from '../../api/workspace/workbenches';
import { t } from '../../i18n';

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function summary(values: readonly string[] | undefined): string {
  if (values === undefined || values.length === 0) return '—';
  if (values.length === 1 && values[0] === '*') return t('全部');
  return values.join(', ');
}

export function PluginCatalogSection({
  refreshKey = 0,
}: {
  /** Bumped by the surrounding settings page after a market install/remove. */
  refreshKey?: number;
} = {}) {
  const [catalog, setCatalog] = useState<PluginCatalog | null>(null);
  const [loading, setLoading] = useState(true);
  const [reloading, setReloading] = useState(false);
  const [error, setError] = useState<string | null>(null);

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

  const reload = async (): Promise<void> => {
    setReloading(true);
    setError(null);
    try {
      const value = await reloadPluginCatalog();
      setCatalog(value);
    } catch (failure) {
      setError(t('重新扫描失败：{v1}', { v1: errorText(failure) }));
    } finally {
      setReloading(false);
    }
  };

  const plugins: PluginInfo[] = catalog?.plugins ?? [];
  const errors = catalog?.errors ?? [];
  const notes = catalog?.notes ?? [];

  return (
    <div className="settings-general-block" data-testid="settings-plugin-catalog">
      <div className="settings-general-head">
        <h3>{t('插件列表')}</h3>
        <p>
          {t(
            '一个插件是一份能力包：工具、界面面板和提示词；模式在 plugins: 里组合它们。保存插件或模式文件后，下一轮对话自动生效。',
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
      </div>
      {error !== null && (
        <p className="settings-error" role="alert" data-testid="settings-plugin-error">
          {error}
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
        <div className="settings-plugin-list" data-testid="settings-plugin-catalog-list">
          {plugins.map((plugin) => (
            <article
              className="settings-plugin-row"
              key={plugin.id}
              data-testid="settings-plugin-card"
              data-plugin={plugin.id}
              data-source={plugin.source}
            >
              <div className="settings-plugin-row-head">
                <span className="settings-plugin-row-name">{plugin.name}</span>
                <code className="settings-pack-code">{plugin.id}</code>
                <span className="settings-badge">{plugin.source}</span>
                {plugin.status !== 'ready' && (
                  <span className="settings-badge settings-badge-danger">{plugin.status}</span>
                )}
                {plugin.version && (
                  <span className="settings-pack-code">v{plugin.version}</span>
                )}
              </div>
              <p className="settings-plugin-row-text">{plugin.description}</p>
              <div className="settings-plugin-row-meta">
                <span>{t('工具 {v1}', { v1: summary(plugin.tools) })}</span>
                {plugin.permissions && plugin.permissions.length > 0 && (
                  <span>{t('权限 {v1}', { v1: summary(plugin.permissions) })}</span>
                )}
                {plugin.ui && (
                  <span>
                    {t('界面面板 {v1}', { v1: plugin.ui.title || plugin.ui.entry })}
                  </span>
                )}
              </div>
              {plugin.path && (
                <code className="settings-pack-code settings-plugin-row-path">{plugin.path}</code>
              )}
            </article>
          ))}
        </div>
      )}
    </div>
  );
}