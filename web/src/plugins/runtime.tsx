// Native plugin runtime: loads same-origin client modules contributed through
// `plugin.json` `contributes.client` and lets them register React slots that
// render inside the host app (settings, sidebar, composer, pages).
//
// This is deliberately not an iframe: a plugin module runs in the app's own
// realm, gets the host React instance and an authenticated API handle, and can
// register anything a built-in screen can render. Installing the plugin is the
// trust boundary (same as installing a process plugin).
import * as React from 'react';
import { useSyncExternalStore } from 'react';
import type { AgentClient } from '../api/core/client';
import type { PluginInfo } from '../api/core/protocol';
import '../styles/panels/plugins-native.css';

export type PluginSlotName =
  | 'settings.section'
  | 'page'
  | 'sidebar.top'
  | 'sidebar.footer'
  | 'composer.left'
  | 'composer.right'
  | 'composer.overlay';

export interface PluginSlotRegistration {
  /** Stable id inside the plugin. Defaults to a generated slot index. */
  id?: string;
  /** Human label for settings/page slots. */
  label?: string;
  title?: string;
  /** Optional supporting line under the settings/page title. */
  lead?: string;
  /** Optional nav group key (settings). Defaults to the extensions group. */
  group?: string;
  /** Smaller order renders first. */
  order?: number;
  /** Text glyph shown in settings navigation. */
  icon?: React.ReactNode;
  /** Page path segment for `#/p/<plugin>/<id>`. Defaults to `id`. */
  page?: string;
  render: (props: Record<string, unknown>) => React.ReactNode;
}

export interface PluginRouteInit {
  body?: BodyInit;
  headers?: Record<string, string>;
  signal?: AbortSignal;
}

export interface PluginContext {
  plugin: { id: string; name?: string; version?: string; description?: string };
  React: typeof React;
  /** Register a native slot contribution. Returns a disposer. */
  registerSlot(slot: PluginSlotName, contribution: PluginSlotRegistration): () => void;
  /** Convenience alias for `registerSlot('settings.section', ...)`. */
  settings: {
    registerSection(section: PluginSlotRegistration): () => void;
  };
  api: {
    /** Call one tool exposed by this plugin through `/api/plugins/{id}/call`. */
    callTool(tool: string, args?: Record<string, unknown>): Promise<{ output: string; isError: boolean }>;
    /** Raw authenticated HTTP request to `/api/plugins/{id}/route/...`. */
    route(method: string, path: string, init?: PluginRouteInit): Promise<Response>;
    /** Convenience JSON request against the plugin's own HTTP routes. */
    routeJson<T = unknown>(method: string, path: string, body?: unknown): Promise<T>;
  };
  /** Change the app hash, e.g. `#/p/my-plugin/home` or `/settings`. */
  navigate(target: string): void;
  /** Open the settings dialog, optionally at a section id (`pluginId:section`). */
  openSettings(section?: string): void;
}

export interface PluginContribution {
  plugin: string;
  pluginTitle: string;
  slot: PluginSlotName;
  id: string;
  label: string;
  title: string;
  lead: string;
  group: string;
  order: number;
  icon?: React.ReactNode;
  page: string;
  render: (props: Record<string, unknown>) => React.ReactNode;
}

interface RuntimeSnapshot {
  contributions: readonly PluginContribution[];
  errors: Readonly<Record<string, string>>;
  version: number;
}

interface LoadedPlugin {
  entry: string;
  disposers: Array<() => void>;
  links: HTMLLinkElement[];
}

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message !== '' ? error.message : String(error);
}

class PluginRuntimeStore {
  private contributions: PluginContribution[] = [];
  private errors: Record<string, string> = {};
  private loaded = new Map<string, LoadedPlugin>();
  private loading = new Map<string, string>();
  private api: AgentClient | null = null;
  private listeners = new Set<() => void>();
  private snapshot: RuntimeSnapshot = { contributions: [], errors: {}, version: 0 };

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getSnapshot = (): RuntimeSnapshot => this.snapshot;

  private emit(): void {
    this.snapshot = {
      contributions: [...this.contributions],
      errors: { ...this.errors },
      version: this.snapshot.version + 1,
    };
    for (const listener of this.listeners) listener();
  }

