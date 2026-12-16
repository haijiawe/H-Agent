// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 标题栏（Wave 2）：44px 三段网格——左工作区、中会话标题、右模型与状态点。
// 结构取自 Morrow 的 features/shell.tsx TitleBar，去掉 window.morrow 窗口控制、
// 创作台入口与全部 store 读取；H 是浏览器/Tauri，窗口控制归宿主。
//
// Wave 2b：按「只搬 H 真有数据的」补齐三处 Morrow 结构——
// 工作区 chip 的文件夹图标（Morrow 的 WorkspaceChip 有，数据就是 workspace）、
// 无活动会话时的中列品牌字（Morrow 的 tb-center 是标题/品牌二选一，H 的
// activeSessionId 为 null 就对应那一支）、状态点的可读状态名（Morrow 的 StatusDot
// 带 role/aria-label；这里原来只有颜色与小字标题）。
// 没搬的：目标徽记（模型里没有 goal 投影）、浏览器/终端/画布/主题开关（预览里
// 没有对应行为，加了就是点了没反应）、窗口控制（归宿主）、临时对话徽记（模型里
// 没有 temporary 字段）、创作台入口（H 没有这个面板）。
import { useSyncExternalStore } from 'react';
import type { JSX, ReactNode } from 'react';
import { FolderIcon, MenuIcon } from '../shared/icons';
import type { MorrowShellModel } from '../shared/types';
import { t as ui } from '../../i18n';
import { themeStore } from '../../state/preferences/theme';

export interface MorrowTitlebarProps {
  model: MorrowShellModel;
  /** 点工作区名回到 H 原有路由。 */
  onLeave: () => void;
  /**
   * 窄屏会话抽屉。桌面左栏常驻时按钮由 CSS 隐藏；不传就完全不画，
   * 因为一个点了没反应的菜单键比没有更糟。
   */
  onOpenSidebar?: () => void;
  /** 抽屉是否打开；只用于 aria-expanded，不决定渲染。 */
  sidebarOpen?: boolean;
  /**
   * 右栏开关。Morrow 的标题栏有画布开关，H 的预览里右栏有四个视图
   * （画布 / 团队 / 交付 / 收起），所以这个按钮管的是「右栏要不要在」，
   * 不是「画布要不要在」。不传就不画——没有行为的按钮一个都不做。
   */
  onToggleCanvas?: () => void;
  /**
   * 右栏此刻是不是展开的。**不能从 model.canvas.open 推**：切到团队或交付时
   * 画布那个标志仍然是 true，而右栏画的是别的东西——按钮会显示成「已展开」，
   * 与屏幕上的内容不符。没传就按画布自己的 open 算。
   */
  rightOpen?: boolean;
  /** 标题栏中央的命令入口；不传就不画，避免一个点了没反应的搜索框。 */
  onOpenPalette?: () => void;
  /**
   * 标题栏最右侧的宿主按钮。窄屏下「面板」菜单曾经单独占一条 40px 的空工具条，
   * 只放一个键；塞进这里就少掉一整条横带。不传就不画。
   */
  extraRight?: ReactNode;
  /** 桌面左侧栏折叠开关；不传就不画。 */
  onToggleLeft?: () => void;
  leftCollapsed?: boolean;
  /** 标题栏主题切换按钮；只在生产壳里打开。 */
  showThemeToggle?: boolean;
}

/** 四个状态词与 SessionHeader 一致，只用颜色区分会漏掉色觉障碍读者。 */
const STATUS_KEY: Record<MorrowShellModel['status'], string> = {
  connecting: 'morrow.status.connecting',
  live: 'morrow.status.live',
  resync: 'morrow.status.resync',
  ended: 'morrow.status.ended',
};

