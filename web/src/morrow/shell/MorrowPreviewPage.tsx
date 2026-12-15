// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// #/morrow 预览入口。两种数据源，同一个 MorrowShellModel：
//   #/morrow                        → demo.ts 的静态 fixture（默认）
//   #/morrow?source=h&session=<id> → haijiaweAdapter.ts，读真实 SessionStore
//
// 预览页不写任何真实日志：demo 路由连 store 都不建；真实路由只读，发送走既有
// SessionStore.sendMessage，审批仍由 SessionView 的 ApprovalDialog 负责。
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { JSX } from 'react';
import { MorrowShell } from './MorrowShell';
import { DEMO_PRIMARY_ID, demoModel } from '../shared/demo';
import { CANVAS_DEFAULT, canvasLimits, clampCanvasWidth } from './canvasWidth';
import { useHaijiaweModel } from '../shared/haijiaweAdapter';
import type { MorrowShellModel } from '../shared/types';
import { openDemoSessionHash, readMorrowQuery, type MorrowQuery } from './previewRoute';
// 预览壳自己的样式与字体，只在 #/morrow 这个懒加载块里付。
import './morrow.css';
import '../shared/fonts';

export interface MorrowPreviewPageProps {
  /** 离开预览，回到 H 的 #/ 新会话路由。 */
  onLeave: () => void;
  /** 打开设置 overlay；由 App 注入，复用现有 SettingsPage，不另写一套。 */
  onOpenSettings: () => void;
}

export { type MorrowQuery } from './previewRoute';

/** 预览里切换 demo 会话只在本地发生：它不产生任何真实事件。 */
export function openDemoSession(id: string): void {
  openDemoSessionHash(id);
}

/** 视口宽度与左栏宽度：画布上限按它们算，窗口变化时跟着变。 */
function useViewportWidths(): { viewport: number; sidebar: number } {
  const read = (): { viewport: number; sidebar: number } => ({
    viewport: typeof window === 'undefined' ? 1280 : window.innerWidth,
    sidebar: 240,
  });
  const [widths, setWidths] = useState(read);
  useEffect(() => {
    const onResize = (): void => setWidths(read());
    window.addEventListener('resize', onResize);
    return () => {
      window.removeEventListener('resize', onResize);
    };
  }, []);
  return widths;
}

