// Native plugin runtime: loads same-origin client modules contributed through
// `plugin.json` `contributes.client` and lets them register React slots,
// right-hand dock tabs, model directories, presets, widgets, plan-mode hooks,
// codemode handlers and locale dictionaries inside the host app.
//
// This is deliberately not an iframe: a plugin module runs in the app's own
// realm, gets the host React instance and an authenticated API handle, and can
// register anything a built-in screen can render. Installing the plugin is the
// trust boundary (same as installing a process plugin).
import * as React from 'react';
import { useSyncExternalStore } from 'react';
import type { AgentClient } from '../api/core/client';
import type { PluginInfo } from '../api/core/protocol';
import type { SkillsReport } from '../api/control/capabilityAdmin';
import {
  getLocale,
  subscribeLocale,
  type Locale,
} from '../i18n';
import {
  listDir,
  readFile,
  searchFiles,
  searchPaths,
  writeFile,
  type DirListing,
  type FileText,
  type PathSearchResult,
  type SaveResult,
  type SearchAnswer,
} from '../api/workspace/workbench';
import '../styles/panels/plugins-native.css';

export type PluginSlotName =
  | 'settings.section'
  | 'page'
  | 'sidebar.top'
  | 'sidebar.footer'
  | 'composer.left'
  | 'composer.right'
  | 'composer.overlay'
  | 'plugins.item'
  | 'tool.call.toolview'
  | 'conversation.user.text'
  | 'conversation.input.model.options'
  | 'sidebar.right.pane.tab'
  | 'sidebar.right.pane.title'
  | 'sidebar.right.tab.document';

export interface PluginSlotRegistration {
  /** Stable id inside the plugin. Defaults to a generated slot index. */
  id?: string;
  /** Human label for settings/page/right-tab slots. */
  label?: string;
  title?: string;
  /** Optional supporting line under the settings/page title. */
  lead?: string;
  /** Optional nav group key (settings). Defaults to the extensions group. */
  group?: string;
  /** Smaller order renders first. */
  order?: number;
  /** Text glyph shown in settings navigation or a right dock tab. */
  icon?: React.ReactNode;
  /** Page path segment for `#/p/<plugin>/<id>`. Defaults to `id`. */
  page?: string;
  /** Tool name matched by `tool.call.toolview` (`plugin.tool` or local name). */
  tool?: string;
  render: (props: Record<string, unknown>) => React.ReactNode;
}

export interface PluginRouteInit {
  body?: BodyInit;
  headers?: Record<string, string>;
  signal?: AbortSignal;
}

export interface PluginLocaleDictionaries {
  zh?: Record<string, string>;
  en?: Record<string, string>;
}

export interface PluginModelOption {
  id: string;
  name?: string;
  contextWindowTokens?: number;
  description?: string;
}

export interface PluginModelDirectory {
  id?: string;
  title?: string;
  models: PluginModelOption[];
}

export interface PluginModelDirectoryRecord extends PluginModelDirectory {
  plugin: string;
  pluginTitle: string;
  id: string;
  key: string;
}

export interface PluginPresetContribution {
  id?: string;
  name: string;
  description?: string;
  workbench: string;
  model?: string;
  order?: number;
}

export interface PluginPresetRecord {
  plugin: string;
  pluginTitle: string;
  id: string;
  /** Host-unique id (`plugin:<plugin>:<local id>`). */
  key: string;
  name: string;
  description: string;
  workbench: string;
  model: string;
  order: number;
  createdAt: number;
  updatedAt: number;
}

export interface PluginWidgetContribution {
  id?: string;
  title: string;
  description?: string;
  icon?: string;
  order?: number;
  render: (props: Record<string, unknown>) => React.ReactNode;
}

export interface PluginWidgetRecord extends Omit<PluginWidgetContribution, 'id' | 'order'> {
  plugin: string;
  pluginTitle: string;
  id: string;
  key: string;
  order: number;
}

export interface PluginPlanModeContribution {
  id?: string;
  label: string;
  description?: string;
  order?: number;
  /** Called whenever the composer enters or leaves plan mode. */
  onChange?: (active: boolean, context: { sessionId: string }) => void | Promise<void>;
}

export interface PluginPlanModeRecord extends PluginPlanModeContribution {
  plugin: string;
  pluginTitle: string;
  id: string;
  key: string;
  order: number;
}

export interface PluginCodemodeContribution {
  id?: string;
  label: string;
  description?: string;
  tools?: string[];
  order?: number;
  run?: (input: { input: unknown; sessionId: string }) => unknown | Promise<unknown>;
}