export function MorrowTitlebar({
  model,
  onLeave,
  onOpenSidebar,
  sidebarOpen = false,
  onToggleCanvas,
  rightOpen,
  onOpenPalette,
  extraRight,
  onToggleLeft,
  leftCollapsed = false,
  showThemeToggle = false,
}: MorrowTitlebarProps): JSX.Element {
  const store = themeStore();
  const theme = useSyncExternalStore(store.subscribe, store.get, store.get);
  const darkNow = typeof document !== 'undefined' && document.documentElement.dataset.theme === 'dark';
  const themeLabel = darkNow ? '墨黑' : '纸白';
  const railOpen = rightOpen ?? (model.canvas !== null && model.canvas.open);
  const status = ui(STATUS_KEY[model.status]);
  const product = ui('app.title');
  return (
    <header className="titlebar tb-root">
      <div className="tb-left">
        <span className="tb-app-icon" aria-hidden="true"><i /><i /><i /><i /></span>
        {onToggleLeft === undefined ? null : (
          <button
            type="button"
            className="tb-sidebar-toggle"
            onClick={onToggleLeft}
            title={leftCollapsed ? '展开侧栏' : '收起侧栏'}
            aria-label={leftCollapsed ? '展开侧栏' : '收起侧栏'}
            aria-pressed={!leftCollapsed}
          >
            <MenuIcon size={16} />
          </button>
        )}
        {onOpenSidebar === undefined ? null : (
          <button
            type="button"
            className="tb-menu"
            onClick={onOpenSidebar}
            title={ui('morrow.titlebar.openSessions')}
            aria-label={ui('morrow.titlebar.openSessions')}
            aria-expanded={sidebarOpen}
            aria-controls="morrow-sidebar"
          >
            <MenuIcon size={16} />
          </button>
        )}
        <button
          type="button"
          className={['tb-workspace', model.workspace === '' ? 'is-empty' : '']
            .filter(Boolean)
            .join(' ')}
          onClick={onLeave}
          title={ui('morrow.preview.back')}
        >
          <span className="tb-workspace-icon" aria-hidden="true">
            <FolderIcon size={13} strokeWidth={1.5} />
            <span className="tb-ws-mark">{(model.workspace || 'A').slice(0, 1).toUpperCase()}</span>
          </span>
          <span className="tb-workspace-name mo-truncate">
            {model.workspace === '' ? ui('morrow.titlebar.noWorkspace') : model.workspace}
          </span>
        </button>
        {model.activeSessionId === null ? null : (
          <>
            <span className="tb-crumb-sep" aria-hidden="true">/</span>
            <span className="tb-session mo-truncate" title={model.title}>{model.title}</span>
          </>
        )}
      </div>
      <div className="tb-center">
        {onOpenPalette === undefined ? null : (
          <button
            type="button"
            className="tb-search"
            onClick={onOpenPalette}
            title={ui('morrow.sidebar.palette')}
            aria-label={ui('morrow.sidebar.paletteAria')}
          >
            <span className="tb-search-icon" aria-hidden="true">⌕</span>
            <span className="tb-search-label">{ui('morrow.sidebar.palette')}</span>
            <span className="tb-search-kbd mo-mono" aria-hidden="true">Ctrl K</span>
          </button>
        )}
        {/* Morrow 在这里二选一：有会话显示标题（双击重命名），没有则显示品牌字。
            H 的 activeSessionId 为 null 就是「没有活动会话」那一支；
            品牌字是静态文本，不是链接也不是按钮。 */}
        {model.activeSessionId === null ? (
          <span className="tb-brand" aria-label={product}>
            {product}
          </span>
        ) : (
          <span className="tb-title" title={model.title}>
            <span className="mo-truncate">{model.title}</span>
          </span>
        )}
      </div>
      <div className="tb-right">
        {/* 目标徽记：读的是日志里三行 goal/* 折出来的事实（GET /goal），
            没有目标就完全不画——空壳比没有更糟。轮次已经是「第几轮」，
            不是 continuations 计数（goal/created 已经花掉第 1 轮）。 */}
        {model.goal === null ? null : (
          <span
            className={['tb-goal', 'is-' + model.goal.status].join(' ')}
            title={model.goal.text}
            aria-label={model.goal.text}
          >
            <span className="tb-goal-round mo-mono">
              {ui('morrow.titlebar.goalRound', { v1: String(model.goal.round), v2: String(model.goal.maxRounds) })}
            </span>
            {model.goal.text === '' ? null : <span className="tb-goal-text mo-truncate">{model.goal.text}</span>}
          </span>
        )}
        <span className="tb-status" role="status" aria-label={ui('morrow.titlebar.status', { v1: status })} title={ui('morrow.titlebar.status', { v1: status })}>
          <span className={'mo-status-dot is-' + model.status} aria-hidden="true" />
          {status}
        </span>
        <span className="tb-sep" aria-hidden="true" />
        <span className="tb-product" title={model.composer.model} aria-label={product}>{product}</span>
        {showThemeToggle ? (
          <button
            type="button"
            className="tb-theme-toggle"
            onClick={() => store.setPreference(darkNow ? 'light' : 'dark')}
            title="切换纸白 / 墨黑"
            aria-label="切换纸白 / 墨黑"
          >
            <span className={'tb-theme-dot' + (theme.preference === 'dark' ? ' is-dark' : '')} aria-hidden="true" />
            <span>{themeLabel}</span>
          </button>
        ) : null}
        {onToggleCanvas === undefined ? null : (
          <button
            type="button"
            className="tb-canvas-toggle"
            aria-pressed={railOpen}
            onClick={onToggleCanvas}
            title={ui('morrow.titlebar.toggleRail')}
          >
            {ui('morrow.titlebar.rightRail')}
          </button>
        )}
        {extraRight}
        <span className="tb-avatar" title="我" aria-label="我">我</span>
      </div>
    </header>
  );
}