  /** Load any not-yet-loaded client contributions and unload removed ones. */
  async sync(api: AgentClient, plugins: readonly PluginInfo[] | undefined): Promise<void> {
    this.api = api;
    const active = new Map<string, PluginInfo>();
    if (!Array.isArray(plugins)) return;
    for (const plugin of plugins) {
      if (plugin.client === undefined || plugin.client.entry === '') continue;
      if (plugin.enabled === false) continue;
      active.set(plugin.id, plugin);
    }
    let changed = false;
    for (const [id, loaded] of [...this.loaded.entries()]) {
      const plugin = active.get(id);
      const entry = plugin?.client?.entry ?? '';
      if (plugin === undefined || entry !== loaded.entry) {
        this.unload(id);
        changed = true;
      }
    }
    if (changed) this.emit();
    for (const id of Object.keys(this.errors)) {
      if (!active.has(id)) {
        delete this.errors[id];
        this.emit();
      }
    }
    await Promise.all([...active.values()].map((plugin) => this.load(plugin)));
  }

  private unload(id: string): void {
    const loaded = this.loaded.get(id);
    if (loaded === undefined) return;
    for (const dispose of loaded.disposers) {
      try {
        dispose();
      } catch {
        // A plugin disposer failing must not block removal.
      }
    }
    for (const link of loaded.links) link.remove();
    this.loaded.delete(id);
    this.contributions = this.contributions.filter((item) => item.plugin !== id);
  }

  private async load(plugin: PluginInfo): Promise<void> {
    const client = plugin.client;
    if (client === undefined || client.entry === '') return;
    if (this.loaded.has(plugin.id) && this.loaded.get(plugin.id)?.entry === client.entry) return;
    if (this.loading.get(plugin.id) === client.entry) return;
    const api = this.api;
    if (api === null) return;
    this.loading.set(plugin.id, client.entry);
    const links: HTMLLinkElement[] = [];
    const entry = client.entry;
    const base = `${api.baseUrl}/api/periphery/client/${encodeURIComponent(plugin.id)}`;
    if (client.css !== undefined && client.css !== '') {
      const link = document.createElement('link');
      link.rel = 'stylesheet';
      link.href = `${base}/${client.css}`;
      link.dataset.plugin = plugin.id;
      document.head.appendChild(link);
      links.push(link);
    }
    try {
      const module = (await import(/* @vite-ignore */ `${base}/${entry}`)) as {
        activate?: (ctx: PluginContext) => unknown;
        default?: (ctx: PluginContext) => unknown;
      };
      // The plugin may have been disabled while the module was in flight.
      if (this.api !== api || this.loading.get(plugin.id) !== entry) {
        for (const link of links) link.remove();
        return;
      }
      const disposers: Array<() => void> = [];
      const context = this.createContext(plugin, api, disposers);
      const activate = module.activate ?? module.default;
      if (typeof activate === 'function') {
        await activate(context);
      } else {
        throw new Error('client module exports neither activate nor a default function');
      }
      this.loaded.set(plugin.id, { entry, disposers, links });
      delete this.errors[plugin.id];
      this.loading.delete(plugin.id);
      this.emit();
    } catch (error) {
      this.loading.delete(plugin.id);
      for (const link of links) link.remove();
      this.errors[plugin.id] = errorMessage(error);
      console.warn(`[plugin:${plugin.id}] native client failed to load`, error);
      this.emit();
    }
  }

  private createContext(
    plugin: PluginInfo,
    api: AgentClient,
    disposers: Array<() => void>,
  ): PluginContext {
    let sequence = 0;
    const registerSlot = (slot: PluginSlotName, input: PluginSlotRegistration): (() => void) => {
      const id = (input.id ?? `slot-${String(++sequence)}`).trim();
      if (id === '') throw new Error('a plugin slot contribution needs a non-empty id');
      if (typeof input.render !== 'function') throw new Error(`slot ${id} has no render function`);
      const item: PluginContribution = {
        plugin: plugin.id,
        pluginTitle: plugin.name || plugin.id,
        slot,
        id,
        label: input.label ?? input.title ?? id,
        title: input.title ?? input.label ?? id,
        lead: input.lead ?? '',
        group: input.group ?? 'settings.nav.group.extensions',
        order: input.order ?? 0,
        ...(input.icon === undefined ? {} : { icon: input.icon }),
        page: input.page ?? id,
        render: input.render,
      };
      this.contributions = [...this.contributions.filter((known) => !(known.plugin === plugin.id && known.slot === slot && known.id === id)), item];
      this.emit();
      const dispose = (): void => {
        this.contributions = this.contributions.filter((known) => known !== item);
        this.emit();
      };
      disposers.push(dispose);
      return dispose;
    };
    return {
      plugin: {
        id: plugin.id,
        name: plugin.name,
        version: plugin.version,
        description: plugin.description,
      },
      React,
      registerSlot,
      settings: {
        registerSection: (section) => registerSlot('settings.section', section),
      },
      api: {
        callTool: (tool, args = {}) => api.callPlugin(plugin.id, tool, args),
        route: (method, path, init = {}) => api.pluginRoute(plugin.id, method, path, init),
        routeJson: async <T = unknown>(method: string, path: string, body?: unknown): Promise<T> => {
          const headers: Record<string, string> = {};
          if (body !== undefined) headers['Content-Type'] = 'application/json';
          const response = await api.pluginRoute(plugin.id, method, path, {
            ...(body === undefined ? {} : { body: JSON.stringify(body) }),
            headers,
          });
          return (await response.json()) as T;
        },
      },
      navigate: (target: string) => {
        window.location.hash = target.startsWith('#')
          ? target
          : `#${target.startsWith('/') ? target : `/${target}`}`;
      },
      openSettings: (section?: string) => {
        let target = section ?? '';
        if (target.includes(':') && !target.startsWith('plugin-')) {
          const [owner, ...rest] = target.split(':');
          target = pluginSectionKey(owner ?? '', rest.join(':'));
        }
        window.location.hash = target === ''
          ? '#/settings'
          : `#/settings?section=${encodeURIComponent(target)}`;
      },
    };
  }