export interface PluginCodemodeRecord extends PluginCodemodeContribution {
  plugin: string;
  pluginTitle: string;
  id: string;
  key: string;
  order: number;
}

export interface PluginWorkspaceFiles {
  readonly sessionId: string;
  list(path?: string, options?: { sessionId?: string }): Promise<DirListing>;
  read(path: string, options?: { sessionId?: string }): Promise<FileText>;
  write(
    path: string,
    text: string,
    expectedSha256?: string,
    options?: { sessionId?: string },
  ): Promise<SaveResult>;
  search(query: string, options?: { sessionId?: string }): Promise<SearchAnswer>;
  paths(query: string, limit?: number, options?: { sessionId?: string }): Promise<PathSearchResult>;
}

export interface PluginContext {
  plugin: { id: string; name?: string; version?: string; description?: string };
  React: typeof React;
  /** Register a native slot contribution. Returns a disposer. */
  registerSlot(slot: PluginSlotName, contribution: PluginSlotRegistration): () => void;
  /**
   * Run a setup effect and track any disposer it returns (DSH-style
   * `ctx.effect(fn, label)`). Everything registered inside is undone when the
   * plugin is disabled or reloaded.
   */
  effect<T>(execute: () => T, label?: string): T;
  /** Convenience alias for `registerSlot('settings.section', ...)`. */
  settings: {
    registerSection(section: PluginSlotRegistration): () => void;
  };
  locale: {
    register(namespace: string, dictionaries: PluginLocaleDictionaries): () => void;
    t(namespace: string, key: string, params?: Record<string, unknown>): string;
    getLocale(): Locale;
    subscribe(listener: () => void): () => void;
  };
  modelDirectories: {
    register(directory: PluginModelDirectory): () => void;
  };
  sidebarRight: {
    /** Open a plugin-contributed right dock tab; `tab` defaults to this plugin. */
    openTab(tab: string, options?: { props?: Record<string, unknown> }): void;
    closeTab(tab?: string): void;
  };
  remote: {
    workspaceFiles: PluginWorkspaceFiles;
  };
  presets: {
    register(preset: PluginPresetContribution): () => void;
  };
  widgets: {
    register(widget: PluginWidgetContribution): () => void;
  };
  planMode: {
    register(extension: PluginPlanModeContribution): () => void;
  };
  codemode: {
    register(extension: PluginCodemodeContribution): () => void;
    list(): readonly PluginCodemodeRecord[];
  };
  api: {
    /** Call one tool exposed by this plugin through `/api/plugins/{id}/call`. */
    callTool(tool: string, args?: Record<string, unknown>): Promise<{ output: string; isError: boolean }>;
    /** Raw authenticated HTTP request to `/api/plugins/{id}/route/...`. */
    route(method: string, path: string, init?: PluginRouteInit): Promise<Response>;
    /** Convenience JSON request against the plugin's own HTTP routes. */
    routeJson<T = unknown>(method: string, path: string, body?: unknown): Promise<T>;
    /** Read the host's skill roster (same data as Settings → Skills). */
    skills(): Promise<SkillsReport>;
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
  tool?: string;
  render: (props: Record<string, unknown>) => React.ReactNode;
}

export interface PluginClientModule {
  activate?: (ctx: PluginContext) => unknown;
  default?: ((ctx: PluginContext) => unknown) | { activate?: (ctx: PluginContext) => unknown; default?: (ctx: PluginContext) => unknown };
  presets?: PluginPresetContribution[] | ((ctx: PluginContext) => PluginPresetContribution[]);
  widgets?: PluginWidgetContribution[] | ((ctx: PluginContext) => PluginWidgetContribution[]);
  planMode?: PluginPlanModeContribution | PluginPlanModeContribution[] | ((ctx: PluginContext) => PluginPlanModeContribution | PluginPlanModeContribution[]);
  codemode?: PluginCodemodeContribution | PluginCodemodeContribution[] | ((ctx: PluginContext) => PluginCodemodeContribution | PluginCodemodeContribution[]);
}

interface LocaleRecord {
  plugin: string;
  namespace: string;
  dictionaries: PluginLocaleDictionaries;
}

export interface RuntimeSnapshot {
  contributions: readonly PluginContribution[];
  modelDirectories: readonly PluginModelDirectoryRecord[];
  presets: readonly PluginPresetRecord[];
  widgets: readonly PluginWidgetRecord[];
  planModes: readonly PluginPlanModeRecord[];
  codemodes: readonly PluginCodemodeRecord[];
  openedTabs: Readonly<Record<string, unknown>>;
  errors: Readonly<Record<string, string>>;
  version: number;
}

interface LoadedPlugin {
  entry: string;
  css: string;
  revision: string;
  disposers: Array<() => void>;
  links: HTMLLinkElement[];
}

/** Revision key for a client contribution. Old v1 manifests without a
 * revision fall back to the plugin version and stay loadable. */
export function clientAssetRevision(plugin: Pick<PluginInfo, 'client' | 'version'>): string {
  return plugin.client?.revision?.trim() || plugin.version?.trim() || '';
}

/** URL for a native client asset, revisioned when one is available so a
 * same-entry in-place update opens a fresh ESM cache slot and stylesheet. */
export function clientAssetUrl(
  apiBaseUrl: string,
  plugin: Pick<PluginInfo, 'id' | 'client' | 'version'>,
  relative: string,
): string {
  const base = `${apiBaseUrl}/api/periphery/client/${encodeURIComponent(plugin.id)}`;
  const url = `${base}/${relative}`;
  const revision = clientAssetRevision(plugin);
  return revision === '' ? url : `${url}?v=${encodeURIComponent(revision)}`;
}

function clientAssetKey(plugin: Pick<PluginInfo, 'client' | 'version'>): string {
  const client = plugin.client;
  if (client === undefined) return '';
  return `${client.entry}\u0000${client.css ?? ''}\u0000${clientAssetRevision(plugin)}`;
}

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message !== '' ? error.message : String(error);
}

