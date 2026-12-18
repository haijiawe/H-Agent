// 动态 UI 插件面板：读取 <dataDir>/ui-plugins 下的静态 bundle。
//
// 服务端只在同源 /api/periphery/ui 下提供清单与静态文件；这里把每个入口
// 放进 sandbox="allow-scripts" 的 iframe（不给 allow-same-origin），所以插件
// 能画自己的界面和跑内联脚本，但拿不到宿主页面的 DOM、Cookie 或 token。
import { useEffect, useState } from 'react';
import { t as ui } from '../../i18n';

interface UiPlugin {
  name: string;
  title: string;
  description: string;
  entry: string;
  url: string;
}

function parsePlugins(value: unknown): UiPlugin[] {
  if (typeof value !== 'object' || value === null) return [];
  const raw = (value as { plugins?: unknown }).plugins;
  if (!Array.isArray(raw)) return [];
  const out: UiPlugin[] = [];
  for (const item of raw) {
    if (typeof item !== 'object' || item === null) continue;
    const row = item as Record<string, unknown>;
    if (typeof row.name !== 'string' || typeof row.url !== 'string') continue;
    out.push({
      name: row.name,
      title: typeof row.title === 'string' && row.title.trim() ? row.title : row.name,
      description: typeof row.description === 'string' ? row.description : '',
      entry: typeof row.entry === 'string' ? row.entry : 'index.html',
      url: row.url,
    });
  }
  return out;
}

export function UiPluginsSection() {
  const [plugins, setPlugins] = useState<UiPlugin[]>([]);

  useEffect(() => {
    let cancelled = false;
    fetch('/api/periphery/ui', { credentials: 'omit' })
      .then((response) => (response.ok ? response.json() : null))
      .then((value) => {
        if (!cancelled) setPlugins(parsePlugins(value));
      })
      .catch(() => {
        if (!cancelled) setPlugins([]);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  if (plugins.length === 0) return null;

  return (
    <div className="settings-general-block" data-testid="settings-ui-plugins">
      <div className="settings-general-head">
        <h3>{ui('settings.uiPlugins.title')}</h3>
        <p>{ui('settings.uiPlugins.lead')}</p>
      </div>
      <ul className="settings-list">
        {plugins.map((plugin) => (
          <li
            key={plugin.name}
            className="settings-list-item"
            data-testid="settings-ui-plugin"
            data-plugin={plugin.name}
          >
            <div className="settings-list-item-head">
              <code className="settings-pack-code">{plugin.name}</code>
              <strong>{plugin.title}</strong>
            </div>
            {plugin.description ? <p>{plugin.description}</p> : null}
            <iframe
              title={plugin.title}
              src={plugin.url}
              sandbox="allow-scripts"
              loading="lazy"
              style={{
                width: '100%',
                height: 360,
                border: '1px solid var(--border, rgba(127,127,127,.35))',
                borderRadius: 8,
                background: 'transparent',
              }}
            />
          </li>
        ))}
      </ul>
    </div>
  );
}