  /** Ask the host for the current catalog and synchronise loaded modules. */
  async refresh(api: AgentClient): Promise<void> {
    const catalog = await api.plugins();
    await this.sync(api, catalog.plugins);
  }
}

export const pluginRuntime = new PluginRuntimeStore();

/** DOM/state id for a plugin-contributed settings section. */
export function pluginSectionKey(plugin: string, id: string): string {
  return `plugin-${plugin}-${id}`.replace(/[^a-zA-Z0-9_-]/g, '-');
}

/** Read every contribution for one slot, sorted by order then plugin/id. */
export function usePluginContributions(slot: PluginSlotName): readonly PluginContribution[] {
  const snapshot = useSyncExternalStore(pluginRuntime.subscribe, pluginRuntime.getSnapshot, pluginRuntime.getSnapshot);
  return React.useMemo(
    () =>
      snapshot.contributions
        .filter((item) => item.slot === slot)
        .sort((a, b) => a.order - b.order || a.plugin.localeCompare(b.plugin) || a.id.localeCompare(b.id)),
    [snapshot, slot],
  );
}

class PluginSlotBoundary extends React.Component<
  { children: React.ReactNode; plugin: string },
  { failed: boolean }
> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: unknown): void {
    console.warn(`[plugin:${this.props.plugin}] slot render failed`, error);
  }

  override render(): React.ReactNode {
    return this.state.failed ? null : this.props.children;
  }
}

export interface PluginSlotProps {
  name: PluginSlotName;
  props?: Record<string, unknown>;
  /** Render just one contribution (plugin/id) — used for settings sections. */
  only?: { plugin: string; id: string };
}

/**
 * Render plugin contributions for one slot. The wrapper uses `display:
 * contents` so host layout rules apply directly to what the plugin renders.
 */
export function PluginSlot({ name, props = {}, only }: PluginSlotProps): React.ReactElement | null {
  const items = usePluginContributions(name);
  const visible = only === undefined
    ? items
    : items.filter((item) => item.plugin === only.plugin && item.id === only.id);
  if (visible.length === 0) return null;
  return (
    <>
      {visible.map((item) => (
        <PluginSlotBoundary key={`${item.plugin}:${item.slot}:${item.id}`} plugin={item.plugin}>
          <div
            className={`plugin-slot plugin-slot-${item.slot.replaceAll('.', '-')}`}
            data-plugin-slot={item.slot}
            data-plugin={item.plugin}
            data-plugin-slot-id={item.id}
          >
            {item.render(props)}
          </div>
        </PluginSlotBoundary>
      ))}
    </>
  );
}

/** Full-page native plugin view for `#/p/<plugin>/<page>`. */
export function PluginPageView({ plugin, page, subpath }: { plugin: string; page: string; subpath: string }): React.ReactElement {
  const pages = usePluginContributions('page');
  const match = pages.find(
    (item) => item.plugin === plugin && (item.page === page || item.id === page),
  );
  if (match === undefined) {
    return (
      <div className="plugin-page-missing">
        <h1>页面不可用</h1>
        <p>插件页面 <code>{plugin}/{page}</code> 未注册，或插件尚未启用。</p>
        <button type="button" className="button" onClick={() => { window.location.hash = '#/'; }}>
          返回
        </button>
      </div>
    );
  }
  return (
    <div className="plugin-page" data-testid="plugin-page">
      <PluginSlotBoundary plugin={match.plugin}>
        {match.render({ plugin, page, subpath, path: subpath }) as React.ReactNode}
      </PluginSlotBoundary>
    </div>
  );
}