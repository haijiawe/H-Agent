// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// Morrow 壳的第一层：三栏网格 + 44px 标题栏 + 左栏 + 中列 + 右画布轨道。
// 结构取自 Morrow 的 features/shell.tsx 与 styles.css，但去掉了 Electron、
// window.morrow、Zustand 与全部 store 读取：组件只收 props，数据只从
// MorrowShellModel 来（docs/18 §6 的三条规则）。
//
// 中列、输入区与画布内容分别由 MorrowConversation / MorrowComposer /
// MorrowCanvas 承担；本文件只决定布局，不读 H store。
import { useEffect, useMemo, useRef, useState } from 'react';
import type { JSX } from 'react';
import { MorrowBoards } from '../work/MorrowBoards';
import { MorrowCanvas } from '../workspace/MorrowCanvas';
import { MorrowConnectors } from '../work/MorrowConnectors';
import { MorrowMemory } from '../memory/MorrowMemory';
import { MorrowProjects } from '../workspace/MorrowProjects';
import { MorrowGit } from '../workspace/MorrowGit';
import { MorrowSearch } from '../workspace/MorrowSearch';
import { MorrowSkills } from '../work/MorrowSkills';
import { MorrowGoal } from '../work/MorrowGoal';
import { MorrowCheckpoints } from '../workspace/MorrowCheckpoints';
import { MorrowTerminal } from '../workspace/MorrowTerminal';
import { MorrowTodos } from '../work/MorrowTodos';
import { MorrowProgress } from '../work/MorrowProgress';
import { MorrowSuperAgent } from '../work/MorrowSuperAgent';
import { MorrowFind } from './MorrowFind';
import { MorrowPalette } from './MorrowPalette';
import { MorrowPresents } from '../delivery/MorrowPresents';
import { MorrowSchedules } from '../memory/MorrowSchedules';
import { MorrowComposer } from '../conversation/MorrowComposer';
import { MorrowConversation } from '../conversation/MorrowConversation';
import { MorrowSidebar } from './MorrowSidebar';
import { MorrowTitlebar } from './MorrowTitlebar';
import type { MorrowShellModel } from '../shared/types';
import type { CapabilityReport } from '../../api/control/capabilities';
import { t as ui } from '../../i18n';

export interface MorrowShellProps {
  model: MorrowShellModel;
  /** 新建会话。预览里是本地动作，接真实会话后由 adapter 注入。 */
  onNewSession: () => void;
  onOpenSession: (id: string) => void;
  onOpenSettings: () => void;
  /** 离开预览、回到 H 原有路由。 */
  onLeave: () => void;
  /** 画布开关：模型里有画布时才有意义。 */
  onToggleCanvas: () => void;
  onSend: (text: string) => Promise<boolean>;
  onStop: () => Promise<boolean>;
  /** 画布收起时轨道为 0，不再画右边线。 */
  canvasOpen: boolean;
  /** 输入区草稿由外壳持有：发送成功后清空，失败时保留。 */
  draft: string;
  onDraftChange: (next: string) => void;
  /** 改名；真实路由写 session/renamed，demo 路由只改本地模型。 */
  onRenameSession: (id: string, title: string) => void;
  /** 归档；真实路由写 session/archived，demo 路由只改本地标记。 */
  onArchiveSession: (id: string) => void;
  /** 删除；真实路由删日志文件，demo 路由只把它从左栏拿掉（不写任何东西）。 */
  onDeleteSession: (id: string) => void;
  /** 画布宽度（受控）。缺省用 model.canvas.width。 */
  canvasWidth?: number;
  onCanvasWidthChange?: (next: number) => void;
  onCanvasWidthCommit?: (next: number) => void;
  onCanvasWidthReset?: () => void;
  canvasMinWidth?: number;
  canvasMaxWidth?: number;
  /**
   * 连接器面板的数据源：GET /api/capabilities 的一次读取。
   * 不给时面板自己用页面 token 现建一个客户端；测试直接给一个假的。
   * 做成注入而不是让面板自己找，是因为渲染路径只认 props（docs/18 §6）。
   */
  capabilities?: () => Promise<CapabilityReport>;
}

