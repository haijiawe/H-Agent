// 停靠面板外壳（DockPanel）：右栏的 tab 条、面板舞台，以及全屏/关闭 chrome。
//
// 关键约束：访问过的面板必须保持挂载。编辑器草稿、滚动位置、终端会话都在被切走的
// 那个节点里，卸载就全丢了。所以这里对「访问过」的 tab 一律渲染，只用一个 hidden
// 属性把它藏起来；没访问过的才懒得挂载（可以懒）。
//
// 这是一个受控组件：active / fullscreen 由 lead 持有，这里只报告意图（onActiveChange /
// onFullscreenChange），真正的右栏宽度也归 lead 改。
import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent, ReactNode } from 'react';
import type { BuiltinDockTab, DockTab } from '../../state/workspace/dock';
import {
  PluginSlot,
  parsePluginDockTabKey,
  pluginDockTabKey,
  usePluginContributions,
  usePluginRuntimeSnapshot,
  type PluginContribution,
} from '../../plugins/runtime';
import '../../styles/shell/dock.css';
import { t as ui } from '../../i18n';


export type { DockTab } from '../../state/workspace/dock';

export interface DockPanelProps {
  sessionId: string;
  tabs: readonly DockTab[];
  active: DockTab;
  onActiveChange(next: DockTab): void;
  fullscreen: boolean;
  onFullscreenChange(next: boolean): void;
  onClose(): void;
  files: ReactNode;
  terminal?: ReactNode;
  manuscript?: ReactNode;
  plan?: ReactNode;
  presents?: ReactNode;
  details?: ReactNode;
  browser?: ReactNode;
  desktop?: ReactNode;
  /**
   * A compact, always-on strip above the panel stage. The plan summary belongs
   * here: it should stay visible while the reader is on the work area or terminal,
   * and give way to the full page when the plan tab itself is active.
   */
  planSummary?: ReactNode;
  /** True when the panel is a slide-over rather than a grid column. */
  overlay?: boolean;
}

interface TabMeta {
  label: string;
  glyph: string;
}

/** 每个 tab 的中文名 + 一个字形。字形只是路标，真正的名字永远是中文。 */
const META: Record<BuiltinDockTab, TabMeta> = {
  files: { label: 'ui.a1ff8da47d', glyph: '▤' },
  terminal: { label: 'settings.font.terminal', glyph: '❯' },
  manuscript: { label: 'dyn.3c35e03be7', glyph: '✎' },
  plan: { label: 'ui.c17bb5de3f', glyph: '☑' },
  presents: { label: 'ui.presents.tab', glyph: '◈' },
  details: { label: 'ui.sessionDetails', glyph: '◎' },
  browser: { label: 'dyn.88d650dd4f', glyph: '◫' },
  desktop: { label: 'ui.desktop.tab', glyph: '▣' },
};

/** 内容节点是 null/undefined 时说的话：诚实地承认没接上，而不是画一片空白。 */
const NOT_WIRED = 'dyn.8b879ce497';