export function MorrowPreviewPage({ onLeave, onOpenSettings }: MorrowPreviewPageProps): JSX.Element {
  const [query, setQuery] = useState<MorrowQuery>(readMorrowQuery);
  const [draft, setDraft] = useState('');
  const widths = useViewportWidths();
  // 拖拽中的宽度是本地 state：预览不落盘，也不写任何真实日志。
  const [canvasWidth, setCanvasWidth] = useState<number | null>(null);
  // demo 路由的本地改名：只在内存里，刷新即回原样（与 demo 不写日志的约定一致）。
  const [demoTitle, setDemoTitle] = useState<string | null>(null);
  // demo 路由的归档标记：只在内存里，刷新即回原样。
  const [demoArchived, setDemoArchived] = useState(false);
  // demo 路由的删除：记住哪个 id 被拿掉了，刷新即回原样。
  const [demoDeleted, setDemoDeleted] = useState<string | null>(null);

  useEffect(() => {
    const onHashChange = (): void => setQuery(readMorrowQuery());
    window.addEventListener('hashchange', onHashChange);
    return () => {
      window.removeEventListener('hashchange', onHashChange);
    };
  }, []);

  // demo 是纯函数；真实路由由 hook 建 SessionStore 并订阅。两条路径产出同一个模型。
  const demo = useMemo(() => demoModel(query.demo ?? DEMO_PRIMARY_ID), [query.demo]);
  const live = useHaijiaweModel(query.source === 'h' ? query.session : null);
  const base = live ?? demo;
  // demo 的本地改名叠加在 fixture 之上：不写任何日志，刷新即回原样。
  const model: MorrowShellModel =
    demoTitle === null
      ? base
      : {
          ...base,
          title: demoTitle,
          sessions: base.sessions.map((session) =>
            session.id === base.activeSessionId ? { ...session, title: demoTitle } : session,
          ),
        };
  // demo 的归档标记与删除各自单独叠加：它们可以和改名同时生效，也可能落在
  // 不同的行上——归档标记落在当前会话，删除只拿掉被点的那一行。
  const archivedModel: MorrowShellModel =
    demoArchived && model.activeSessionId !== null
      ? {
          ...model,
          sessions: model.sessions.map((session) =>
            session.id === model.activeSessionId ? { ...session, archived: true } : session,
          ),
        }
      : model;
  const shown: MorrowShellModel =
    demoDeleted === null
      ? archivedModel
      : {
          ...archivedModel,
          sessions: archivedModel.sessions.filter((session) => session.id !== demoDeleted),
        };

  const onNewSession = useCallback(() => {
    openDemoSession(DEMO_PRIMARY_ID);
  }, []);

  const onSend = useCallback(
    async (text: string): Promise<boolean> => {
      if (query.source !== 'h') {
        // demo 路由没有后端也不写日志：受理这次输入，但不假装发送成功——
        // 模型里那条用户消息来自 fixture，不是这次输入。
        setDraft('');
        return true;
      }
      return live?.send(text) ?? false;
    },
    [query.source, live],
  );

  const onStop = useCallback(async (): Promise<boolean> => (live?.stop() ?? false), [live]);

  // 改名：真实路由追加一条 session/renamed 并重读左栏（标题来自日志折叠）；
  // demo 路由没有后端，所以它只改本地模型——不假装写过日志。
  // 归档：真实路由写一条 session/archived，demo 路由只把本地标记翻成 true。
  // 两边都**不删行**——归档是声明不是删除（events-v1 §4.0）。
  const onArchiveSession = useCallback(
    (id: string) => {
      if (live === null) {
        setDemoArchived(true);
        return;
      }
      void live.archive(id);
    },
    [live],
  );

  // 删除：真实路由删掉日志文件；demo 路由没有后端，所以它只把那一行从左栏
  // 拿掉——不假装删过一个不存在的东西。两条路都**没有撤销**，二次确认在左栏里。
  const onDeleteSession = useCallback(
    (id: string) => {
      if (live === null) {
        setDemoDeleted(id);
        return;
      }
      void live.remove(id);
    },
    [live],
  );

  const onRenameSession = useCallback(
    (id: string, title: string) => {
      if (live === null) {
        setDemoTitle(title);
        return;
      }
      void live.rename(id, title);
    },
    [live],
  );

  const onToggleCanvas = useCallback(() => {
    // 画布开关只是本地视觉状态：真实路由下它不改停靠语义，也不写日志。
    live?.toggleCanvas();
  }, [live]);

  const limits = canvasLimits(widths.viewport, widths.sidebar);
  const shownWidth =
    canvasWidth === null ? Math.min(limits.max, model.canvas?.width ?? CANVAS_DEFAULT) : canvasWidth;

  const onCanvasWidthChange = useCallback(
    (next: number) => {
      setCanvasWidth(clampCanvasWidth(next, limits.max));
    },
    [limits.max],
  );
  const onCanvasWidthReset = useCallback(() => {
    setCanvasWidth(Math.min(limits.max, CANVAS_DEFAULT));
  }, [limits.max]);

  return (
    <MorrowShell
      model={shown}
      onNewSession={onNewSession}
      onOpenSession={openDemoSession}
      onOpenSettings={onOpenSettings}
      onLeave={onLeave}
      onToggleCanvas={onToggleCanvas}
      onSend={onSend}
      onStop={onStop}
      canvasOpen={shown.canvas !== null && shown.canvas.open}
      draft={draft}
      onDraftChange={setDraft}
      onRenameSession={onRenameSession}
      onArchiveSession={onArchiveSession}
      onDeleteSession={onDeleteSession}
      canvasWidth={shownWidth}
      onCanvasWidthChange={onCanvasWidthChange}
      onCanvasWidthCommit={onCanvasWidthChange}
      onCanvasWidthReset={onCanvasWidthReset}
      canvasMinWidth={limits.min}
      canvasMaxWidth={limits.max}
    />
  );
}