function slugId(value: string): string {
  const slug = value.trim().toLowerCase().replace(/[^a-z0-9._-]+/g, '-').replace(/^-+|-+$/g, '');
  return slug === '' ? 'item' : slug.slice(0, 48);
}

/** Host-unique right-dock tab key for a plugin contribution. */
export function pluginDockTabKey(plugin: string, id: string): string {
  return `plugin:${plugin}:${id}`;
}

/** Parse a plugin right-dock tab key; built-in keys return null. */
export function parsePluginDockTabKey(key: string): { plugin: string; id: string } | null {
  if (!key.startsWith('plugin:')) return null;
  const rest = key.slice('plugin:'.length);
  const split = rest.indexOf(':');
  if (split <= 0 || split === rest.length - 1) return null;
  return { plugin: rest.slice(0, split), id: rest.slice(split + 1) };
}

/** Validate a right-dock tab key (built-in or plugin-shaped). */
export function isDockTabKey(value: string): boolean {
  const plugin = parsePluginDockTabKey(value);
  if (plugin === null) return !value.startsWith('plugin:');
  return /^[a-z0-9][a-z0-9._-]*$/.test(plugin.plugin) && /^[A-Za-z0-9._-]+$/.test(plugin.id);
}


function interpolate(template: string, params?: Record<string, unknown>): string {
  if (params === undefined) return template;
  return template.replace(/\{(\w+)\}/g, (whole, name: string) => {
    const value = params[name];
    return value === undefined ? whole : String(value);
  });
}

export class PluginRuntimeStore {
  private contributions: PluginContribution[] = [];
  private modelDirectories: PluginModelDirectoryRecord[] = [];
  private presets: PluginPresetRecord[] = [];
  private widgets: PluginWidgetRecord[] = [];
  private planModes: PluginPlanModeRecord[] = [];
  private codemodes: PluginCodemodeRecord[] = [];
  private openedTabs: Record<string, unknown> = {};
  private locales = new Map<string, LocaleRecord>();
  private errors: Record<string, string> = {};
  private loaded = new Map<string, LoadedPlugin>();
  private loading = new Map<string, string>();
  /** Plugin ids that should currently be loaded according to the host catalog. */
  private desired = new Set<string>();
  private api: AgentClient | null = null;
  private activeSessionId = '';
  private sequence = 0;
  private listeners = new Set<() => void>();
  private localeListeners = new Set<() => void>();
  private snapshot: RuntimeSnapshot = {
    contributions: [],
    modelDirectories: [],
    presets: [],
    widgets: [],
    planModes: [],
    codemodes: [],
    openedTabs: {},
    errors: {},
    version: 0,
  };