export function MorrowShell({
  model,
  onNewSession,
  onOpenSession,
  onOpenSettings,
  onLeave,
  onToggleCanvas,
  onSend,
  onStop,
  canvasOpen,
  draft,
  onDraftChange,
  onRenameSession,
  onArchiveSession,
  onDeleteSession,
  canvasWidth,
  onCanvasWidthChange,
  onCanvasWidthCommit,
  onCanvasWidthReset,
  canvasMinWidth,
  canvasMaxWidth,
  capabilities,
}: MorrowShellProps): JSX.Element {
  // 搜索是本地过滤：输入框里打字只按标题筛左栏，不发请求、不改 URL；
  // 同一个控件左边的图标按钮开命令面板（Ctrl K 也开，见下面的 keydown）。
  // 右栏的四个视图互斥，默认画布。问题在于这三者原来只能靠各自的「收起」
  // 回到画布——标题栏那个画布开关对它们无效。现在它是个统一的切换器：
  // 当前是画布就收起，当前不是画布就切回画布。toggleCanvas 仍然通知外层
  // （真实路由下那是 adapter 的 canvasOpen），两者不打架。
  const [rightView, setRightView] = useState<
    | 'canvas'
    | 'boards'
    | 'presents'
    | 'schedules'
    | 'connectors'
    | 'memory'
    | 'projects'
    | 'git'
    | 'search'
    | 'skills'
    | 'goal'
    | 'checkpoints'
    | 'terminal'
    | 'todos'
    | 'progress'
    | 'find'
    | 'superagent'
  >('canvas');
  // 窄屏（<=1023）左栏是抽屉：桌面常驻，手机上不能没有会话入口。
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const closeSidebar = (): void => {
    setSidebarOpen(false);
  };
  const showCanvas = (): void => {
    setRightView('canvas');
    if (!canvasOpen) onToggleCanvas();
  };
  const toggleRight = (): void => {
    if (rightView !== 'canvas') {
      showCanvas();
      return;
    }
    onToggleCanvas();
  };
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [query, setQuery] = useState('');
  const searchRef = useRef<HTMLInputElement | null>(null);
  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (needle === '') return model;
    const sessions = model.sessions.filter((s) => s.title.toLowerCase().includes(needle));
    return { ...model, sessions };
  }, [model, query]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      if (!(event.ctrlKey || event.metaKey)) return;
      if (event.key.toLowerCase() === 'k') {
        // Ctrl K 打开命令面板（与 Morrow 一致）；焦点进面板的输入框。
        // 左栏的搜索框现在是一行两用：打字筛标题，图标按钮开面板，互不冲突。
        event.preventDefault();
        setPaletteOpen(true);
      }
      if (event.key.toLowerCase() === 'p') {
        event.preventDefault();
        setPaletteOpen(true);
      }
      if (event.key.toLowerCase() === 'n') {
        event.preventDefault();
        onNewSession();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [onNewSession]);

  useEffect(() => {
    if (!sidebarOpen) return undefined;
    const onKey = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') setSidebarOpen(false);
    };
    window.addEventListener('keydown', onKey);
    // 打开抽屉后焦点进搜索框：这个抽屉最常见的用途就是换一个会话。
    const timer = window.setTimeout(() => searchRef.current?.focus(), 0);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.clearTimeout(timer);
    };
  }, [sidebarOpen]);

  return (
    <div className={['morrow-root', sidebarOpen ? 'has-drawer' : ''].filter(Boolean).join(' ')} data-morrow-root="">
      <div className="grain-overlay" aria-hidden="true" />
      <div className="mo-preview-bar">
        <strong>{ui('morrow.preview.title')}</strong>
        <span>
          {ui('morrow.preview.source', {
            v1: model.source === 'h' ? ui('morrow.preview.source.h') : ui('morrow.preview.source.demo'),
          })}
          {model.source === 'h' ? null : (
            <span className="mo-preview-source-hint">{ui('morrow.preview.source.demoHint')}</span>
          )}
        </span>
        <span className="mo-spacer" />
        <button type="button" className="mo-link" onClick={onLeave}>
          {ui('morrow.preview.back')}
        </button>
        <nav className="mo-preview-nav" aria-label={ui('morrow.preview.nav')}>
        {/* 这三个入口都只有预览条一处：左栏是会话清单，配置与长期资料不归它管。
            顺序刻意固定（连接器 / 记忆 / 项目），并且都排在「返回 H」之后——
            那个链接必须是第一个 .mo-link，MorrowShell.test.tsx 与 App.test.tsx 都按
            顺序取它，插到前面会让两条测试红。 */}
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'connectors'}
          onClick={() => setRightView(rightView === 'connectors' ? 'canvas' : 'connectors')}
        >
          {ui('morrow.nav.connectors')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'memory'}
          onClick={() => setRightView(rightView === 'memory' ? 'canvas' : 'memory')}
        >
          {ui('morrow.nav.memory')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'projects'}
          onClick={() => setRightView(rightView === 'projects' ? 'canvas' : 'projects')}
        >
          {ui('morrow.nav.projects')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'git'}
          onClick={() => setRightView(rightView === 'git' ? 'canvas' : 'git')}
        >
          {ui('morrow.nav.git')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'search'}
          onClick={() => setRightView(rightView === 'search' ? 'canvas' : 'search')}
        >
          {ui('morrow.nav.search')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'skills'}
          onClick={() => setRightView(rightView === 'skills' ? 'canvas' : 'skills')}
        >
          {ui('morrow.nav.skills')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'goal'}
          onClick={() => setRightView(rightView === 'goal' ? 'canvas' : 'goal')}
        >
          {ui('morrow.nav.goal')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'checkpoints'}
          onClick={() => setRightView(rightView === 'checkpoints' ? 'canvas' : 'checkpoints')}
        >
          {ui('morrow.nav.checkpoints')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'terminal'}
          onClick={() => setRightView(rightView === 'terminal' ? 'canvas' : 'terminal')}
        >
          {ui('morrow.nav.terminal')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'todos'}
          onClick={() => setRightView(rightView === 'todos' ? 'canvas' : 'todos')}
        >
          {ui('morrow.nav.todos')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'progress'}
          onClick={() => setRightView(rightView === 'progress' ? 'canvas' : 'progress')}
        >
          {ui('morrow.nav.progress')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'find'}
          onClick={() => setRightView(rightView === 'find' ? 'canvas' : 'find')}
        >
          {ui('morrow.nav.find')}
        </button>
        <button
          type="button"
          className="mo-link"
          aria-pressed={rightView === 'superagent'}
          onClick={() => setRightView(rightView === 'superagent' ? 'canvas' : 'superagent')}
        >
          {ui('morrow.nav.superagent')}
        </button>
        </nav>
      </div>
      <div className="app">
        <MorrowTitlebar
          model={model}
          onLeave={onLeave}
          onOpenSidebar={() => setSidebarOpen(true)}
          sidebarOpen={sidebarOpen}
          onToggleCanvas={toggleRight}
          rightOpen={rightView !== 'canvas' || (canvasOpen && model.canvas !== null)}
        />
        <div className="app-body">
          {sidebarOpen ? (
            <button
              type="button"
              className="mo-sidebar-scrim"
              aria-label={ui('morrow.sidebar.close')}
              onClick={closeSidebar}
            />
          ) : null}
          {rightView !== 'canvas' || (canvasOpen && model.canvas !== null) ? (
            <button
              type="button"
              className="mo-canvas-scrim"
              aria-label={ui('morrow.canvas.dismiss')}
              onClick={() => {
                if (rightView !== 'canvas') {
                  setRightView('canvas');
                  return;
                }
                onToggleCanvas();
              }}
            />
          ) : null}
          <MorrowSidebar
            model={filtered}
            open={sidebarOpen}
            onClose={closeSidebar}
            onNewSession={() => {
              closeSidebar();
              onNewSession();
            }}
            onOpenSession={(id) => {
              closeSidebar();
              onOpenSession(id);
            }}
            onOpenSettings={() => {
              closeSidebar();
              onOpenSettings();
            }}
            query={query}
            onQueryChange={setQuery}
            searchRef={searchRef}
            boardCount={model.boards.length}
            onOpenBoards={() => {
              closeSidebar();
              setRightView('boards');
            }}
            presentCount={model.presents.length}
            onOpenPresents={() => {
              closeSidebar();
              setRightView('presents');
            }}
            onOpenPalette={() => {
              closeSidebar();
              setPaletteOpen(true);
            }}
            scheduleCount={model.schedules.length}
            onOpenSchedules={() => {
              closeSidebar();
              setRightView('schedules');
            }}
            onRename={onRenameSession}
            onArchive={onArchiveSession}
            onDelete={onDeleteSession}
          />
          <div className="app-main">
            <div className="app-conversation">
              <MorrowConversation model={model} />
              <div className="app-dock">
                {model.plan === null ? null : (
                  <div className="mo-plan-bar" role="status">
                    <span className="mo-plan-dot" aria-hidden="true" />
                    <span>{ui('morrow.plan.done', { v1: String(model.plan.done), v2: String(model.plan.total) })}</span>
                  </div>
                )}
                <MorrowComposer
                  value={draft}
                  onChange={onDraftChange}
                  onSend={onSend}
                  onStop={onStop}
                  disabled={model.composer.disabled}
                  running={model.composer.running}
                  model={model.composer.model}
                  mode={model.composer.mode}
                  permission={model.composer.permission}
                  permissionValue={model.composer.permissionValue}
                  permissionOptions={model.composer.permissionOptions}
                />
              </div>
            </div>
            {rightView === 'boards' ? (
              <MorrowBoards boards={model.boards} onClose={() => setRightView('canvas')} />
            ) : rightView === 'presents' ? (
              <MorrowPresents presents={model.presents} onClose={() => setRightView('canvas')} />
            ) : rightView === 'schedules' ? (
              <MorrowSchedules schedules={model.schedules} onClose={() => setRightView('canvas')} />
            ) : rightView === 'connectors' ? (
              <MorrowConnectors source={capabilities} onClose={() => setRightView('canvas')} />
            ) : rightView === 'memory' ? (
              <MorrowMemory
                // 项目记忆只在「哪个工作区」确定时才有意义：服务端刻意没有「全部」
                // 作用域，不传 workspace 时面板只能读全局记忆。这里传的是当前会话
                // 的工作区——也是标题栏 chip 上显示的那一个，两处读同一个值。
                workspace={model.workspace}
                onClose={() => setRightView('canvas')}
              />
            ) : rightView === 'git' ? (
              <MorrowGit model={model} onClose={() => setRightView('canvas')} />
            ) : rightView === 'search' ? (
              <MorrowSearch model={model} onClose={() => setRightView('canvas')} />
            ) : rightView === 'skills' ? (
              <MorrowSkills onClose={() => setRightView('canvas')} />
            ) : rightView === 'goal' ? (
              <MorrowGoal model={model} onClose={() => setRightView('canvas')} />
            ) : rightView === 'checkpoints' ? (
              <MorrowCheckpoints model={model} onClose={() => setRightView('canvas')} />
            ) : rightView === 'terminal' ? (
              <MorrowTerminal model={model} onClose={() => setRightView('canvas')} />
            ) : rightView === 'todos' ? (
              <MorrowTodos model={model} onClose={() => setRightView('canvas')} />
            ) : rightView === 'progress' ? (
              <MorrowProgress
                sessionId={model.activeSessionId}
                onClose={() => setRightView('canvas')}
              />
            ) : rightView === 'find' ? (
              <MorrowFind model={model} onClose={() => setRightView('canvas')} />
            ) : rightView === 'projects' ? (
              <MorrowProjects model={model} onClose={() => setRightView('canvas')} />
            ) : rightView === 'superagent' ? (
              <MorrowSuperAgent
                sessionId={model.activeSessionId}
                onClose={() => setRightView('canvas')}
              />
            ) : canvasOpen && model.canvas !== null ? (
              <MorrowCanvas
                model={model.canvas}
                onClose={onToggleCanvas}
                width={canvasWidth}
                onWidthChange={onCanvasWidthChange}
                onWidthCommit={onCanvasWidthCommit}
                onWidthReset={onCanvasWidthReset}
                minWidth={canvasMinWidth}
                maxWidth={canvasMaxWidth}
              />
            ) : null}
          </div>
        </div>
      </div>
      <MorrowPalette
        open={paletteOpen}
        sessions={model.sessions}
        activeSessionId={model.activeSessionId}
        onClose={() => setPaletteOpen(false)}
        onOpenSession={onOpenSession}
        onInsertCommand={(text) => onDraftChange(text)}
      />
    </div>
  );
}