export function DockPanel(props: DockPanelProps): React.JSX.Element {
  const {
    sessionId,
    tabs,
    active,
    onActiveChange,
    fullscreen,
    onFullscreenChange,
    onClose,
    files,
    terminal,
    manuscript,
    plan,
    presents,
    details,
    browser,
    desktop,
    planSummary,
    overlay = false,
  } = props;

  // 原生插件可以在右栏加页：`sidebar.right.pane.tab` 与文档型
  // `sidebar.right.tab.document` 都作为停靠页出现，key 为 `plugin:<plugin>:<id>`。
  const paneTabs = usePluginContributions('sidebar.right.pane.tab');
  const documentTabs = usePluginContributions('sidebar.right.tab.document');
  const paneTitles = usePluginContributions('sidebar.right.pane.title');
  const runtime = usePluginRuntimeSnapshot();
  const pluginTabs: readonly PluginContribution[] = [...paneTabs, ...documentTabs].sort(
    (a, b) => a.order - b.order || a.plugin.localeCompare(b.plugin) || a.id.localeCompare(b.id),
  );
  const pluginTabKeys: DockTab[] = [];
  for (const item of pluginTabs) {
    const key = pluginDockTabKey(item.plugin, item.id) as DockTab;
    if (!pluginTabKeys.includes(key)) pluginTabKeys.push(key);
  }
  // tabs 是数组，父组件每次渲染都可能是新引用；用拼接出的键当稳定依赖。
  const allTabs: readonly DockTab[] = [...tabs.filter((tab) => !(tab as string).startsWith('plugin:')), ...pluginTabKeys];
  const allTabsKey = allTabs.join('\u0000');
  const effective: DockTab | null = allTabs.includes(active) ? active : (allTabs[0] ?? null);

  // visited 记录「曾经显示过」的面板。它们必须继续挂着，所以只增不减。
  const [visited, setVisited] = useState<ReadonlySet<DockTab>>(() =>
    effective === null ? new Set<DockTab>() : new Set<DockTab>([effective]),
  );

  // active 不在允许集合里（能力包换了 / 插件停用了）时纠正一次，别崩。
  useEffect(() => {
    if (allTabs.length === 0 || allTabs.includes(active)) return;
    const first = allTabs[0];
    if (first !== undefined) onActiveChange(first);
    // 只在 active 或允许集合变化时检查；onActiveChange 每次渲染都可能是新引用，
    // 放进依赖会导致无限纠正。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, allTabsKey]);

  // 面板一显示就记成已访问；切走后它继续挂着。
  useEffect(() => {
    if (effective === null) return;
    setVisited((prev) => (prev.has(effective) ? prev : new Set(prev).add(effective)));
  }, [effective]);

  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);

  function handleKeyDown(event: ReactKeyboardEvent<HTMLDivElement>): void {
    if (allTabs.length === 0) return;
    const currentIndex = effective === null ? -1 : allTabs.indexOf(effective);
    let nextIndex: number;
    switch (event.key) {
      case 'ArrowRight':
        nextIndex = (currentIndex + 1) % allTabs.length;
        break;
      case 'ArrowLeft':
        nextIndex = (currentIndex - 1 + allTabs.length) % allTabs.length;
        break;
      case 'Home':
        nextIndex = 0;
        break;
      case 'End':
        nextIndex = allTabs.length - 1;
        break;
      default:
        return;
    }
    event.preventDefault();
    const next = allTabs[nextIndex];
    if (next === undefined) return;
    onActiveChange(next);
    // roving tabindex：焦点跟着选中项走，键盘用户下一按就在同一个 tablist 里。
    tabRefs.current[nextIndex]?.focus();
  }

  function pluginEntryFor(tab: DockTab): PluginContribution | undefined {
    const parsed = parsePluginDockTabKey(tab);
    if (parsed === null) return undefined;
    return pluginTabs.find((item) => item.plugin === parsed.plugin && item.id === parsed.id);
  }

  function tabLabel(tab: DockTab): string {
    const plugin = pluginEntryFor(tab);
    if (plugin !== undefined) return plugin.title || plugin.label;
    const meta = META[tab as BuiltinDockTab];
    return meta === undefined ? String(tab) : ui(meta.label);
  }

  function tabGlyph(tab: DockTab): string {
    const plugin = pluginEntryFor(tab);
    if (plugin !== undefined) {
      return typeof plugin.icon === 'string' && plugin.icon !== '' ? plugin.icon : '◆';
    }
    const meta = META[tab as BuiltinDockTab];
    return meta === undefined ? '◆' : meta.glyph;
  }

  function nodeFor(tab: DockTab): ReactNode {
    const plugin = pluginEntryFor(tab);
    if (plugin !== undefined) {
      const opened = runtime.openedTabs[tab];
      const extra = typeof opened === 'object' && opened !== null ? (opened as Record<string, unknown>) : {};
      return (
        <PluginSlot
          name={plugin.slot}
          only={{ plugin: plugin.plugin, id: plugin.id }}
          props={{ sessionId, tab, ...extra }}
        />
      );
    }
    switch (tab as BuiltinDockTab) {
      case 'files':
        return files;
      case 'terminal':
        return terminal;
      case 'manuscript':
        return manuscript;
      case 'plan':
        return plan;
      case 'presents':
        return presents;
      case 'details':
        return details;
      case 'browser':
        return browser;
      case 'desktop':
        return desktop;
    }
  }

  return (
    <div className="dock-panel" data-testid="dock-panel" data-session-id={sessionId}>
      <div className="dock-header">
        <div
          className="dock-tablist"
          role="tablist"
          aria-label={ui('ui.3ffda8fe1d')}
          onKeyDown={handleKeyDown}
        >
          {allTabs.map((tab, index) => {
            const selected = tab === effective;
            const parsedTab = parsePluginDockTabKey(tab);
            const label = tabLabel(tab);
            const plugin = pluginEntryFor(tab);
            // 自定义页签标题与页签使用同一个插件 + id 命名，只替换对应页的标题，
            // 同插件的其它右栏页（例如文档页）仍使用自己的 label。
            const customTitle = parsedTab === null
              ? []
              : paneTitles.filter((item) => item.plugin === parsedTab.plugin && item.id === parsedTab.id);
            const opened = runtime.openedTabs[tab];
            const titleProps = {
              sessionId,
              tab,
              tabId: parsedTab?.id ?? '',
              ...(typeof opened === 'object' && opened !== null ? (opened as Record<string, unknown>) : {}),
            };
            return (
              <button
                key={tab}
                type="button"
                role="tab"
                id={`dock-tab-${tab}`}
                className="dock-tab"
                data-testid={`dock-tab-${tab}`}
                data-plugin-tab={plugin === undefined ? undefined : plugin.plugin}
                aria-selected={selected}
                aria-label={label}
                title={label}
                aria-controls={`dock-panel-${tab}`}
                tabIndex={selected ? 0 : -1}
                ref={(element) => {
                  tabRefs.current[index] = element;
                }}
                onClick={() => {
                  if (!selected) onActiveChange(tab);
                }}
              >
                <span className="dock-tab-glyph" aria-hidden="true">
                  {tabGlyph(tab)}
                </span>
                <span className="dock-tab-label">
                  {customTitle.length > 0
                    ? customTitle.map((item) => (
                        <PluginSlot
                          key={`${item.plugin}:${item.id}`}
                          name="sidebar.right.pane.title"
                          only={{ plugin: item.plugin, id: item.id }}
                          props={titleProps}
                        />
                      ))
                    : label}
                </span>
              </button>
            );
          })}
        </div>
        <div className="dock-actions">
          {!overlay && (
            <button
              type="button"
              className="dock-icon-button"
              data-testid="dock-fullscreen"
              aria-pressed={fullscreen}
              aria-label={fullscreen ? ui("dyn.a170c537d0") : ui("dyn.93c44f6b1b")}
              title={fullscreen ? ui("dyn.a170c537d0") : ui("dyn.93c44f6b1b")}
              onClick={() => {
                onFullscreenChange(!fullscreen);
              }}
            >
              <span aria-hidden="true">{fullscreen ? '⤡' : '⛶'}</span>
            </button>
          )}
          <button
            type="button"
            className="dock-icon-button"
            data-testid="dock-close"
            aria-label={ui('ui.d4c32a8d9f')}
            title={ui('ui.d4c32a8d9f')}
            onClick={onClose}
          >
            <span aria-hidden="true">✕</span>
          </button>
        </div>
      </div>

      {effective !== 'plan' && planSummary !== null && planSummary !== undefined && (
        <div className="dock-plan-summary">{planSummary}</div>
      )}

      {allTabs.length === 0 ? (
        <div className="dock-body">
          <p className="dock-note">{ui('ui.fdc34e027b')}</p>
        </div>
      ) : (
        <div className="dock-body">
          {allTabs.map((tab) => {
            const mounted = tab === effective || visited.has(tab);
            if (!mounted) return null;
            const content = nodeFor(tab);
            const isActive = tab === effective;
            return (
              <div
                key={tab}
                role="tabpanel"
                id={`dock-panel-${tab}`}
                className="dock-tabpanel"
                data-testid={`dock-tabpanel-${tab}`}
                aria-labelledby={`dock-tab-${tab}`}
                hidden={!isActive}
                tabIndex={0}
              >
                {content === null || content === undefined ? (
                  <p className="dock-note">{ui(NOT_WIRED)}</p>
                ) : (
                  content
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