  constructor() {
    subscribeLocale(() => {
      for (const listener of [...this.localeListeners]) listener();
      this.emit();
    });
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  getSnapshot = (): RuntimeSnapshot => this.snapshot;

  setActiveSession(sessionId: string): void {
    this.activeSessionId = sessionId;
  }

  getActiveSession(): string {
    return this.activeSessionId;
  }

  private emit(): void {
    this.snapshot = {
      contributions: [...this.contributions],
      modelDirectories: [...this.modelDirectories],
      presets: [...this.presets],
      widgets: [...this.widgets],
      planModes: [...this.planModes],
      codemodes: [...this.codemodes],
      openedTabs: { ...this.openedTabs },
      errors: { ...this.errors },
      version: this.snapshot.version + 1,
    };
    for (const listener of [...this.listeners]) listener();
  }

  private nextId(input: { id?: string; label?: string; title?: string; name?: string }): string {
    const explicit = (input.id ?? '').trim();
    if (explicit !== '') return slugId(explicit);
    const label = (input.label ?? input.title ?? input.name ?? '').trim();
    if (label !== '') return slugId(label);
    return `item-${String(++this.sequence)}`;
  }

  /** Ask the host to reveal a plugin-contributed right dock tab. */
  openRightTab(plugin: string, tab: string, props: Record<string, unknown> = {}): string {
    const key = tab.startsWith('plugin:') ? tab : pluginDockTabKey(plugin, slugId(tab));
    this.openedTabs = { ...this.openedTabs, [key]: { ...(this.openedTabs[key] as Record<string, unknown> | undefined), ...props } };
    this.emit();
    if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
      window.dispatchEvent(new CustomEvent('h-agent:open-dock-tab', { detail: { tab: key, props } }));
    }
    return key;
  }

