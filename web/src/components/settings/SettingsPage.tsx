// 设置页：偏好（通用设置）、配置（模型、智能体、技能、MCP）、
// 扩展（插件、插件市场、接入与扩展、开发示例）、系统（能力总览、诊断与维护）。
//
// 这个形状参考了成熟设置页的收拢方式：常用偏好集中在通用；模型、工作台、
// 技能、MCP 是需要单独配置的智能体能力；插件列表、插件市场、外围接入和
// 开发示例各自独立，不再把市场、能力快照和接入面板都塞进「插件」一页；
// 只读的能力快照和诊断维护放在「系统」下。每个左栏分类对应一个独立面板，
// 切换时只挂载当前面板。
//
// 三条设计约束，写在源代码里因为它们会被读者质疑：
//
//   1. 字号现在真的改像素：改一个角色就调 themeStore().setFontSize，store 落盘并
//      把 --h-agent-font-size-* 写到 <html>；web/src/styles/base/typography.css 里有选择器
//      读这些变量。typography.css 的覆盖范围由它自己的文件头列清单——它没有覆盖的
//      表面（大多数 11px 的次要标签）仍然写死像素，这一点在那一节里也说了出来。
//   2. 沙箱与审批这一节一个可写的控件都没有，理由画在屏幕上：一个能在界面上放宽
//      沙箱的开关绕开了启动参数与审批，那不是设置，是后门。SettingsPage.test.tsx
//      有一条测试钉住「这一节里没有任何 input/select/textarea/contenteditable」。
//   3. 读不回来的东西写「读取中…」「读不到」，不画成空态。版本来自 GET /healthz，
//      它在 404 或断网时就是「—」，绝不按协议版本号编一个。
//
// 未选中的节不挂载子组件：这是从成熟设置外壳学来的。以前九节全留在 DOM 里，
// 打开设置会同时发 capabilities、doctor、index 三条读；现在只有当前节发请求。
import { Fragment, useEffect, useRef, useState, useSyncExternalStore, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { PluginSlot, pluginSectionKey, usePluginContributions } from '../../plugins/runtime';
import { AgentClient, captureToken } from '../../api/core/client';
import { fetchHealth } from '../../api/control/health';
import type { Health, PluginInfo, WorkbenchInfo } from '../../api/core/types';
import type { CapabilityReport } from '../../api/control/capabilities';
import type { ProviderReport } from '../../api/providers/providers';
import { preferencesStore } from '../../state/preferences/preferences';
import { isPrimaryWorkbench, visibleWorkbenches } from '../../state/workspace/workbenchPolicy';
import {
  BUSY_ENTER_MODES,
  LINK_OPENINGS,
  type BusyEnter,
  type LinkOpening,
} from '../../state/preferences/preferences';
import {
  notificationPermission,
  requestNotificationPermission,
  type NotificationPermissionView,
} from '../../state/preferences/notifications';
import {
  DEFAULT_FONT_SIZES,
  FONT_ROLES,
  MOTION_PREFERENCES,
  THEME_PREFERENCES,
  themeStore,
  type FontRole,
  type MotionPreference,
  type ThemePreference,
} from '../../state/preferences/theme';
import { CapabilityLists } from './CapabilityLists';
import { ChoiceCard } from './ChoiceCard';
import { FontSizeRow } from './FontSizeRow';
import { AgentDefinitionsSection } from './AgentDefinitionsSection';
import { PacksList } from './PacksList';
import { ProviderSection } from './ProviderSection';
import { SectionShell } from './SectionShell';
import { CapabilityAdmin } from './CapabilityAdmin';
import { MarketSection } from './MarketSection';
import { PluginCatalogSection } from './PluginCatalogSection';
import { PeripherySection } from './PeripherySection';
import { DeveloperSection } from './DeveloperSection';
import { AgentPresetsSection } from './AgentPresetsSection';
import { DoctorSection } from './DoctorSection';
import { IndexSection } from './IndexSection';
import { RuntimeSection } from './RuntimeSection';
import { UsageOverviewSection } from './UsageOverviewSection';
import '../../styles/panels/settings.css';
import '../../styles/panels/settings-morrow.css';
import '../../styles/panels/settings-refresh.css';
import { setLocale, useLocale, t as ui } from '../../i18n';


const THEME_WORDS: Record<ThemePreference, string> = {
  light: 'settings.theme.light',
  dark: 'settings.theme.dark',
  system: 'settings.theme.system',
  anime: 'settings.theme.anime',
};

const THEME_TEXT: Record<ThemePreference, string> = {
  light: 'settings.theme.light.hint',
  dark: 'settings.theme.dark.hint',
  system: 'settings.theme.system.hint',
  anime: 'settings.theme.anime.hint',
};

const MOTION_WORDS: Record<MotionPreference, string> = {
  full: 'settings.motion.full',
  reduced: 'settings.motion.reduced',
  off: 'settings.motion.off',
};

const MOTION_TEXT: Record<MotionPreference, string> = {
  full: 'settings.motion.full.hint',
  reduced: 'settings.motion.reduced.hint',
  off: 'settings.motion.off.hint',
};

const BUSY_ENTER_WORDS: Record<BusyEnter, string> = {
  steer: 'settings.busyEnter.steer',
  queue: 'settings.busyEnter.queue',
};

const LINK_OPENING_WORDS: Record<LinkOpening, string> = {
  'new-tab': 'settings.linkOpening.newTab',
  sidebar: 'settings.linkOpening.sidebar',
};

const LINK_OPENING_HINTS: Record<LinkOpening, string> = {
  'new-tab': 'settings.linkOpening.newTab.hint',
  sidebar: 'settings.linkOpening.sidebar.hint',
};

function approvalLabel(mode: string): string {
  const key = `new.approval.${mode}`;
  const label = ui(key);
  return label === key ? mode : label;
}

const ROLE_WORDS: Record<FontRole, string> = {
  text: 'settings.font.text',
  code: 'settings.font.code',
  terminal: 'settings.font.terminal',
};

const ROLE_HINTS: Record<FontRole, string> = {
  text: 'settings.font.text.hint',
  code: 'settings.font.code.hint',
  terminal: 'settings.font.terminal.hint',
};

const ROLE_SAMPLE: Record<FontRole, string> = {
  text: 'settings.font.text.sample',
  code: 'settings.font.code.sample',
  terminal: 'settings.font.terminal.sample',
};

interface ProcessChoice {
  detail: 'brief' | 'standard' | 'verbose';
  title: string;
  body: string;
  testId: string;
}

// 每张卡说的是「屏幕上会多出或少掉什么」，不是档位名。读者要能不看效果就选对。
const PROCESS_CHOICES: readonly ProcessChoice[] = [
  {
    detail: 'brief',
    title: 'settings.process.brief.title',
    body: 'settings.process.brief.body',
    testId: 'process-brief',
  },
  {
    detail: 'standard',
    title: 'settings.process.standard.title',
    body: 'settings.process.standard.body',
    testId: 'process-standard',
  },
  {
    detail: 'verbose',
    title: 'settings.process.verbose.title',
    body: 'settings.process.verbose.body',
    testId: 'process-verbose',
  },
];

const SECTION_LINKS = [
  { id: 'general', label: 'settings.section.general', glyph: '⚙', group: 'settings.nav.group.preferences' },
  { id: 'models', label: 'settings.section.provider', glyph: '◇', group: 'settings.nav.group.configuration' },
  { id: 'workbenches', label: 'settings.section.workbenches', glyph: '▦', group: 'settings.nav.group.configuration' },
  { id: 'skills', label: 'settings.section.skills', glyph: '⌘', group: 'settings.nav.group.configuration' },
  { id: 'mcp', label: 'settings.section.mcp', glyph: '⇄', group: 'settings.nav.group.configuration' },
  { id: 'plugins', label: 'settings.section.capabilities', glyph: '✦', group: 'settings.nav.group.extensions' },
  { id: 'market', label: 'settings.section.market', glyph: '▣', group: 'settings.nav.group.extensions' },
  { id: 'periphery', label: 'settings.section.periphery', glyph: '⇱', group: 'settings.nav.group.extensions' },
  { id: 'developer', label: 'settings.section.developer', glyph: '⌁', group: 'settings.nav.group.extensions' },
  { id: 'overview', label: 'settings.section.overview', glyph: '◉', group: 'settings.nav.group.runtime' },
  { id: 'usage', label: 'settings.section.usage', glyph: '∑', group: 'settings.nav.group.runtime' },
  { id: 'maintenance', label: 'settings.section.maintenance', glyph: '✚', group: 'settings.nav.group.runtime' },
] as const;

type SectionId = string;

export interface SettingsPageProps {
  /**
   * 工作台清单。传了就用传进来的；没传就在打开「工作台」时从 GET /api/workbenches 读一次，
   * 失败给消息和重试。两种来源都在页面上标明，读者分辨得出这是谁说的事实。
   */
  packs?: readonly WorkbenchInfo[];
  /**
   * 清单是从外面传进来的、而且读失败了时的原因。
   *
   * 与 packs 分开传，是因为「服务器没有包」和「包清单读不出来」必须是两句话：
   * 前者是服务器的事实，后者是网络的事实。只看 packs.length === 0 会把后者
   * 说成前者——一个把连接重置说成「这个服务器没有内置工作台」的页面，正是
   * workbenches store 的 loaded: false 存在的原因。
   */
  packsError?: string | null;
  /** 外面那份清单的重试入口；不传就画成一个没有按钮的错误。 */
  onRetryPacks?(): void;
  /** 打开现有的快捷键速查弹窗；不传就不画这个入口，避免假按钮。 */
  onOpenShortcuts?(): void;
  /** 服务端允许的审批模式；只用于新会话默认值的下拉，不做运行时放宽。 */
  approvals?: readonly string[];
  /** 服务端默认审批模式；只作为下拉里的提示。 */
  defaultApprove?: string;
  /** 新开一个创造模式会话，让 agent 从插件上游项目页检查并更新插件。 */
  onUpdatePlugin?(plugin: PluginInfo): Promise<string | null>;
  onBack?(): void;
}

interface CatalogState {
  packs: WorkbenchInfo[];
  loading: boolean;
  error: string | null;
}

interface ReportState {
  report: CapabilityReport | null;
  loading: boolean;
  error: string | null;
}

interface ProvidersState {
  report: ProviderReport | null;
  loading: boolean;
  error: string | null;
}

interface HealthState {
  health: Health | null;
  loading: boolean;
  error: string | null;
}

function messageOf(error: unknown, fallback: string): string {
  return error instanceof Error && error.message !== '' ? error.message : fallback;
}

/** 一个地址里的 ?token= 只读一次：与 App.tsx 结束时同样处理，读不到就是 ''。 */
function readToken(): string {
  try {
    return captureToken();
  } catch {
    return '';
  }
}

export function SettingsPage({
  packs,
  packsError,
  onRetryPacks,
  onOpenShortcuts,
  approvals = [],
  defaultApprove = '',
  onUpdatePlugin,
  onBack,
}: SettingsPageProps) {
  // 与 main.tsx 启动时用的是同一个 store：两个实例会在系统亮暗变化时互相覆盖。
  const theme = themeStore();
  const state = useSyncExternalStore(theme.subscribe, theme.get, theme.get);
  const locale = useLocale();

  const preferences = preferencesStore();
  const prefs = useSyncExternalStore(preferences.subscribe, preferences.getSnapshot, preferences.getSnapshot);

  // 没有传 packs 时自己去取的那一份。它只活在这个组件里：设置页关掉就没了，
  // 下一次打开重新读一遍——清单来自进程配置，不缓存反而最少说谎。
  const [catalog, setCatalog] = useState<CatalogState>(() => ({ packs: [], loading: false, error: null }));
  const [catalogSeq, setCatalogSeq] = useState(0);

  const [report, setReport] = useState<ReportState>({ report: null, loading: true, error: null });
  const [reportSeq, setReportSeq] = useState(0);
  const [providers, setProviders] = useState<ProvidersState>({ report: null, loading: true, error: null });
  const [providersSeq, setProvidersSeq] = useState(0);

  // 版本没有「重试」按钮：它只影响通用页「关于」里的一行字，读不到就写「读不到」，
  // 所以这里没有序号——加一个永远不会被调的 setState 只是噪音。
  const [health, setHealth] = useState<HealthState>({ health: null, loading: true, error: null });

  const pluginSections = usePluginContributions('settings.section');
  const coreLinks = SECTION_LINKS.filter((link) => link.group !== 'settings.nav.group.runtime');
  const runtimeLinks = SECTION_LINKS.filter((link) => link.group === 'settings.nav.group.runtime');
  const navLinks = [
    ...coreLinks,
    ...pluginSections.map((section) => ({
      id: pluginSectionKey(section.plugin, section.id),
      label: section.title || section.label,
      glyph: typeof section.icon === 'string' && section.icon !== '' ? section.icon : '◆',
      group: section.group || 'settings.nav.group.extensions',
    })),
    ...runtimeLinks,
  ];
  const navLinkKey = navLinks.map((link) => link.id).join('|');

  const readHashSection = (): string => {
    const raw = window.location.hash;
    const query = raw.includes('?') ? raw.slice(raw.indexOf('?') + 1) : '';
    const section = new URLSearchParams(query).get('section');
    return section !== null && section !== '' ? section : 'general';
  };
  const [activeSection, setActiveSection] = useState<SectionId>(() => readHashSection());
  const [notifyNotice, setNotifyNotice] = useState<string | null>(null);
  useEffect(() => {
    const requested = readHashSection();
    if (requested !== '' && navLinks.some((link) => link.id === requested)) {
      setActiveSection(requested);
    }
    const onHash = (): void => {
      const next = readHashSection();
      if (next !== '' && navLinks.some((link) => link.id === next)) setActiveSection(next);
    };
    window.addEventListener('hashchange', onHash);
    return () => {
      window.removeEventListener('hashchange', onHash);
    };
  }, [navLinkKey]);

  // 一个客户端给两种读（工作台、能力）用，整个页面生命周期只建一次——token 来自地址栏，
  // 这个页面里它不会变，所以不需要「重建」。过期应答由各处的 live 标志与序号拦掉：
  // 连点两次「重试」时，先发后到的那一份不能盖掉后发的。
  const client = useRef<AgentClient | null>(null);
  const clientFor = (): AgentClient => {
    client.current ??= new AgentClient({ token: readToken() });
    return client.current;
  };

  useEffect(() => {
    if (packs !== undefined || activeSection !== 'workbenches') return;
    let live = true;
    setCatalog((current) => ({ ...current, loading: true, error: null }));
    clientFor()
      .workbenches()
      .then(
        (answer) => {
          if (!live) return;
          const list = Array.isArray(answer.workbenches) ? answer.workbenches : [];
          setCatalog({ packs: list, loading: false, error: null });
        },
        (error: unknown) => {
          if (!live) return;
          setCatalog({ packs: [], loading: false, error: messageOf(error, ui("dyn.901c899fb5")) });
        },
      );
    return () => {
      live = false;
    };
    // packs 只是「传没传」这一个开关，内容变了不需要重读；activeSection 决定什么时候开始读。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [packs === undefined, catalogSeq, activeSection]);

  useEffect(() => {
    if (activeSection !== 'overview') {
      return;
    }
    let live = true;
    setReport((current) => ({ ...current, loading: true, error: null }));
    clientFor()
      .capabilities()
      .then(
        (value) => {
          if (!live) return;
          setReport({ report: value, loading: false, error: null });
        },
        (error: unknown) => {
          if (!live) return;
          // 失败时保留上一次的报告：报告不会中途变，丢掉它只会让读者看不见已经读到的东西。
          setReport((current) => ({ ...current, loading: false, error: messageOf(error, ui("dyn.21f7e17dc9")) }));
        },
      );
    return () => {
      live = false;
    };
  }, [activeSection, reportSeq]);

  useEffect(() => {
    let live = true;
    setHealth((current) => ({ ...current, loading: true, error: null }));
    fetchHealth(clientFor().baseUrl, readToken()).then(
      (health) => {
        if (!live) return;
        setHealth({ health, loading: false, error: null });
      },
      (error: unknown) => {
        if (!live) return;
        setHealth((current) => ({ ...current, loading: false, error: messageOf(error, ui("dyn.970f1be67f")) }));
      },
    );
    return () => {
      live = false;
    };
  }, []);

  const navRef = useRef<HTMLElement | null>(null);
  const dialogRef = useRef<HTMLElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);

  const close = (): void => {
    onBack?.();
  };

  // 打开设置中心时焦点落在当前分类上，和 Morrow 的 SettingsModal 一样：
  // 键盘读者不会先穿过遮罩后的页面。只在挂载时做一次，切 tab 由点击/键盘自己管；
  // 卸载时把焦点还给打开它的那个按钮，否则关闭后焦点会落到 body。
  useEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    navRef.current?.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')?.focus();
    return () => {
      previous?.focus();
    };
  }, []);

  // 切分类回到顶部，避免从高的「通用」切到矮的「工作台」时继承上一个滚动位置。
  useEffect(() => {
    if (panelRef.current !== null) panelRef.current.scrollTop = 0;
  }, [activeSection]);

  // 线路是进程级快照，但只在第一次打开「模型与线路」时读：默认页不必为一个没看的面板
  // 发请求。每次重新进入都重读，因为设置页关掉再打开可能已经重启过进程。
  useEffect(() => {
    if (activeSection !== 'models') return;
    let live = true;
    setProviders((current) => ({ ...current, loading: true, error: null }));
    clientFor()
      .providers()
      .then(
        (value) => {
          if (!live) return;
          setProviders({ report: value, loading: false, error: null });
        },
        (error: unknown) => {
          if (!live) return;
          setProviders((current) => ({
            report: current.report,
            loading: false,
            error: messageOf(error, ui('settings.provider.error')),
          }));
        },
      );
    return () => {
      live = false;
    };
    // clientFor 是稳定引用；把它列进依赖只会让 lint 满意，不会让请求更正确。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeSection, providersSeq]);

  // Esc 关闭是 dialog 的基本约定；点击遮罩也关闭，两个入口都走同一个 onBack。
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      onBack?.();
    };
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [onBack]);

  // 把 Tab 圈在 dialog 内。未选中的 section 带 hidden，先被 closest('[hidden]') 排除；
  // 未选中的 tab 自己 tabIndex=-1，也不会混进列表。
  const onDialogKeyDown = (event: ReactKeyboardEvent<HTMLElement>): void => {
    if (event.key !== 'Tab') return;
    const dialog = dialogRef.current;
    if (dialog === null) return;
    const focusables = Array.from(
      dialog.querySelectorAll<HTMLElement>(
        'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    ).filter((element) => element.tabIndex >= 0 && element.closest('[hidden]') === null);
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (first === undefined || last === undefined) return;
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  const onNavKeyDown = (event: ReactKeyboardEvent<HTMLElement>): void => {
    const index = navLinks.findIndex((link) => link.id === activeSection);
    let nextIndex: number | null = null;
    if (event.key === 'ArrowDown' || event.key === 'ArrowRight') {
      nextIndex = (index + 1) % navLinks.length;
    } else if (event.key === 'ArrowUp' || event.key === 'ArrowLeft') {
      nextIndex = (index - 1 + navLinks.length) % navLinks.length;
    } else if (event.key === 'Home') {
      nextIndex = 0;
    } else if (event.key === 'End') {
      nextIndex = navLinks.length - 1;
    }
    if (nextIndex === null) return;
    event.preventDefault();
    const next = navLinks[nextIndex];
    if (next === undefined) return;
    setActiveSection(next.id);
    navRef.current?.querySelector<HTMLButtonElement>(`#settings-tab-${next.id}`)?.focus();
  };

  const shownPacks = packs ?? catalog.packs;
  const visiblePacks = visibleWorkbenches(shownPacks);
  const hiddenBuiltins = shownPacks
    .filter((pack) => pack.builtin && !isPrimaryWorkbench(pack))
    .map((pack) => pack.slug);
  const shownPacksLoading = packs === undefined && catalog.loading;
  const shownPacksError = packs === undefined ? catalog.error : packsError ?? null;
  const retryShownPacks = (): void => {
    if (packs !== undefined) onRetryPacks?.();
    else setCatalogSeq((n) => n + 1);
  };

  const notificationStatus: NotificationPermissionView = notificationPermission();
  const toggleNotify = async (kind: 'complete' | 'approval', next: boolean): Promise<void> => {
    if (!next) {
      preferences.setNotify(kind, false);
      setNotifyNotice(null);
      return;
    }
    const permission = await requestNotificationPermission();
    if (permission !== 'granted') {
      setNotifyNotice(
        permission === 'unsupported'
          ? ui('settings.notify.unsupported')
          : ui('settings.notify.denied'),
      );
      return;
    }
    preferences.setNotify(kind, true);
    setNotifyNotice(null);
  };

  const newDefaults = prefs.newSession;

  return (
    <div
      className="settings-layer"
      data-testid="settings-page"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) close();
      }}
    >
      <section
        className="settings-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-dialog-title"
        ref={dialogRef}
        tabIndex={-1}
        onKeyDown={onDialogKeyDown}
      >
        <header className="settings-dialog-head">
          <div className="settings-dialog-title">
            <span className="settings-dialog-eyebrow" aria-hidden="true">H-Agent</span>
            <h1 id="settings-dialog-title">{ui('ui.7debf9cb03')}</h1>
          </div>
          <div className="settings-dialog-head-actions">
            <span className="settings-dialog-status">
              <span className="settings-dialog-status-dot" aria-hidden="true" />
              {ui('settings.modal.autosave')}
            </span>
            <button
              type="button"
              className="settings-dialog-close"
              aria-label={ui('close')}
              data-testid="settings-close"
              onClick={close}
            >
              <span aria-hidden="true">✕</span>
            </button>
          </div>
        </header>

        <div className="settings-dialog-body">
          <nav
            className="settings-nav"
            aria-label={ui('ui.a8c7ae4f8e')}
            aria-orientation="vertical"
            data-testid="settings-nav"
            role="tablist"
            ref={navRef}
            onKeyDown={onNavKeyDown}
          >
            {navLinks.map((link, index) => {
              const previous = navLinks[index - 1];
              const startsGroup = previous === undefined || previous.group !== link.group;
              return (
                <Fragment key={link.id}>
                  {startsGroup ? (
                    <div className="settings-nav-group" role="presentation">
                      {ui(link.group)}
                    </div>
                  ) : null}
                  <button
                    id={`settings-tab-${link.id}`}
                    type="button"
                    role="tab"
                    aria-selected={activeSection === link.id}
                    aria-controls={`settings-${link.id}`}
                    tabIndex={activeSection === link.id ? 0 : -1}
                    className="settings-nav-link"
                    data-testid={`settings-nav-${link.id}`}
                    data-section={link.id}
                    onClick={() => {
                      setActiveSection(link.id);
                    }}
                  >
                    <span className="settings-nav-glyph" aria-hidden="true">{link.glyph}</span>
                    <span className="settings-nav-label">{ui(link.label)}</span>
                    <span className="settings-nav-index" aria-hidden="true">
                      {String(index + 1).padStart(2, '0')}
                    </span>
                  </button>
                </Fragment>
              );
            })}
            <div className="settings-nav-foot" aria-hidden="true">
              <span className={`settings-nav-foot-dot is-${state.preference}`} />
              <span>{ui(THEME_WORDS[state.preference])}</span>
            </div>
          </nav>

          <div className="settings-panel" ref={panelRef}>
            <SectionShell
              id="general"
              index={1}
              title={ui('settings.section.general')}
              lead={ui('settings.general.lead')}
              active={activeSection === 'general'}
            >
              <section className="settings-general-block" aria-labelledby="settings-general-appearance-title">
                <div className="settings-general-head">
                  <h3 id="settings-general-appearance-title">{ui('settings.general.appearance')}</h3>
                  <p>{ui('settings.general.appearanceHint')}</p>
                </div>

                <div className="settings-row settings-row-theme">
                  <span className="settings-label" id="settings-theme-label">{ui('ui.e848ddd482')}</span>
                  <div className="settings-choices settings-choices-theme" role="radiogroup" aria-labelledby="settings-theme-label">
                    {THEME_PREFERENCES.map((preference) => (
                      <button
                        key={preference}
                        type="button"
                        role="radio"
                        aria-checked={state.preference === preference}
                        className="button button-ghost settings-choice"
                        data-testid={`theme-${preference}`}
                        onClick={() => {
                          theme.setPreference(preference);
                        }}
                      >
                        {ui(THEME_WORDS[preference])}
                      </button>
                    ))}
                  </div>
                </div>
                <p className="settings-note settings-theme-note" data-testid="theme-hint">
                  {ui(THEME_TEXT[state.preference])}
                </p>

                <div className="settings-row">
                  <span className="settings-label" id="settings-motion-label">{ui('settings.motion')}</span>
                  <div className="settings-choices" role="radiogroup" aria-labelledby="settings-motion-label">
                    {MOTION_PREFERENCES.map((motion) => (
                      <button
                        key={motion}
                        type="button"
                        role="radio"
                        aria-checked={state.motion === motion}
                        className="button button-ghost settings-choice"
                        data-testid={`motion-${motion}`}
                        onClick={() => {
                          theme.setMotion(motion);
                        }}
                      >
                        {ui(MOTION_WORDS[motion])}
                      </button>
                    ))}
                  </div>
                </div>
                <p className="settings-note" data-testid="motion-hint">{ui(MOTION_TEXT[state.motion])}</p>

                <div className="settings-row">
                  <span className="settings-label" id="settings-language-label">
                    {ui('settings.language')}
                  </span>
                  <div className="settings-choices" role="radiogroup" aria-labelledby="settings-language-label">
                    <button
                      type="button"
                      role="radio"
                      aria-checked={locale === 'zh'}
                      className="button button-ghost settings-choice"
                      data-testid="locale-zh"
                      onClick={() => {
                        setLocale('zh');
                      }}
                    >
                      {ui('settings.language.zh')}
                    </button>
                    <button
                      type="button"
                      role="radio"
                      aria-checked={locale === 'en'}
                      className="button button-ghost settings-choice"
                      data-testid="locale-en"
                      onClick={() => {
                        setLocale('en');
                      }}
                    >
                      {ui('settings.language.en')}
                    </button>
                  </div>
                </div>
              </section>

              <section className="settings-general-block" aria-labelledby="settings-general-font-title">
                <div className="settings-general-head">
                  <h3 id="settings-general-font-title">{ui('settings.font.group')}</h3>
                  <p>{ui('settings.font.groupHint')}</p>
                </div>

                <div data-testid="settings-font-sizes">
                  {FONT_ROLES.map((role) => (
                    <FontSizeRow
                      key={role}
                      role={role}
                      label={ui(ROLE_WORDS[role])}
                      hint={ui(ROLE_HINTS[role])}
                      sample={ui(ROLE_SAMPLE[role])}
                      value={state.fontSizes[role]}
                      defaultValue={DEFAULT_FONT_SIZES[role]}
                      onChange={(px) => {
                        theme.setFontSize(role, px);
                      }}
                      onReset={() => {
                        theme.setFontSize(role, DEFAULT_FONT_SIZES[role]);
                      }}
                    />
                  ))}
                </div>

                <p className="settings-note" role="note" data-testid="settings-font-coverage">{ui('ui.99b77f39be')}<code className="settings-pack-code">--h-agent-font-size-*</code>{ui('ui.5141ce6edb')}{' '}
                  <code className="settings-pack-code">web/src/styles/base/typography.css</code>{ui('ui.15611b7e19')}</p>
              </section>

              <section className="settings-general-block" aria-labelledby="settings-general-conversation-title">
                <div className="settings-general-head">
                  <h3 id="settings-general-conversation-title">{ui('settings.general.conversation')}</h3>
                  <p>{ui('settings.general.conversationHint')}</p>
                </div>
                <div className="settings-cards" role="radiogroup" aria-labelledby="settings-general-conversation-title">
                  {PROCESS_CHOICES.map((choice) => (
                    <ChoiceCard
                      key={choice.detail}
                      title={ui(choice.title)}
                      body={ui(choice.body)}
                      checked={prefs.process === choice.detail}
                      testId={choice.testId}
                      badge={
                        choice.detail === 'standard' ? <span className="settings-badge">{ui('ui.c8d09cf955')}</span> : undefined
                      }
                      onChoose={() => {
                        preferences.setProcess(choice.detail);
                      }}
                    />
                  ))}
                </div>

                <div className="settings-row settings-row-wrap">
                  <span className="settings-label" id="settings-busy-enter-label">{ui('settings.busyEnter')}</span>
                  <div className="settings-choices" role="radiogroup" aria-labelledby="settings-busy-enter-label">
                    {BUSY_ENTER_MODES.map((mode) => (
                      <button
                        key={mode}
                        type="button"
                        role="radio"
                        aria-checked={prefs.busyEnter === mode}
                        className="button button-ghost settings-choice"
                        data-testid={`busy-enter-${mode}`}
                        onClick={() => {
                          preferences.setBusyEnter(mode);
                        }}
                      >
                        {ui(BUSY_ENTER_WORDS[mode])}
                      </button>
                    ))}
                  </div>
                </div>
                <p className="settings-note">{ui(`settings.busyEnter.${prefs.busyEnter}.hint`)}</p>

                <div className="settings-row settings-row-wrap">
                  <span className="settings-label" id="settings-link-opening-label">{ui('settings.linkOpening')}</span>
                  <div className="settings-choices" role="radiogroup" aria-labelledby="settings-link-opening-label">
                    {LINK_OPENINGS.map((mode) => (
                      <button
                        key={mode}
                        type="button"
                        role="radio"
                        aria-checked={prefs.linkOpening === mode}
                        className="button button-ghost settings-choice"
                        data-testid={`link-opening-${mode}`}
                        onClick={() => {
                          preferences.setLinkOpening(mode);
                        }}
                      >
                        {ui(LINK_OPENING_WORDS[mode])}
                      </button>
                    ))}
                  </div>
                </div>
                <p className="settings-note">{ui(LINK_OPENING_HINTS[prefs.linkOpening])}</p>
              </section>

              <section className="settings-general-block" aria-labelledby="settings-general-attention-title">
                <div className="settings-general-head">
                  <h3 id="settings-general-attention-title">{ui('settings.general.attention')}</h3>
                </div>

                <div className="settings-check-row">
                  <label className="settings-check">
                    <input
                      type="checkbox"
                      data-testid="notify-complete"
                      checked={prefs.notifyOnComplete}
                      disabled={notificationStatus === 'unsupported'}
                      onChange={(event) => {
                        void toggleNotify('complete', event.currentTarget.checked);
                      }}
                    />
                    <span>
                      <strong>{ui('settings.notify.complete')}</strong>
                      <small>{ui('settings.notify.complete.hint')}</small>
                    </span>
                  </label>
                  <label className="settings-check">
                    <input
                      type="checkbox"
                      data-testid="notify-approval"
                      checked={prefs.notifyOnApproval}
                      disabled={notificationStatus === 'unsupported'}
                      onChange={(event) => {
                        void toggleNotify('approval', event.currentTarget.checked);
                      }}
                    />
                    <span>
                      <strong>{ui('settings.notify.approval')}</strong>
                      <small>{ui('settings.notify.approval.hint')}</small>
                    </span>
                  </label>
                </div>
                <p className="settings-note" role="status" data-testid="notify-status">
                  {notifyNotice
                    ?? (notificationStatus === 'unsupported'
                      ? ui('settings.notify.unsupported')
                      : notificationStatus === 'denied'
                        ? ui('settings.notify.denied')
                        : notificationStatus === 'granted'
                          ? ui('settings.notify.granted')
                          : ui('settings.notify.notRequested'))}
                </p>

                <div className="settings-row settings-row-actions">
                  <span className="settings-row-copy">
                    <span className="settings-label" id="settings-shortcuts-label">{ui('settings.shortcuts')}</span>
                    <span className="settings-note">{ui('settings.shortcuts.hint')}</span>
                  </span>
                  {onOpenShortcuts === undefined ? (
                    <span className="muted">{ui('settings.shortcuts.unavailable')}</span>
                  ) : (
                    <button
                      type="button"
                      className="button"
                      data-testid="settings-open-shortcuts"
                      aria-describedby="settings-shortcuts-label"
                      onClick={onOpenShortcuts}
                    >
                      {ui('settings.shortcuts.open')}
                    </button>
                  )}
                </div>
              </section>

              <section className="settings-general-block" aria-labelledby="settings-general-new-session-title">
                <div className="settings-general-head">
                  <h3 id="settings-general-new-session-title">{ui('settings.general.newSession')}</h3>
                  <p>{ui('settings.general.newSessionHint')}</p>
                </div>

                <div className="settings-form-grid settings-form-grid-single">
                  <label className="settings-field">
                    <span className="settings-label">{ui('settings.newSession.approve')}</span>
                    <select
                      id="settings-default-approve"
                      className="settings-select"
                      data-testid="default-approve"
                      value={newDefaults.approve}
                      disabled={approvals.length === 0}
                      onChange={(event) => {
                        preferences.setNewSession({ approve: event.currentTarget.value });
                      }}
                    >
                      <option value="">
                        {defaultApprove === ''
                          ? ui('settings.newSession.followServer')
                          : ui('settings.newSession.followServerNamed', { name: approvalLabel(defaultApprove) })}
                      </option>
                      {newDefaults.approve !== '' && !approvals.includes(newDefaults.approve) && (
                        <option value={newDefaults.approve}>
                          {approvalLabel(newDefaults.approve)} · {ui('settings.newSession.missing')}
                        </option>
                      )}
                      {approvals.map((mode) => (
                        <option key={mode} value={mode}>{approvalLabel(mode)}</option>
                      ))}
                    </select>
                    <small className="settings-field-hint">
                      {approvals.length === 0
                        ? ui('settings.newSession.approveUnavailable')
                        : ui('settings.newSession.approveHint')}
                    </small>
                  </label>
                </div>

                <label className="settings-check settings-check-wide">
                  <input
                    type="checkbox"
                    data-testid="remember-workspace"
                    checked={newDefaults.rememberWorkspace}
                    onChange={(event) => {
                      preferences.setNewSession({ rememberWorkspace: event.currentTarget.checked });
                    }}
                  />
                  <span>
                    <strong>{ui('settings.newSession.rememberWorkspace')}</strong>
                    <small>{ui('settings.newSession.rememberWorkspace.hint')}</small>
                  </span>
                </label>
                {newDefaults.rememberWorkspace && newDefaults.lastWorkspace !== '' && (
                  <p className="settings-note mono" data-testid="last-workspace">
                    {ui('settings.newSession.lastWorkspace')}{newDefaults.lastWorkspace}
                  </p>
                )}
                <p className="settings-note">{ui('settings.newSession.presetHint')}</p>
              </section>

              <section className="settings-general-block" aria-labelledby="settings-general-runtime-title">
                <div className="settings-general-head">
                  <h3 id="settings-general-runtime-title">{ui('settings.general.runtime')}</h3>
                </div>
                <div className="settings-readonly settings-sandbox" data-testid="settings-sandbox-readonly">
                  <p className="settings-callout" role="note">{ui('ui.6363b31351')}</p>
                  <dl className="settings-kv">
                    <dt>
                      <code className="settings-pack-code">--sandbox</code>
                    </dt>
                    <dd>{ui('ui.8f90f8cc95')}</dd>
                    <dt>
                      <code className="settings-pack-code">--approve</code>
                    </dt>
                    <dd>{ui('ui.7984203bd3')}</dd>
                  </dl>
                </div>
              </section>

              <section className="settings-general-block" aria-labelledby="settings-general-about-title">
                <div className="settings-general-head">
                  <h3 id="settings-general-about-title">{ui('ui.bed172efc9')}</h3>
                  <p>{ui('ui.cd45a3c06b')}</p>
                </div>
                <dl className="settings-kv">
                  <dt>{ui('ui.989d1affa0')}</dt>
                  <dd>
                    {health.loading ? (
                      <span data-testid="settings-version-loading">{ui('ui.f950213ab7')}</span>
                    ) : health.health !== null && health.health.version !== '' ? (
                      <span data-testid="settings-version">{health.health.version}</span>
                    ) : (
                      <span data-testid="settings-version">
                        —{' '}
                        <span className="muted" data-testid="settings-version-why">{ui('ui.c186ac8a42')}{health.error ?? ui("dyn.fdaf628848")}）
                        </span>
                      </span>
                    )}
                  </dd>
                  <dt>{ui('ui.3c4065adbc')}</dt>
                  <dd>{ui('ui.9b1e7e0c89')}</dd>
                  <dt>{ui('ui.cf330d7daf')}</dt>
                  <dd>{ui('ui.188d21fd15')}<code className="settings-pack-code">sessions/&lt;id&gt;.jsonl</code>{ui('ui.c4da9df3b4')}</dd>
                </dl>
              </section>
            </SectionShell>

            <SectionShell
              id="models"
              index={2}
              title={ui('settings.section.provider')}
              lead={ui('settings.provider.lead')}
              active={activeSection === 'models'}
            >
              <ProviderSection
                report={providers.report}
                loading={providers.loading}
                error={providers.error}
                writer={clientFor()}
                catalog={(provider, account) =>
                  clientFor().providerCatalog(provider, account)
                }
                catalogDraft={(request) =>
                  clientFor().providerCatalogDraft(request)
                }
                onRetry={() => {
                  setProvidersSeq((value) => value + 1);
                }}
              />
            </SectionShell>

            <SectionShell
              id="workbenches"
              index={3}
              title={ui('settings.section.workbenches')}
              lead={ui('settings.workbenches.lead')}
              active={activeSection === 'workbenches'}
            >
              <p className="settings-callout" data-testid="settings-packs-not-a-switch">{ui('ui.25f5de6108')}</p>
              {packs !== undefined ? (
                // 外面传了清单：读的就是那一份，并明说是谁给的——读者要能分辨这是谁说的事实。
                // 空清单 + 有原因 = 读不出来，不是「一个都没有」；这两种必须分开画。
                packs.length === 0 && packsError ? (
                  <div className="settings-readonly" role="alert" data-testid="settings-packs-error">
                    <p className="settings-note">{ui('ui.5710634c20')}{packsError}</p>
                    {onRetryPacks === undefined ? null : (
                      <div>
                        <button
                          type="button"
                          className="button"
                          data-testid="settings-packs-retry"
                          onClick={onRetryPacks}
                        >{ui('ui.e2d53a6d3a')}</button>
                      </div>
                    )}
                  </div>
                ) : (
                  <PacksList
                    packs={visiblePacks}
                    hidden={hiddenBuiltins}
                    source={ui("dyn.90d98b6a10", { v1: String(packs.length) })}
                  />
                )
              ) : catalog.loading && catalog.packs.length === 0 ? (
                <p className="settings-note" data-testid="settings-packs-loading">{ui('ui.f950213ab7')}</p>
              ) : catalog.error !== null ? (
                <div className="settings-readonly" role="alert" data-testid="settings-packs-error">
                  <p className="settings-note">{ui('ui.5710634c20')}{catalog.error}</p>
                  <div>
                    <button
                      type="button"
                      className="button"
                      data-testid="settings-packs-retry"
                      onClick={() => {
                        setCatalogSeq((n) => n + 1);
                      }}
                    >{ui('ui.e2d53a6d3a')}</button>
                  </div>
                </div>
              ) : (
                <PacksList packs={visiblePacks} source={ui('ui.67a3a784ab')} />
              )}

              <section
                className="settings-general-block"
                data-testid="settings-presets-section"
                aria-labelledby="settings-presets-title"
              >
                <div className="settings-general-head">
                  <h3 id="settings-presets-title">{ui('settings.section.presets')}</h3>
                  <p>{ui('settings.presets.lead')}</p>
                </div>
                <AgentPresetsSection
                  packs={visiblePacks}
                  loading={shownPacksLoading}
                  error={shownPacksError}
                  onRetry={retryShownPacks}
                />
              </section>

              <section
                className="settings-general-block"
                data-testid="settings-agent-definitions-section"
                aria-labelledby="settings-agent-definitions-title"
              >
                <div className="settings-general-head">
                  <h3 id="settings-agent-definitions-title">智能体定义</h3>
                  <p>
                    在这里新建、克隆、编辑或删除一个完整的 Agent：提示词、工具范围、
                    技能、专家、MCP 与模型覆盖都写进同一份 WORKBENCH.md。
                  </p>
                </div>
                <AgentDefinitionsSection
                  packs={visiblePacks}
                  loading={shownPacksLoading}
                  error={shownPacksError}
                  onRetry={retryShownPacks}
                  onChanged={retryShownPacks}
                />
              </section>
            </SectionShell>

            <SectionShell
              id="skills"
              index={4}
              title={ui('settings.section.skills')}
              lead={ui('settings.skills.lead')}
              active={activeSection === 'skills'}
            >
              <CapabilityAdmin
                only="skills"
                client={clientFor()}
                onOpenSection={(section) => setActiveSection(section)}
                onChanged={() => {
                  setReportSeq((n) => n + 1);
                }}
              />
            </SectionShell>

            <SectionShell
              id="mcp"
              index={5}
              title={ui('settings.section.mcp')}
              lead={ui('settings.mcp.lead')}
              active={activeSection === 'mcp'}
            >
              <CapabilityAdmin
                only="mcp"
                client={clientFor()}
                onOpenSection={(section) => setActiveSection(section)}
                onChanged={() => {
                  setReportSeq((n) => n + 1);
                }}
              />
            </SectionShell>

            <SectionShell
              id="plugins"
              index={6}
              title={ui('settings.section.capabilities')}
              lead={ui('settings.capabilities.lead')}
              active={activeSection === 'plugins'}
            >
              <PluginCatalogSection
                refreshKey={catalogSeq}
                {...(onUpdatePlugin === undefined ? {} : { onUpdatePlugin })}
              />
            </SectionShell>

            <SectionShell
              id="market"
              index={7}
              title={ui('settings.section.market')}
              lead={ui('settings.market.lead')}
              active={activeSection === 'market'}
            >
              <MarketSection
                embedded
                showNav={false}
                client={clientFor()}
                onChanged={() => {
                  setReportSeq((n) => n + 1);
                  setCatalogSeq((n) => n + 1);
                }}
              />
            </SectionShell>

            <SectionShell
              id="periphery"
              index={8}
              title={ui('settings.section.periphery')}
              lead={ui('settings.periphery.lead')}
              active={activeSection === 'periphery'}
            >
              <PeripherySection />
            </SectionShell>

            <SectionShell
              id="developer"
              index={9}
              title={ui('settings.section.developer')}
              lead={ui('settings.developer.lead')}
              active={activeSection === 'developer'}
            >
              <DeveloperSection onOpenSection={(section) => setActiveSection(section)} />
            </SectionShell>

            <SectionShell
              id="overview"
              index={coreLinks.length + pluginSections.length + 1}
              title={ui('settings.section.overview')}
              lead={ui('settings.overview.lead')}
              active={activeSection === 'overview'}
            >
              <CapabilityLists
                report={report.report}
                loading={report.loading}
                error={report.error}
                onRetry={() => {
                  setReportSeq((n) => n + 1);
                }}
              />
            </SectionShell>

            <SectionShell
              id="usage"
              index={coreLinks.length + pluginSections.length + 2}
              title={ui('settings.section.usage')}
              lead={ui('settings.usage.lead')}
              active={activeSection === 'usage'}
            >
              <UsageOverviewSection client={clientFor()} />
            </SectionShell>

            <SectionShell
              id="maintenance"
              index={coreLinks.length + pluginSections.length + 3}
              title={ui('settings.section.maintenance')}
              lead={ui('settings.maintenance.lead')}
              active={activeSection === 'maintenance'}
            >
              <DoctorSection client={clientFor()} />
              <IndexSection client={clientFor()} />
              <RuntimeSection />
            </SectionShell>
            {pluginSections.map((section, offset) => {
              const id = pluginSectionKey(section.plugin, section.id);
              return (
                <SectionShell
                  key={id}
                  id={id}
                  index={coreLinks.length + offset + 1}
                  title={section.title || section.label}
                  lead={section.lead}
                  active={activeSection === id}
                >
                  <PluginSlot
                    name="settings.section"
                    only={{ plugin: section.plugin, id: section.id }}
                  />
                </SectionShell>
              );
            })}
          </div>
        </div>

        <footer className="settings-dialog-foot">
          <p className="settings-foot-note">{ui('settings.modal.note')}</p>
          <button
            type="button"
            className="button settings-done"
            data-testid="settings-done"
            onClick={close}
          >{ui('settings.modal.done')}</button>
        </footer>
      </section>
    </div>
  );
}