  closeRightTab(tab?: string): void {
    if (tab !== undefined) {
      const next = { ...this.openedTabs };
      delete next[tab];
      this.openedTabs = next;
      this.emit();
    }
    if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
      window.dispatchEvent(new CustomEvent('h-agent:close-dock-tab', { detail: { tab } }));
    }
  }

  /** Fire registered plan-mode hooks; failures never break the composer. */
  notifyPlanMode(active: boolean): void {
    for (const extension of [...this.planModes]) {
      if (extension.onChange === undefined) continue;
      try {
        const result = extension.onChange(active, { sessionId: this.activeSessionId });
        if (result !== undefined && typeof (result as Promise<unknown>).catch === 'function') {
          void (result as Promise<unknown>).catch((error: unknown) => {
            console.warn(`[plugin:${extension.plugin}] plan-mode hook failed`, error);
          });
        }
      } catch (error) {
        console.warn(`[plugin:${extension.plugin}] plan-mode hook failed`, error);
      }
    }
  }

  /** Run one plugin-contributed codemode handler by plugin/local id. */
  async runCodemode(plugin: string, id: string, input: unknown): Promise<unknown> {
    const key = `${plugin}:${slugId(id)}`;
    const found = this.codemodes.find((item) => item.key === key || (item.plugin === plugin && item.id === id));
    if (found === undefined) throw new Error(`unknown plugin codemode extension ${plugin}:${id}`);
    if (found.run === undefined) throw new Error(`plugin codemode extension ${key} has no run handler`);
    return await found.run({ input, sessionId: this.activeSessionId });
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
    this.desired = new Set(active.keys());
    let changed = false;
    for (const [id, loaded] of [...this.loaded.entries()]) {
      const plugin = active.get(id);
      const key = plugin === undefined ? '' : clientAssetKey(plugin);
      if (
        plugin === undefined ||
        key !== `${loaded.entry}\u0000${loaded.css}\u0000${loaded.revision}`
      ) {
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
    this.loading.delete(id);
    const loaded = this.loaded.get(id);
    if (loaded !== undefined) {
      for (const dispose of loaded.disposers) {
        try {
          dispose();
        } catch {
          // A plugin disposer failing must not block removal.
        }
      }
      for (const link of loaded.links) link.remove();
      this.loaded.delete(id);
    }
    this.contributions = this.contributions.filter((item) => item.plugin !== id);
    this.modelDirectories = this.modelDirectories.filter((item) => item.plugin !== id);
    this.presets = this.presets.filter((item) => item.plugin !== id);
    this.widgets = this.widgets.filter((item) => item.plugin !== id);
    this.planModes = this.planModes.filter((item) => item.plugin !== id);
    this.codemodes = this.codemodes.filter((item) => item.plugin !== id);
    for (const [key, record] of [...this.locales.entries()]) {
      if (record.plugin === id) this.locales.delete(key);
    }
    const prefix = `plugin:${id}:`;
    const nextTabs: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(this.openedTabs)) {
      if (!key.startsWith(prefix)) nextTabs[key] = value;
    }
    this.openedTabs = nextTabs;
  }

  private async load(plugin: PluginInfo): Promise<void> {
    const client = plugin.client;
    if (client === undefined || client.entry === '') return;
    const key = clientAssetKey(plugin);
    const current = this.loaded.get(plugin.id);
    if (
      current !== undefined &&
      current.entry === client.entry &&
      current.css === (client.css ?? '') &&
      current.revision === clientAssetRevision(plugin)
    ) {
      return;
    }
    if (this.loading.get(plugin.id) === key) return;
    const api = this.api;
    if (api === null) return;
    this.loading.set(plugin.id, key);
    const links: HTMLLinkElement[] = [];
    if (client.css !== undefined && client.css !== '') {
      const link = document.createElement('link');
      link.rel = 'stylesheet';
      link.href = clientAssetUrl(api.baseUrl, plugin, client.css);
      link.dataset.plugin = plugin.id;
      document.head.appendChild(link);
      links.push(link);
    }
    try {
      const module = (await import(
        /* @vite-ignore */ clientAssetUrl(api.baseUrl, plugin, client.entry)
      )) as PluginClientModule;
      // The plugin may have been disabled or replaced while the module was in flight.
      if (
        this.api !== api ||
        this.loading.get(plugin.id) !== key ||
        !this.desired.has(plugin.id)
      ) {
        for (const link of links) link.remove();
        if (this.loading.get(plugin.id) === key) this.loading.delete(plugin.id);
        return;
      }
      const loaded = await this.runModule(plugin, module, api);
      // Disabling or replacing the plugin during async activation must also
      // roll back everything the plugin just registered instead of leaving a
      // zombie contribution.
      if (
        this.api !== api ||
        this.loading.get(plugin.id) !== key ||
        !this.desired.has(plugin.id)
      ) {
        for (const dispose of loaded.disposers) {
          try {
            dispose();
          } catch {
            // Roll back as much as possible after a concurrent disable.
          }
        }
        for (const link of links) link.remove();
        if (this.loading.get(plugin.id) === key) this.loading.delete(plugin.id);
        return;
      }
      loaded.links.push(...links);
      this.loaded.set(plugin.id, loaded);
      delete this.errors[plugin.id];
      this.loading.delete(plugin.id);
      this.emit();
    } catch (error) {
      if (this.loading.get(plugin.id) === key) this.loading.delete(plugin.id);
      for (const link of links) link.remove();
      if (!this.desired.has(plugin.id)) return;
      this.errors[plugin.id] = errorMessage(error);
      console.warn(`[plugin:${plugin.id}] native client failed to load`, error);
      this.emit();
    }
  }

  private async runModule(
    plugin: PluginInfo,
    module: PluginClientModule,
    api: AgentClient,
  ): Promise<LoadedPlugin> {
    const disposers: Array<() => void> = [];
    const context = this.createContext(plugin, api, disposers);
    try {
      const activate = module.activate ?? (typeof module.default === 'function' ? module.default : module.default?.activate ?? module.default?.default);
      if (typeof activate === 'function') {
        await activate(context);
      } else if (
        module.presets === undefined &&
        module.widgets === undefined &&
        module.planMode === undefined &&
        module.codemode === undefined
      ) {
        throw new Error('client module exports neither activate nor a default function');
      }
      this.registerExports(context, module, disposers);
    } catch (error) {
      for (const dispose of disposers) {
        try {
          dispose();
        } catch {
          // Ignore disposer failures while rolling back a failed activation.
        }
      }
      throw error;
    }
    return {
      entry: plugin.client?.entry ?? 'embedded',
      css: plugin.client?.css ?? '',
      revision: clientAssetRevision(plugin),
      disposers,
      links: [],
    };
  }

  /**
   * Register an already-imported client module. The URL loader (`sync`) and
   * embedders/tests use the same activation path so module exports (`presets`,
   * `widgets`, `planMode`, `codemode`) behave identically in both.
   */
  async registerModule(
    plugin: {
      id: string;
      name?: string;
      version?: string;
      description?: string;
      client?: PluginInfo['client'];
    },
    api: AgentClient,
    module: PluginClientModule,
  ): Promise<void> {
    this.api = api;
    const full = plugin as PluginInfo;
    try {
      const loaded = await this.runModule(full, module, api);
      this.loaded.set(plugin.id, loaded);
      delete this.errors[plugin.id];
      this.emit();
    } catch (error) {
      this.errors[plugin.id] = errorMessage(error);
      this.emit();
      throw error;
    }
  }

  private registerExports(
    context: PluginContext,
    module: PluginClientModule,
    disposers: Array<() => void>,
  ): void {
    const resolve = <T,>(value: T[] | ((ctx: PluginContext) => T[]) | undefined): T[] => {
      if (value === undefined) return [];
      return typeof value === 'function' ? (value as (ctx: PluginContext) => T[])(context) : value;
    };
    const resolveList = <T,>(
      value: T | T[] | ((ctx: PluginContext) => T | T[]) | undefined,
    ): T[] => {
      if (value === undefined) return [];
      const evaluated = typeof value === 'function'
        ? (value as (ctx: PluginContext) => T | T[])(context)
        : value;
      return Array.isArray(evaluated) ? evaluated : [evaluated];
    };
    for (const preset of resolve(module.presets)) disposers.push(context.presets.register(preset));
    for (const widget of resolve(module.widgets)) disposers.push(context.widgets.register(widget));
    for (const extension of resolveList(module.planMode)) disposers.push(context.planMode.register(extension));
    for (const extension of resolveList(module.codemode)) disposers.push(context.codemode.register(extension));
  }

  private createContext(
    plugin: PluginInfo,
    api: AgentClient,
    disposers: Array<() => void>,
  ): PluginContext {
    let sequence = 0;
    const pluginTitle = plugin.name || plugin.id;
    const track = (dispose: () => void): (() => void) => {
      disposers.push(dispose);
      return dispose;
    };
    const registerSlot = (slot: PluginSlotName, input: PluginSlotRegistration): (() => void) => {
      const id = (input.id ?? `slot-${String(++sequence)}`).trim();
      if (id === '') throw new Error('a plugin slot contribution needs a non-empty id');
      if (typeof input.render !== 'function') throw new Error(`slot ${id} has no render function`);
      const item: PluginContribution = {
        plugin: plugin.id,
        pluginTitle,
        slot,
        id,
        label: input.label ?? input.title ?? id,
        title: input.title ?? input.label ?? id,
        lead: input.lead ?? '',
        group: input.group ?? 'settings.nav.group.extensions',
        order: input.order ?? 0,
        ...(input.icon === undefined ? {} : { icon: input.icon }),
        page: input.page ?? id,
        ...(input.tool === undefined ? {} : { tool: input.tool }),
        render: input.render,
      };
      this.contributions = [...this.contributions.filter((known) => !(known.plugin === plugin.id && known.slot === slot && known.id === id)), item];
      this.emit();
      const dispose = (): void => {
        this.contributions = this.contributions.filter((known) => known !== item);
        this.emit();
      };
      return track(dispose);
    };

    const requireSession = (sessionId?: string): string => {
      const resolved = sessionId ?? this.activeSessionId;
      if (resolved === '') throw new Error('no active session for ctx.remote.workspaceFiles');
      return resolved;
    };

    const workspaceFiles: PluginWorkspaceFiles = {
      get sessionId() {
        return thisActiveSession();
      },
      list: (path = '', options) => listDir(requireSession(options?.sessionId), path),
      read: (path, options) => readFile(requireSession(options?.sessionId), path),
      write: (path, text, expectedSha256, options) =>
        writeFile(requireSession(options?.sessionId), path, text, expectedSha256),
      search: (query, options) => searchFiles(requireSession(options?.sessionId), query),
      paths: (query, limit = 20, options) => searchPaths(requireSession(options?.sessionId), query, limit),
    };
    const thisActiveSession = (): string => this.activeSessionId;

    const context: PluginContext = {
      plugin: {
        id: plugin.id,
        name: plugin.name,
        version: plugin.version,
        description: plugin.description,
      },
      React,
      registerSlot,
      effect: <T,>(execute: () => T, _label?: string): T => {
        const result = execute();
        if (typeof result === 'function') track(result as unknown as () => void);
        return result;
      },
      settings: {
        registerSection: (section) => registerSlot('settings.section', section),
      },
      locale: {
        register: (namespace, dictionaries) => {
          const ns = namespace.trim();
          if (ns === '') throw new Error('locale namespace must not be empty');
          const key = `${plugin.id}:${ns}`;
          const record: LocaleRecord = {
            plugin: plugin.id,
            namespace: ns,
            dictionaries: dictionaries ?? {},
          };
          this.locales.set(key, record);
          for (const listener of [...this.localeListeners]) listener();
          this.emit();
          return track(() => {
            if (this.locales.get(key) === record) {
              this.locales.delete(key);
              for (const listener of [...this.localeListeners]) listener();
              this.emit();
            }
          });
        },
        t: (namespace, key, params) => {
          const record = this.locales.get(`${plugin.id}:${namespace.trim()}`);
          const table = getLocale() === 'en'
            ? (record?.dictionaries.en ?? record?.dictionaries.zh)
            : record?.dictionaries.zh;
          const template = table?.[key] ?? record?.dictionaries.en?.[key] ?? key;
          return interpolate(template, params);
        },
        getLocale: () => getLocale(),
        subscribe: (listener) => {
          this.localeListeners.add(listener);
          return () => {
            this.localeListeners.delete(listener);
          };
        },
      },
      modelDirectories: {
        register: (input) => {
          const id = this.nextId({ id: input.id ?? input.title ?? 'models' });
          const record: PluginModelDirectoryRecord = {
            plugin: plugin.id,
            pluginTitle,
            id,
            key: `${plugin.id}:${id}`,
            title: input.title ?? pluginTitle,
            models: Array.isArray(input.models) ? input.models.filter((model) => typeof model.id === 'string' && model.id.trim() !== '') : [],
          };
          this.modelDirectories = [...this.modelDirectories.filter((known) => known.key !== record.key), record];
          this.emit();
          return track(() => {
            this.modelDirectories = this.modelDirectories.filter((known) => known !== record);
            this.emit();
          });
        },
      },
      sidebarRight: {
        openTab: (tab, options) => {
          this.openRightTab(plugin.id, tab, options?.props ?? {});
        },
        closeTab: (tab) => {
          const key = tab === undefined ? undefined : (tab.startsWith('plugin:') ? tab : pluginDockTabKey(plugin.id, slugId(tab)));
          this.closeRightTab(key);
        },
      },
      remote: {
        workspaceFiles,
      },
      presets: {
        register: (input) => {
          const id = this.nextId({ id: input.id ?? input.name });
          const record: PluginPresetRecord = {
            plugin: plugin.id,
            pluginTitle,
            id,
            key: `plugin:${plugin.id}:${id}`,
            name: input.name || pluginTitle,
            description: input.description ?? '',
            workbench: input.workbench ?? 'general',
            model: input.model ?? '',
            order: input.order ?? 0,
            createdAt: 0,
            updatedAt: 0,
          };
          this.presets = [...this.presets.filter((known) => known.key !== record.key), record];
          this.emit();
          return track(() => {
            this.presets = this.presets.filter((known) => known !== record);
            this.emit();
          });
        },
      },
      widgets: {
        register: (input) => {
          const id = this.nextId({ id: input.id ?? input.title });
          if (typeof input.render !== 'function') throw new Error(`widget ${id} needs a render function`);
          const record: PluginWidgetRecord = {
            plugin: plugin.id,
            pluginTitle,
            id,
            key: `plugin:${plugin.id}:${id}`,
            title: input.title || pluginTitle,
            ...(input.description === undefined ? {} : { description: input.description }),
            ...(input.icon === undefined ? {} : { icon: input.icon }),
            order: input.order ?? 0,
            render: input.render,
          };
          this.widgets = [...this.widgets.filter((known) => known.key !== record.key), record];
          this.emit();
          return track(() => {
            this.widgets = this.widgets.filter((known) => known !== record);
            this.emit();
          });
        },
      },
      planMode: {
        register: (input) => {
          const id = this.nextId({ id: input.id ?? input.label });
          const record: PluginPlanModeRecord = {
            plugin: plugin.id,
            pluginTitle,
            id,
            key: `${plugin.id}:${id}`,
            label: input.label || pluginTitle,
            ...(input.description === undefined ? {} : { description: input.description }),
            ...(input.onChange === undefined ? {} : { onChange: input.onChange }),
            order: input.order ?? 0,
          };
          this.planModes = [...this.planModes.filter((known) => known.key !== record.key), record];
          this.emit();
          return track(() => {
            this.planModes = this.planModes.filter((known) => known !== record);
            this.emit();
          });
        },
      },
      codemode: {
        register: (input) => {
          const id = this.nextId({ id: input.id ?? input.label });
          const record: PluginCodemodeRecord = {
            plugin: plugin.id,
            pluginTitle,
            id,
            key: `${plugin.id}:${id}`,
            label: input.label || pluginTitle,
            ...(input.description === undefined ? {} : { description: input.description }),
            ...(input.tools === undefined ? {} : { tools: [...input.tools] }),
            ...(input.run === undefined ? {} : { run: input.run }),
            order: input.order ?? 0,
          };
          this.codemodes = [...this.codemodes.filter((known) => known.key !== record.key), record];
          this.emit();
          return track(() => {
            this.codemodes = this.codemodes.filter((known) => known !== record);
            this.emit();
          });
        },
        list: () => [...this.codemodes],
      },
      api: {
        callTool: (tool, args = {}) => api.callPlugin(plugin.id, tool, args),
        route: (method, path, init = {}) => api.pluginRoute(plugin.id, method, path, init),
        routeJson: async <T,>(method: string, path: string, body?: unknown): Promise<T> => {
          const headers: Record<string, string> = {};
          if (body !== undefined) headers['Content-Type'] = 'application/json';
          const response = await api.pluginRoute(plugin.id, method, path, {
            ...(body === undefined ? {} : { body: JSON.stringify(body) }),
            headers,
          });
          return (await response.json()) as T;
        },
        skills: () => api.skills(),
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
    return context;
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

/** Subscribe to the whole runtime snapshot (widgets, directories, open tabs...). */
export function usePluginRuntimeSnapshot(): RuntimeSnapshot {
  return useSyncExternalStore(pluginRuntime.subscribe, pluginRuntime.getSnapshot, pluginRuntime.getSnapshot);
}

export function usePluginPresets(): readonly PluginPresetRecord[] {
  const snapshot = usePluginRuntimeSnapshot();
  return React.useMemo(
    () => [...snapshot.presets].sort((a, b) => a.order - b.order || a.plugin.localeCompare(b.plugin) || a.id.localeCompare(b.id)),
    [snapshot],
  );
}

export function usePluginModelDirectories(): readonly PluginModelDirectoryRecord[] {
  const snapshot = usePluginRuntimeSnapshot();
  return snapshot.modelDirectories;
}

export function usePluginWidgets(): readonly PluginWidgetRecord[] {
  const snapshot = usePluginRuntimeSnapshot();
  return React.useMemo(
    () => [...snapshot.widgets].sort((a, b) => a.order - b.order || a.plugin.localeCompare(b.plugin) || a.id.localeCompare(b.id)),
    [snapshot],
  );
}

export function usePluginPlanModes(): readonly PluginPlanModeRecord[] {
  const snapshot = usePluginRuntimeSnapshot();
  return React.useMemo(
    () => [...snapshot.planModes].sort((a, b) => a.order - b.order || a.plugin.localeCompare(b.plugin)),
    [snapshot],
  );
}

export function usePluginCodemodes(): readonly PluginCodemodeRecord[] {
  const snapshot = usePluginRuntimeSnapshot();
  return snapshot.codemodes;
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
  /** Render just one contribution (plugin/id), or all contributions of one plugin. */
  only?: { plugin: string; id?: string };
}

/**
 * Render plugin contributions for one slot. The wrapper uses `display:
 * contents` so host layout rules apply directly to what the plugin renders.
 */
export function PluginSlot({ name, props = {}, only }: PluginSlotProps): React.ReactElement | null {
  const items = usePluginContributions(name);
  const visible = only === undefined
    ? items
    : items.filter((item) => item.plugin === only.plugin && (only.id === undefined || item.id === only.id));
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

/** Widget board shown on the new-session landing page when plugins contribute widgets. */
export function PluginWidgetBoard(): React.ReactElement | null {
  const widgets = usePluginWidgets();
  if (widgets.length === 0) return null;
  return (
    <section className="plugin-widget-board" data-testid="plugin-widget-board" aria-label="插件小组件">
      {widgets.map((widget) => (
        <PluginSlotBoundary key={widget.key} plugin={widget.plugin}>
          <article className="plugin-widget-card" data-plugin-widget={widget.key}>
            <header className="plugin-widget-head">
              {widget.icon !== undefined && <span className="plugin-widget-icon" aria-hidden="true">{widget.icon}</span>}
              <span className="plugin-widget-title">{widget.title}</span>
            </header>
            {widget.description !== undefined && widget.description !== '' && (
              <p className="plugin-widget-desc">{widget.description}</p>
            )}
            <div className="plugin-widget-body">
              {widget.render({
                plugin: widget.plugin,
                navigate: (target: string) => {
                  window.location.hash = target.startsWith('#') ? target : `#${target.startsWith('/') ? target : `/${target}`}`;
                },
                openSettings: (section?: string) => {
                  let target = section ?? '';
                  if (target.includes(':') && !target.startsWith('plugin-')) {
                    const [owner, ...rest] = target.split(':');
                    target = pluginSectionKey(owner ?? '', rest.join(':'));
                  }
                  window.location.hash = target === '' ? '#/settings' : `#/settings?section=${encodeURIComponent(target)}`;
                },
                React,
              })}
            </div>
          </article>
        </PluginSlotBoundary>
      ))}
    </section>
  );
}

/** Labels of plugin plan-mode extensions, shown while the composer plan toggle is on. */
export function PluginPlanModeHint({ active }: { active: boolean }): React.ReactElement | null {
  const extensions = usePluginPlanModes();
  if (!active || extensions.length === 0) return null;
  return (
    <span className="plugin-plan-hint" data-testid="plugin-plan-hint" title={extensions.map((item) => item.description ?? item.label).join(' · ')}>
      {extensions.map((item) => item.label).join(' · ')}
    </span>
  );
}