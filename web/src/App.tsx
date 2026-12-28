// The app shell: one frame, three columns, hash routes.
//
// The shape is ported from dsh-client-ui-layout (MIT,
// @deepseek-ai/dsh-client-ui-layout 0.2.2-rc.5): a sidebar column, a centre
// column, and a right track whose occupant draws itself. What was taken, what
// was changed and why is written down in docs/decisions/16-chat-ui-port.md.
//
// A hash route is deliberate: this bundle is served from a Rust binary at '/',
// so /s/<id> would need a fallback route on the server; '#/s/<id>' does not.
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { AgentClient, captureToken, type ApiError } from './api/core/client';
import { fetchHealth } from './api/control/health';
import type { PluginInfo, SessionSummary } from './api/core/protocol';
import { StatusAwaitingApproval, StatusIdle, StatusRunning, StatusEnded } from './api/core/protocol';
import { setWorkbenchesClient } from './api/workspace/workbenches';
import { AppFrame } from './components/frame/AppFrame';
import { OnboardingWizard } from './components/onboarding/OnboardingWizard';
import {
  RIGHTBAR_DEFAULT_RATIO,
  RIGHTBAR_MIN,
  SIDEBAR_AUTO_COLLAPSE,
  SIDEBAR_DEFAULT,
} from './components/frame/columns';
import { DockPanel, type DockTab } from './components/dock/DockPanel';
import { BrowserPanel } from './components/dock/BrowserPanel';
import { DesktopPanel } from './components/dock/DesktopPanel';
import { Presents } from './components/delivery/Presents';
import { openInWorkbench } from './state/workspace/openInWorkbench';
import { writeBrowserUrl } from './state/workspace/browser';
import { preferencesStore } from './state/preferences/preferences';
import { postDesktopNotification } from './state/preferences/notifications';
import { agentPresetsStore } from './state/presets/agentPresets';
import { readFile } from './api/workspace/workbench';
import { TerminalPanel } from './components/ide/TerminalPanel';
// The width decision, not the workbench: importing the hook from Workbench.tsx
// dragged the editor, the diff list and the file tree into the first-screen
// chunk for every reader. The hook lives in ide/layout.ts for exactly this.
import { useWideLayout } from './components/ide/layout';
import { ManuscriptPage } from './components/manuscript/ManuscriptPage';
import { NewSessionPage, type CreateRequest } from './components/nav/NewSessionPage';
import { pickWorkspaceFolder } from './api/workspace/pick';
import { Sidebar } from './components/nav/Sidebar';
import { SessionView } from './components/session/SessionView';
// 宿主壳是 React 落点：固定左栏/中列 + 右栏/底栏可停靠。和设置一样只在
// 自己的 hash 下加载，首屏不付它的字节。
const MorrowHostPage = lazy(async () => {
  const module = await import('./morrow/shell/MorrowHostPage');
  return { default: module.MorrowHostPage };
});
// 设置中心同理：它只在 `#/settings` 这条 hash 路由下渲染，挂在 `route.name === 'settings'`
// 的那一个分支上，首屏任何一条路径都不会用到它。静态 import 会把它（以及它独占的
// `settings/*` 与 `settings.css`）算进 index-*.js，等于让每个会话页的读者替一个可能
// 永远不会打开的弹窗付字节。改成动态 import 之后它自己成一块，点开设置时才请求。
const SettingsPageLazy = lazy(async () => {
  const module = await import('./components/settings/SettingsPage');
  return { default: module.SettingsPage };
});
const SharePageLazy = lazy(async () => {
  const module = await import('./components/share/SharePage');
  return { default: module.SharePage };
});
// The command surface is the same deal: it is only rendered while open, so a
// reader who never presses Ctrl+K never downloads it. Both halves share one
// chunk because they share one overlay vocabulary.
const CommandPaletteLazy = lazy(async () => {
  const module = await import('./components/command/CommandPalette');
  return { default: module.CommandPalette };
});
const ShortcutsDialogLazy = lazy(async () => {
  const module = await import('./components/command/CommandPalette');
  return { default: module.ShortcutsDialog };
});
import { DockStore, KNOWN_DOCK_TABS, isDockTab, withGlobalDockTabs } from './state/workspace/dock';
import { PluginPageView, pluginRuntime, usePluginPresets } from './plugins/runtime';
import { readRightWidth, writeRightWidth } from './state/app/frame';
import { TerminalStore } from './state/workspace/terminal';
import { WorkbenchesStore, failureMessage } from './state/workspace/workbenches';
import { dismissNotice, keepNoticeOpen, noteApiFailure, useQuotaNotice } from './state/app/notice';
import { loadPins, savePins } from './state/app/pins';
import { QuotaNoticeHost } from './vendor/chat/chat/QuotaNoticeHost';
import { t, useLocale } from './i18n';

// 停靠页的闭集在 state/workspace/dock.ts：包里声明的是数据，界面自己收敛成真有的页；
// 认不出来的名字丢掉而不是画一个空面板。`plan` 与 `browser` 不走包声明。

interface NewRoute {
  name: 'new';
}

interface SessionRoute {
  name: 'session';
  id: string;
}

interface SettingsRoute {
  name: 'settings';
}

// 可停靠工作台宿主：#/host 是独立整页；#/s/<id> 也从这里进入，
// 让旧的会话链接与侧栏/命令面板共享同一个宿主入口。#/classic/<id>
// 保留旧会话页，作为旧书签的兼容回退，不再有产品入口。
interface HostRoute {
  name: 'host';
  /** #/s/<id> 带进来的真实会话；#/host 自己解析 query。 */
  session: string | null;
}

interface ShareRoute {
  name: 'share';
  token: string;
}

/** Native plugin page: `#/p/<plugin>/<page>[/<subpath>]`. */
interface PluginRoute {
  name: 'plugin';
  plugin: string;
  page: string;
  subpath: string;
}

type AppRoute = NewRoute | SessionRoute | SettingsRoute | HostRoute | ShareRoute | PluginRoute;

function parseRoute(hash: string): AppRoute {
  const share = /^#\/share\/(.+)$/.exec(hash);
  if (share !== null && share[1] !== undefined && share[1] !== '') {
    return { name: 'share', token: decodeURIComponent(share[1]) };
  }
  const hostSession = /^#\/s\/(.+)$/.exec(hash);
  if (hostSession !== null && hostSession[1] !== undefined && hostSession[1] !== '') {
    return { name: 'host', session: decodeURIComponent(hostSession[1]) };
  }
  const classic = /^#\/classic\/(.+)$/.exec(hash);
  if (classic !== null && classic[1] !== undefined && classic[1] !== '') {
    return { name: 'session', id: decodeURIComponent(classic[1]) };
  }
  const pluginPage = /^#\/p\/([^/?#]+)\/([^/?#]+)(?:\/(.*))?$/.exec(hash);
  if (pluginPage !== null && pluginPage[1] !== undefined && pluginPage[2] !== undefined) {
    try {
      return {
        name: 'plugin',
        plugin: decodeURIComponent(pluginPage[1]),
        page: decodeURIComponent(pluginPage[2]),
        subpath: decodeURIComponent(pluginPage[3] ?? ''),
      };
    } catch {
      return { name: 'new' };
    }
  }
  if (hash === '#/settings' || hash.startsWith('#/settings?')) return { name: 'settings' };
  // 旧预览入口已退休：它展示的是已从产品移除的协作面板。把书签送到
  // 真正在用的宿主，而不是再维护第二条壳。
  if (hash === '#/morrow' || hash.startsWith('#/morrow?')) return { name: 'host', session: null };
  if (hash === '#/host' || hash.startsWith('#/host?')) return { name: 'host', session: null };
  // Everything else lands on the new-session page. The old list screen is the
  // sidebar now, so an unknown hash has nowhere else honest to go.
  return { name: 'new' };
}

export interface AppProps {
  /** Injected in tests; production uses the URL/sessionStorage token. */
  baseUrl?: string;
}

export function App({ baseUrl }: AppProps) {
  // Read once, on mount: the token is stripped from the URL by captureToken so
  // it never lingers in the address bar, history or a screenshot.
  const [token] = useState(() => captureToken());
  // The shell opens without a token on purpose: one visit with `?token=` leaves
  // the server's HttpOnly cookie behind, and every later visit is authenticated
  // by it. So "no token in the URL" is the normal case, not a warning — only a
  // server that actually refuses us is worth a banner, and then it says why.
  const [authRefused, setAuthRefused] = useState(false);
  const [route, setRoute] = useState<AppRoute>(() => parseRoute(window.location.hash));
  const [commandOpen, setCommandOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  // 宿主的设置是宿主内部弹层，不切 hash：底下的会话必须留在原地，
  // 回来后不能重新挂载一次对话/终端。
  const [hostSettingsOpen, setHostSettingsOpen] = useState(false);
  // The landing page sends the first sentence as part of "start". A send that
  // fails used to leave an empty session and no explanation; this keeps the
  // text and the reason until the reader retries or dismisses it.
  const [sendFailure, setSendFailure] = useState<{ sessionId: string; text: string; error: string } | null>(null);
  const locale = useLocale();

  // 设置是窗口级 dialog，不是一条把主内容换成设置页的路由：打开时底下的会话
  // 必须留在原地。这里记住最后一个非设置路由，设置覆盖层下面的 AppFrame 继续
  // 按它渲染；关闭时再回到打开设置前的 hash。
  const lastRoute = useRef<AppRoute>(route.name === 'settings' ? { name: 'new' } : route);
  const settingsReturnHash = useRef<string | null>(null);
  useEffect(() => {
    if (route.name !== 'settings') lastRoute.current = route;
  }, [route]);
  const viewRoute = route.name === 'settings' ? lastRoute.current : route;
  const routeSessionId =
    viewRoute.name === 'session'
      ? viewRoute.id
      : viewRoute.name === 'host'
        ? viewRoute.session
        : null;

  useEffect(() => {
    const onHashChange = (): void => setRoute(parseRoute(window.location.hash));
    window.addEventListener('hashchange', onHashChange);
    return () => {
      window.removeEventListener('hashchange', onHashChange);
    };
  }, []);

  useEffect(() => {
    if (route.name !== 'host' && hostSettingsOpen) setHostSettingsOpen(false);
  }, [route.name, hostSettingsOpen]);

  const noteFailure = useCallback((error: ApiError) => {
    if (error.status === 401 || error.code === 'unauthorized') setAuthRefused(true);
    noteApiFailure(error);
  }, []);

  const api = useMemo(
    () =>
      new AgentClient(
        baseUrl === undefined
          ? { token, onError: noteFailure }
          : { token, baseUrl, onError: noteFailure },
      ),
    [token, baseUrl, noteFailure],
  );

  // Native client plugins: load contributed ES modules and register their slots.
  // A plugin can ask for a resync (enable/disable/reload in settings) through
  // the `h-agent:plugins-changed` window event.
  useEffect(() => {
    let live = true;
    const sync = (): void => {
      void api.plugins().then(
        (catalog) => {
          if (live) return pluginRuntime.sync(api, catalog?.plugins ?? []);
          return undefined;
        },
        (error: unknown) => {
          console.warn('[plugin-runtime] could not list plugins', error);
        },
      );
    };
    sync();
    const onChanged = (): void => {
      sync();
    };
    window.addEventListener('h-agent:plugins-changed', onChanged);
    return () => {
      live = false;
      window.removeEventListener('h-agent:plugins-changed', onChanged);
    };
  }, [api]);

  // 左栏版本号与设置页「关于」读的是同一条 /healthz。未带 token 时服务端只回
  // status/protocol，带 token 才回 version；读不到就保持空串，Sidebar 会画「—」，
  // 这里不编版本，也不阻塞任何路由。
  const [version, setVersion] = useState('');
  useEffect(() => {
    let live = true;
    fetchHealth(api.baseUrl, token).then(
      (health) => {
        if (live) setVersion(health.version);
      },
      () => {
        if (live) setVersion('');
      },
    );
    return () => {
      live = false;
    };
  }, [api]);

  // One terminal per session, owned here: the terminal tab and the compact
  // drawer under the diff must share one socket and one log.
  const terminalStore = useMemo(
    () => (routeSessionId === null ? null : new TerminalStore({ sessionId: routeSessionId })),
    [routeSessionId],
  );
  useEffect(() => {
    if (terminalStore === null) return;
    return () => {
      terminalStore.stop();
    };
  }, [terminalStore]);

  // One catalog store for the whole app: the cards on the new-session page and
  // the picker in a session header have to agree about what this server offers,
  // and one read answers both. The module-level client is pointed at this api so
  // the store uses the same token and base URL as everything else.
  const workbenches = useMemo(() => new WorkbenchesStore(), []);
  const wb = useSyncExternalStore(
    workbenches.subscribe,
    workbenches.getSnapshot,
    workbenches.getSnapshot,
  );
  useEffect(() => {
    setWorkbenchesClient(api);
    workbenches.start();
    return () => {
      setWorkbenchesClient(null);
    };
  }, [api, workbenches]);

  // 智能体预设只在本机：App 订阅它，新会话页才能在设置页改完默认预设后
  // 立刻读到新值，而不是等下一次刷新。设置页自己也订阅同一个单例。
  const presetStore = useMemo(agentPresetsStore, []);
  const presets = useSyncExternalStore(
    presetStore.subscribe,
    presetStore.getSnapshot,
    presetStore.getSnapshot,
  );
  // 原生插件 preset 模块导出/注册的预设只读并入新会话页；用户自己的预设仍由
  // agentPresetsStore 管理并排在前面。
  const pluginPresets = usePluginPresets();
  const allPresets = useMemo(
    () => [
      ...presets.presets,
      ...pluginPresets.map((preset) => ({
        id: preset.key,
        name: preset.name,
        description: preset.description,
        workbench: preset.workbench,
        model: preset.model,
        createdAt: preset.createdAt,
        updatedAt: preset.updatedAt,
      })),
    ],
    [presets.presets, pluginPresets],
  );

  // 新会话默认值、通知开关、链接去向都在这一份里。App 订阅它，是为了把
  // 默认值传给新会话页，并在会话状态变化时按开关发通知。
  const preferences = useMemo(preferencesStore, []);
  const prefs = useSyncExternalStore(
    preferences.subscribe,
    preferences.getSnapshot,
    preferences.getSnapshot,
  );

  // 默认会话导航现在直接进可停靠宿主；`#/s/<id>` 由路由层映射到宿主，
  // `#/classic/<id>` 保留旧会话页给旧链接和逐项迁移对照。
  const open = useCallback((id: string) => {
    window.location.hash = '#/s/' + encodeURIComponent(id);
  }, []);
  const back = useCallback(() => {
    window.location.hash = '#/';
  }, []);
  const openHost = useCallback(() => {
    // 从某个会话的命令面板打开宿主时，保留当前会话；只有在新会话页才让
    // #/host 自己找最近一条有回合的会话。
    window.location.hash = routeSessionId === null
      ? '#/host'
      : '#/host?source=h&session=' + encodeURIComponent(routeSessionId);
  }, [routeSessionId]);
  const settings = useCallback(() => {
    const here = window.location.hash;
    settingsReturnHash.current = here === '#/settings' ? null : here;
    window.location.hash = '#/settings';
  }, []);
  const closeSettings = useCallback(() => {
    const previous = settingsReturnHash.current;
    settingsReturnHash.current = null;
    window.location.hash = previous ?? '#/';
  }, []);

  // The sidebar's session list. A counter drops answers that arrive out of
  // order: creating a session refreshes the list while the mount read may still
  // be in flight, and the older page must not overwrite the newer one.
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [sessionsLoading, setSessionsLoading] = useState(true);
  const [sessionsError, setSessionsError] = useState<string | null>(null);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const loadingMoreRef = useRef(false);
  const loadSeq = useRef(0);
  const reloadSessions = useCallback(() => {
    const mine = (loadSeq.current += 1);
    // A refresh invalidates an in-flight older page: its callback will be
    // ignored, so this generation owns the loading flag from scratch. Without
    // resetting it the "load more" button would stay disabled forever after a
    // poll or navigation beat the slower page home.
    loadingMoreRef.current = false;
    setLoadingMore(false);
    setSessionsLoading(true);
    api.listSessions({ limit: 50 }).then(
      (page) => {
        if (mine !== loadSeq.current) return;
        setSessions(page.sessions);
        setNextCursor(page.nextCursor === undefined || page.nextCursor === '' ? null : page.nextCursor);
        setSessionsError(null);
        setSessionsLoading(false);
      },
      (error: unknown) => {
        if (mine !== loadSeq.current) return;
        setSessionsError(error instanceof Error ? error.message : String(error));
        setSessionsLoading(false);
      },
    );
  }, [api]);
  const loadMoreSessions = useCallback(() => {
    if (nextCursor === null || loadingMoreRef.current) return;
    const mine = loadSeq.current;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    api.listSessions({ cursor: nextCursor, limit: 50 }).then(
      (page) => {
        if (mine !== loadSeq.current) return;
        setSessions((current) => {
          const seen = new Set(current.map((session) => session.id));
          return [...current, ...page.sessions.filter((session) => !seen.has(session.id))];
        });
        setNextCursor(page.nextCursor === undefined || page.nextCursor === '' ? null : page.nextCursor);
        loadingMoreRef.current = false;
        setLoadingMore(false);
      },
      (error: unknown) => {
        if (mine !== loadSeq.current) return;
        setSessionsError(error instanceof Error ? error.message : String(error));
        loadingMoreRef.current = false;
        setLoadingMore(false);
      },
    );
  }, [api, nextCursor]);

  useEffect(() => {
    reloadSessions();
  }, [reloadSessions, route]);

  // A list that only reloads on navigation hides the one thing this column is
  // for: work changing while the reader is looking at something else. Polling
  // stops while the tab is hidden unless a desktop reminder is on — otherwise
  // the very transition a reminder waits for (running → idle) would never reach
  // this list while the page is in the background.
  useEffect(() => {
    const tick = (): void => {
      if (
        document.visibilityState === 'visible'
        || prefs.notifyOnComplete
        || prefs.notifyOnApproval
      ) {
        reloadSessions();
      }
    };
    const timer = window.setInterval(tick, 20_000);
    const onVisibility = (): void => {
      if (document.visibilityState === 'visible') reloadSessions();
    };
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [reloadSessions, prefs.notifyOnComplete, prefs.notifyOnApproval]);

  // Pins are a browser preference; the log never learns about them.
  const [pins, setPins] = useState<ReadonlySet<string>>(() => loadPins());
  const togglePin = useCallback((id: string) => {
    setPins((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      savePins(next);
      return next;
    });
  }, []);

  const archiveOne = useCallback(
    (id: string) => {
      api.archiveSession(id).then(
        () => reloadSessions(),
        (error: unknown) => setSessionsError(error instanceof Error ? error.message : String(error)),
      );
    },
    [api, reloadSessions],
  );
  const archiveMany = useCallback(
    (ids: string[]) => {
      void Promise.all(ids.map((id) => api.archiveSession(id))).then(
        () => reloadSessions(),
        (error: unknown) => setSessionsError(error instanceof Error ? error.message : String(error)),
      );
    },
    [api, reloadSessions],
  );
  const deleteOne = useCallback(
    (id: string) => {
      const session = sessions.find((candidate) => candidate.id === id);
      const label = (session?.title ?? '').trim() === '' ? id : (session?.title ?? '');
      if (!window.confirm(t('删除会话「{title}」？日志会被移除，不能撤销。', { title: label }))) return;
      api.deleteSession(id).then(
        () => {
          if (routeSessionId === id) back();
          reloadSessions();
        },
        (error: unknown) => setSessionsError(error instanceof Error ? error.message : String(error)),
      );
    },
    [api, sessions, routeSessionId, back, reloadSessions],
  );

  // The tab title is the only notification channel this build has. Say the
  // number, not a dot: "2" tells the reader whether to switch now.
  const waitingCount = sessions.filter((session) => session.status === StatusAwaitingApproval).length;
  useEffect(() => {
    document.title = waitingCount > 0 ? `${String(waitingCount)} · ${t('app.title')}` : t('app.title');
  }, [waitingCount, locale]);

  // 桌面通知：只在页面处于后台时发，且只对「运行中 → 结束/空闲」和
  // 「进入等待审批」这两个状态变化发一次。第一次读到列表只记基线，不补发历史。
  const lastStatus = useRef(new Map<string, string>());
  useEffect(() => {
    const previous = lastStatus.current;
    const next = new Map<string, string>();
    for (const session of sessions) {
      next.set(session.id, session.status);
      const before = previous.get(session.id);
      if (before === undefined || before === session.status) continue;
      const title = (session.title ?? '').trim() === '' ? session.id : (session.title ?? '');
      if (prefs.notifyOnComplete && before === StatusRunning && (session.status === StatusIdle || session.status === StatusEnded)) {
        postDesktopNotification(t('notify.complete.title'), t('notify.complete.body', { title }), `complete:${session.id}`);
      }
      if (prefs.notifyOnApproval && before !== StatusAwaitingApproval && session.status === StatusAwaitingApproval) {
        postDesktopNotification(t('notify.approval.title'), t('notify.approval.body', { title }), `approval:${session.id}`);
      }
    }
    lastStatus.current = next;
  }, [sessions, prefs.notifyOnComplete, prefs.notifyOnApproval]);

  // Alt+N starts a new session. Not Ctrl+N: Chrome and Edge reserve that for a
  // new browser window and a page cannot take it back, so a Ctrl+N hint would be
  // a shortcut that works in some hosts and silently does nothing in others.
  //
  // Ctrl/Cmd+K and `?` live here too. `?` is ignored while the focus is in a
  // field: a question mark in a prompt is text, not a command.
  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      const target = event.target;
      const typing =
        target instanceof HTMLElement &&
        (target.closest('input, textarea, select, [contenteditable="true"]') !== null ||
          target.isContentEditable);
      if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 'k') {
        event.preventDefault();
        setShortcutsOpen(false);
        setCommandOpen((open) => !open);
        return;
      }
      if (!event.ctrlKey && !event.metaKey && !event.altKey && event.key === '?' && !typing) {
        event.preventDefault();
        setCommandOpen(false);
        setShortcutsOpen(true);
        return;
      }
      if (event.key === 'Escape' && !typing) {
        setCommandOpen(false);
        setShortcutsOpen(false);
        return;
      }
      if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      if (event.key !== 'n' && event.key !== 'N') return;
      event.preventDefault();
      back();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [back]);

  const create = useCallback(
    (request: CreateRequest) => {
      void workbenches
        .create({
          workspace: request.workspace,
          // Always named, never left to the server default: the page shows which
          // pack was picked, so the request has to say the same thing.
          workbench: request.workbench,
          // The page offers only the modes the server exposed. Empty means the
          // server did not expose the choice; omitting it keeps the process
          // default rather than inventing a mode.
          ...(request.approve.trim() === '' ? {} : { approve: request.approve.trim() }),
          ...(request.model.trim() === '' ? {} : { model: request.model.trim() }),
        })
        .then((answer) => {
          if (answer === null) return;
          preferences.rememberWorkspace(request.workspace);
          preferences.rememberWorkspaceFolder(request.workspace);
          reloadSessions();
          open(answer.session.id);
          // The landing page is a composer, so the first message goes out with
          // the create: opening a session only to retype what was just typed
          // would make the front page a form again. If that send fails the
          // session stays open and the sentence is kept in a banner with a
          // retry — the alternative was an empty conversation and silence.
          if (request.prompt !== '') {
            api
              .postMessage(answer.session.id, request.prompt)
              .then(
                () => setSendFailure(null),
                (error: unknown) =>
                  setSendFailure({
                    sessionId: answer.session.id,
                    text: request.prompt,
                    error: failureMessage(error),
                  }),
              );
          }
        });
    },
    [api, workbenches, preferences, reloadSessions, open],
  );

  // Same sentence, same session: the failed send is retried without rebuilding
  // anything, and the banner reports the new failure if it fails again.
  const retryFirstTurn = useCallback(() => {
    if (sendFailure === null) return;
    const { sessionId, text } = sendFailure;
    setSendFailure(null);
    api.postMessage(sessionId, text).catch((error: unknown) => {
      setSendFailure({ sessionId, text, error: failureMessage(error) });
    });
  }, [api, sendFailure]);

  const sendFailureBanner =
    sendFailure === null ? null : (
      <div className="first-turn-toast" role="alert" data-testid="first-turn-failure">
        <p className="first-turn-toast-text">{t('第一句话没发出去：{v1}', { v1: sendFailure.error })}</p>
        <div className="first-turn-toast-actions">
          <button type="button" className="button button-primary" onClick={retryFirstTurn}>
            {t('重发')}
          </button>
          <button type="button" className="link-button" onClick={() => setSendFailure(null)}>
            {t('知道了')}
          </button>
        </div>
      </div>
    );

  const searchMessages = useCallback((query: string) => api.searchAll(query, 12), [api]);
  // A new session's workspace has to be a real path, and a browser never learns
  // one. The server opens the platform's chooser on this machine; the polling
  // loop lives in api/workspace/pick.ts so this callback is just "ask and wait".
  const pickWorkspace = useCallback(
    (start: string) => pickWorkspaceFolder(start, api),
    [api],
  );

  // The folder the next session will run in. It lives here, not in the new
  // session form, because it belongs to the column that lists conversations:
  // this is the one place the app says "everything you start from here runs in
  // this folder". The picker is the source of truth because a browser cannot
  // name a directory — see api/workspace/pick.ts.
  const [workspace, setWorkspace] = useState(() =>
    prefs.newSession.rememberWorkspace ? prefs.newSession.lastWorkspace : '',
  );
  const [workspacePicking, setWorkspacePicking] = useState(false);
  const [workspaceError, setWorkspaceError] = useState<string | null>(null);
  // Nothing remembered yet (the "remember" preference is off, or this is a fresh
  // browser): start from the folder of the newest conversation once, so the chip
  // answers "where am I" instead of asking before it can answer. It is only a
  // starting value — the chip shows it, and one click replaces it.
  const workspaceSeeded = useRef(false);
  useEffect(() => {
    if (workspaceSeeded.current) return;
    if (workspace !== '') {
      workspaceSeeded.current = true;
      return;
    }
    const recent = sessions.find((session) => session.workspace !== '')?.workspace;
    if (recent === undefined || recent === '') return;
    workspaceSeeded.current = true;
    setWorkspace(recent);
  }, [sessions, workspace]);
  const chooseWorkspace = useCallback(async (): Promise<string | null> => {
    if (workspacePicking) return null;
    setWorkspacePicking(true);
    setWorkspaceError(null);
    try {
      const path = await pickWorkspace(workspace);
      if (path === null || path === '') return null; // a cancel keeps the old folder
      setWorkspace(path);
      preferences.rememberWorkspaceFolder(path);
      return path;
    } catch (error: unknown) {
      setWorkspaceError(error instanceof Error ? error.message : String(error));
      return null;
    } finally {
      setWorkspacePicking(false);
    }
  }, [pickWorkspace, preferences, workspace, workspacePicking]);

  // 文件夹优先：左栏某个文件夹上的「+」先把它设成当前工作区，再回到新会话页。
  // 新会话页因此带着明确的文件夹上下文，而不是让读者在两个地方各选一次。
  const newSessionIn = useCallback(
    (path: string) => {
      if (path.trim() !== '') {
        setWorkspace(path);
        preferences.rememberWorkspaceFolder(path);
      }
      back();
    },
    [back, preferences],
  );

  // 「更新」不自己实现下载/比对：新开一个创造模式会话，把插件名、上游链接和
  // 安装目录交给 agent，由它去链接里看新版并适配插件协议。这里只负责建会话、
  // 发第一条消息，和「新会话页提交」走同一条路径。
  const updatePlugin = useCallback(
    async (plugin: PluginInfo): Promise<string | null> => {
      const homepage = (plugin.homepage ?? '').trim();
      if (!/^https?:\/\//i.test(homepage)) {
        return t('这个插件没有上游项目链接，无法从链接更新。');
      }
      const targetWorkspace = workspace.trim();
      if (targetWorkspace === '') {
        return t('请先回到新会话页选择工作区，再让 agent 更新插件。');
      }
      if (workbenches.bySlug('creator') === null) {
        return t('当前没有可用的创造模式（creator），无法创建更新会话。');
      }
      const installPath =
        plugin.path !== undefined && plugin.path.trim() !== ''
          ? plugin.path.trim()
          : '（未提供安装路径）';
      const prompt = [
        `请帮我更新插件 \`${plugin.id}\`（当前版本 ${plugin.version || '未知'}）。`,
        `- 上游项目页：${homepage}`,
        `- 当前安装目录：${installPath}`,
        '- 先访问上游项目页，确认有没有新版本或新改动，并与当前插件对比。',
        '- 如果有更新，请按当前宿主的插件协议适配后写入安装目录；如果当前工作区里另有该插件的源码目录，也同步过去。',
        '- 不要改宿主内核；改完按创造模式的热更新流程验证（plugin doctor/list/call 和界面面板）。',
        '- 如果上游没有值得更新的变化，直接告诉我原因。',
      ].join('\n');
      const answer = await workbenches.create({
        workspace: targetWorkspace,
        workbench: 'creator',
      });
      if (answer === null) {
        return workbenches.getSnapshot().createError ?? t('创建更新会话失败');
      }
      preferences.rememberWorkspace(targetWorkspace);
      preferences.rememberWorkspaceFolder(targetWorkspace);
      reloadSessions();
      open(answer.session.id);
      api.postMessage(answer.session.id, prompt).catch((error: unknown) =>
        setSendFailure({
          sessionId: answer.session.id,
          text: prompt,
          error: failureMessage(error),
        }),
      );
      return null;
    },
    [api, open, preferences, reloadSessions, workbenches, workspace],
  );

  // 只摘掉左栏的登记，不碰磁盘、也不删除会话。目录下的会话会落到「未分组」；
  // 重新打开该目录时会重新登记，并把原来的会话收回来。
  const forgetWorkspace = useCallback(
    (path: string) => {
      preferences.forgetWorkspaceFolder(path);
      setWorkspace((current) => (current === path ? '' : current));
    },
    [preferences],
  );

  // --- frame geometry -------------------------------------------------------
  const [viewport, setViewport] = useState(() => window.innerWidth);
  useEffect(() => {
    const onResize = (): void => setViewport(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => {
      window.removeEventListener('resize', onResize);
    };
  }, []);

  const [collapsed, setCollapsed] = useState(() => window.innerWidth < SIDEBAR_AUTO_COLLAPSE);
  const [sidebarWidth, setSidebarWidth] = useState(SIDEBAR_DEFAULT);
  const [rightWidth, setRightWidth] = useState(() =>
    readRightWidth(Math.max(RIGHTBAR_MIN, Math.round(window.innerWidth * RIGHTBAR_DEFAULT_RATIO))),
  );
  // 拖拽会连续发出几十个 width；等它停 250ms 再写一次，避免每个像素都落盘。
  useEffect(() => {
    const timer = window.setTimeout(() => writeRightWidth(rightWidth), 250);
    return () => {
      window.clearTimeout(timer);
    };
  }, [rightWidth]);
  const [filesSlot, setFilesSlot] = useState<HTMLElement | null>(null);
  const [planSlot, setPlanSlot] = useState<HTMLElement | null>(null);
  const [planSummarySlot, setPlanSummarySlot] = useState<HTMLElement | null>(null);
  const [detailsSlot, setDetailsSlot] = useState<HTMLElement | null>(null);
  const wide = useWideLayout();

  // Auto-collapse is applied when the window crosses the breakpoint, not on
  // every resize: above it the operator's own choice stands, and below it a
  // manual re-expand survives until the window crosses back.
  const wasNarrow = useRef<boolean | null>(null);
  useEffect(() => {
    if (viewport === 0) return;
    const narrow = viewport < SIDEBAR_AUTO_COLLAPSE;
    if (wasNarrow.current === narrow) return;
    wasNarrow.current = narrow;
    setCollapsed(narrow);
  }, [viewport]);
  // A manual collapse or re-expand is just the state; the automatic rule above
  // only fires when the window crosses the breakpoint, so the choice survives
  // every resize that stays on the same side of it.
  const onCollapsedChange = useCallback((next: boolean) => {
    setCollapsed(next);
  }, []);

  // --- 右栏停靠套件 ---------------------------------------------------------
  // 每会话一份停靠状态（开/关、当前页、全屏）。放在 App 而不是 SessionView：
  // 换会话时 SessionView 会按 key 重挂载，而「这个会话的右栏开着哪一页」要活过那次重挂载。
  const docks = useMemo(() => new DockStore(), []);
  // 操作者亲手开/关/切过的会话记在这里。DockStore.applyPack 只在第一次见到一个会话时
  // 按包开页，而「第一次」是按调用顺序算的：如果详情还没读回来人就先点了开关，
  // 那次点击就已经是选择了，包不该再把它盖回去。所以这里自己记住谁被碰过。
  const dockTouched = useRef<Set<string>>(new Set());
  const sessionId = viewRoute.name === 'session' ? viewRoute.id : '';
  // 原生插件的 ctx.remote.workspaceFiles 跟随当前会话；首页/设置页没有活动会话。
  useEffect(() => {
    pluginRuntime.setActiveSession(sessionId);
  }, [sessionId]);
  const subscribeDock = useCallback((listener: () => void) => docks.subscribe(listener), [docks]);
  const readDock = useCallback(() => docks.getSnapshot(sessionId), [docks, sessionId]);
  const dock = useSyncExternalStore(subscribeDock, readDock, readDock);

  // 宽屏的右栏状态由 DockStore 记住；窄屏的滑出层是一次本地决定，不写进
  // 持久化状态。否则在手机上打开过一次，回到宽屏或下次进来都会自己弹开。
  // 挂载是另一件事：第一次打开之前不挂载右栏，避免窄屏首屏白跑一个 Monaco。
  const [compactDockOpen, setCompactDockOpen] = useState(false);
  const [dockMounted, setDockMounted] = useState(wide);
  useEffect(() => {
    setCompactDockOpen(false);
    setDockMounted(wide);
  }, [sessionId]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (wide) setDockMounted(true);
  }, [wide]);
  // 原生插件 ctx.sidebarRight.openTab/closeTab 通过窗口事件请求宿主开/关右栏。
  useEffect(() => {
    const onOpenTab = (event: Event): void => {
      const detail = (event as CustomEvent<{ tab?: unknown }>).detail;
      const tab = detail?.tab;
      if (typeof tab !== 'string' || !isDockTab(tab) || !tab.startsWith('plugin:')) return;
      if (sessionId === '') return;
      dockTouched.current.add(sessionId);
      setDockMounted(true);
      if (wide) docks.setOpen(sessionId, true);
      else setCompactDockOpen(true);
      docks.setActive(sessionId, tab);
    };
    const onCloseTab = (event: Event): void => {
      if (sessionId === '') return;
      const detail = (event as CustomEvent<{ tab?: unknown }>).detail;
      const tab = detail?.tab;
      if (typeof tab === 'string' && tab !== dock.active) return;
      dockTouched.current.add(sessionId);
      if (!wide) {
        setCompactDockOpen(false);
        return;
      }
      if (dock.fullscreen) docks.setFullscreen(sessionId, false);
      docks.setOpen(sessionId, false);
    };
    window.addEventListener('h-agent:open-dock-tab', onOpenTab);
    window.addEventListener('h-agent:close-dock-tab', onCloseTab);
    return () => {
      window.removeEventListener('h-agent:open-dock-tab', onOpenTab);
      window.removeEventListener('h-agent:close-dock-tab', onCloseTab);
    };
  }, [docks, sessionId, wide, dock.active, dock.fullscreen]);

  // 会话列表里没有 workbench 字段，详情读回来才知道它跑在哪个包下，所以由 SessionView 报上来。
  // 报上来之后才按包的 dock 自动开页——这是「声明」而不是「猜测」：coding 声明 files，
  // writing 声明 manuscript；general 声明 none，桌面端就保持收起，对话优先。
  const [allowedTabs, setAllowedTabs] = useState<readonly DockTab[]>([
    'files',
    'plan',
    'terminal',
    'browser',
    'desktop',
  ]);
  // 包详情回来之前，持久化恢复的页签可能不在上面那组默认页里（写作包的「手稿」）。
  // 先把当前页临时放回列表，等包真正报上来再按它收敛；否则 DockPanel 的纠偏会
  // 在包到达前把读者存的页签改成「工作区」，持久化等于没做。
  const [knownSession, setKnownSession] = useState<string | null>(null);
  const onWorkbenchKnown = useCallback(
    (slug: string | null) => {
      if (sessionId === '' || slug === null) return;
      const pack = workbenches.bySlug(slug);
      if (pack === null || pack === undefined) return;
      setKnownSession(sessionId);
      const tabs = pack.tabs.filter((tab): tab is DockTab =>
        (KNOWN_DOCK_TABS as readonly string[]).includes(tab),
      );
      const declared = tabs.length > 0 ? tabs : (['files'] as const);
      // 计划与浏览器不依赖包声明：计划读会话日志，浏览器是读者的预览面。
      setAllowedTabs(withGlobalDockTabs(declared));
      if (!dockTouched.current.has(sessionId)) {
        // 对话优先：声明了 dock 的包按它开；声明 none 的包（general）保持
        // 收起，右栏只在读者点工作区/文件/终端/改动时按需展开。以前的
        // 「空文件树也比收起更诚实」会让一个空右栏占掉一半宽度，把对话
        // 挤成窄栏；这里不再替读者做那个决定。
        docks.applyPack(sessionId, pack);
      }
    },
    [sessionId, workbenches, docks],
  );

  // 包到达前，把持久化恢复的当前页临时并入可见集合；包一到就回到它声明的顺序，
  // 此时若当前页仍不在声明里，DockPanel 的纠偏才会生效。knownSession 按会话 id
  // 比较，换会话时立即回到「未知道」，不需要额外的 reset effect。
  const tabsForPanel = useMemo(() => {
    if (sessionId === '' || knownSession === sessionId) return allowedTabs;
    if (allowedTabs.includes(dock.active)) return allowedTabs;
    return [...allowedTabs, dock.active];
  }, [allowedTabs, dock.active, knownSession, sessionId]);

  // 右列是一条轨道不是一个盒子：会话路由下它一直渲染，轨道 0px 宽时里面的 portal 目标
  // 也还挂着。卸载它会把每个打开的编辑器标签和未保存的草稿一起扔掉。窄屏则等到
  // 第一次打开再挂载：滑出层收起时仍然保留里面的草稿。
  const dockOpen = viewRoute.name === 'session' && (wide ? dock.open : compactDockOpen);
  const dockOverlay = viewRoute.name === 'session' && !wide;
  const dockVisible = dockOpen;
  const effectiveRight = wide && dockOpen ? rightWidth : 0;
  const closeRight = useCallback(() => {
    if (sessionId === '') return;
    dockTouched.current.add(sessionId);
    if (!wide) {
      setCompactDockOpen(false);
      return;
    }
    // 收起右栏时顺带退出全屏：否则下一次打开会直接占满整个窗口，
    // 而且持久化只记 open / active，不该让一个瞬态状态活成默认。
    if (dock.fullscreen) docks.setFullscreen(sessionId, false);
    docks.setOpen(sessionId, false);
  }, [docks, sessionId, dock.fullscreen, wide]);
  const toggleRight = useCallback(() => {
    if (sessionId === '') return;
    dockTouched.current.add(sessionId);
    if (!wide) {
      setDockMounted(true);
      setCompactDockOpen((open) => !open);
      return;
    }
    const next = !dock.open;
    // 收起右栏时顺带退出全屏：否则下一次打开会直接占满整个窗口，
    // 而且持久化只记 open / active，不该让一个瞬态状态活成默认。
    if (!next && dock.fullscreen) docks.setFullscreen(sessionId, false);
    docks.setOpen(sessionId, next);
  }, [docks, sessionId, dock.open, dock.fullscreen, wide]);

  const toggleSidebar = useCallback(() => {
    onCollapsedChange(!collapsed);
  }, [onCollapsedChange, collapsed]);

  const openPlanPanel = useCallback(() => {
    if (sessionId === '') return;
    dockTouched.current.add(sessionId);
    if (wide) {
      docks.setOpen(sessionId, true);
    } else {
      setDockMounted(true);
      setCompactDockOpen(true);
    }
    docks.setActive(sessionId, 'plan');
    // The strip disappears with the switch; put focus on the tab it opened
    // instead of dropping it on <body>.
    window.setTimeout(() => {
      document.getElementById('dock-tab-plan')?.focus();
    }, 0);
  }, [docks, sessionId, wide]);

  // 会话头「详情」是这组面板的新入口：它不再蹲在对话底部，而是右栏的一页。
  // 窄屏走滑出层，宽屏就展开轨道；焦点落在页签上，不丢在 body。
  const openDetailsPanel = useCallback(() => {
    if (sessionId === '') return;
    dockTouched.current.add(sessionId);
    if (wide) {
      docks.setOpen(sessionId, true);
    } else {
      setDockMounted(true);
      setCompactDockOpen(true);
    }
    docks.setActive(sessionId, 'details');
    window.setTimeout(() => {
      document.getElementById('dock-tab-details')?.focus();
    }, 0);
  }, [docks, sessionId, wide]);

  const openChangesPanel = useCallback(() => {
    if (sessionId === '') return;
    // The reader asked for the per-turn list from the chat footer: open the
    // track if it was closed and make sure the files page is the one that will
    // carry it. Workbench itself switches the centre pane to the per-turn view
    // on the request counter.
    dockTouched.current.add(sessionId);
    if (wide) {
      docks.setOpen(sessionId, true);
    } else {
      setDockMounted(true);
      setCompactDockOpen(true);
    }
    docks.setActive(sessionId, 'files');
  }, [docks, sessionId, wide]);

  // 聊天正文里的链接：只有偏好是“内置浏览器”时才接管；否则返回 false，
  // Markdown 继续走原来的新标签页。nonce 让已经挂着的 BrowserPanel 重挂载，
  // 这样它会从 writeBrowserUrl 读到的就是刚点的那一条。
  const [browserNonce, setBrowserNonce] = useState(0);
  const openExternalLink = useCallback((url: string): boolean => {
    if (sessionId === '' || preferences.getSnapshot().linkOpening !== 'sidebar') return false;
    dockTouched.current.add(sessionId);
    if (wide) {
      docks.setOpen(sessionId, true);
    } else {
      setDockMounted(true);
      setCompactDockOpen(true);
    }
    writeBrowserUrl(sessionId, url);
    setBrowserNonce((nonce) => nonce + 1);
    docks.setActive(sessionId, 'browser');
    window.setTimeout(() => {
      document.getElementById('dock-tab-browser')?.focus();
    }, 0);
    return true;
  }, [docks, preferences, sessionId, wide]);

  const loadArtifact = useCallback((path: string) => readFile(sessionId, path), [sessionId]);

  const workspaces = useMemo(() => {
    const removed = new Set(prefs.removedWorkspaceFolders);
    const seen: string[] = [];
    const add = (path: string): void => {
      const trimmed = path.trim();
      if (trimmed !== '' && !removed.has(trimmed) && !seen.includes(trimmed)) seen.push(trimmed);
    };
    // 登记的目录先排：空工作区也要在左栏留下，直到用户明确移除。
    for (const path of prefs.workspaceFolders) add(path);
    add(workspace);
    for (const session of sessions) add(session.workspace);
    return seen;
  }, [prefs.workspaceFolders, prefs.removedWorkspaceFolders, sessions, workspace]);
  // The page preselects general because that is the documented process default
  // (docs/decisions/15-workbenches.md). It is a starting choice, not a claim about the
  // server: the create request always names the pack the operator picked.
  const defaultSlug = wb.packs.some((pack) => pack.slug === 'general')
    ? 'general'
    : (wb.packs[0]?.slug ?? '');

  // 宿主设置弹层与 #/settings 路由共用同一层样式和懒加载边界，只有回调和
  // 插件更新的注入不同。
  const settingsSurface = (onBack: () => void, onUpdatePlugin?: typeof updatePlugin) => (
    <div className="morrow-root mo-settings-theme">
      <Suspense
        fallback={
          <div className="approval-backdrop" role="status">
            <p className="muted">{t('ui.f950213ab7')}</p>
          </div>
        }
      >
        <SettingsPageLazy
          packs={wb.packs}
          packsError={wb.loaded ? null : wb.error}
          onRetryPacks={() => workbenches.refresh()}
          onOpenShortcuts={() => setShortcutsOpen(true)}
          approvals={wb.approvals}
          defaultApprove={wb.defaultApprove}
          {...(onUpdatePlugin === undefined ? {} : { onUpdatePlugin })}
          onBack={onBack}
        />
      </Suspense>
    </div>
  );

  if (route.name === 'share') {
    return (
      <Suspense fallback={<div className="morrow-loading" role="status">{t('正在加载…')}</div>}>
        <SharePageLazy token={route.token} />
      </Suspense>
    );
  }

  if (route.name === 'host') {
    return (
      <>
        {sendFailureBanner}
        <Suspense fallback={<div className="morrow-loading" role="status">{t('正在加载…')}</div>}>
          <MorrowHostPage
            onLeave={back}
            onOpenSettings={() => setHostSettingsOpen(true)}
            onNewSession={back}
            onNewSessionIn={newSessionIn}
            workspaces={workspaces}
            workspaceTitles={prefs.workspaceTitles}
            removedWorkspaces={prefs.removedWorkspaceFolders}
            workspace={workspace}
            onPickWorkspace={chooseWorkspace}
            onRemoveWorkspace={forgetWorkspace}
            onRenameWorkspace={preferences.renameWorkspaceFolder}
            sidebarGroupBy={prefs.sidebarGroupBy}
            onSidebarGroupBy={preferences.setSidebarGroupBy}
            sidebarArchived={prefs.sidebarArchived}
            onSidebarArchived={preferences.setSidebarArchived}
            pins={pins}
            onTogglePin={togglePin}
            workspacePicking={workspacePicking}
            workspaceError={workspaceError}
            version={version}
          />
        </Suspense>
        {hostSettingsOpen ? (
          // 宿主自己的设置弹层：不切 #/settings，所以底下的宿主、对话、终端
          // 都还在原位；关掉后只收起这一层，不重新拉一次会话。
          settingsSurface(() => setHostSettingsOpen(false))
        ) : null}
        {shortcutsOpen ? (
          <Suspense fallback={null}>
            <ShortcutsDialogLazy open onClose={() => setShortcutsOpen(false)} />
          </Suspense>
        ) : null}
      </>
    );
  }

  return (
    <div className="app">
      <OnboardingWizard client={api} />
      {authRefused && token === '' && (
        <p className="banner banner-warn" role="status">{t('ui.e4ff85b198')}<code>?token=&lt;token&gt;</code>{t('ui.a607085841')}</p>
      )}
      {sendFailureBanner}
      <div className="app-frame">
        <AppFrame
          key={locale}
          collapsed={collapsed}
          onCollapsedChange={onCollapsedChange}
          sidebarWidth={sidebarWidth}
          onSidebarWidthChange={setSidebarWidth}
          rightWidth={effectiveRight}
          onRightWidthChange={setRightWidth}
          rightFullscreen={viewRoute.name === 'session' && dock.fullscreen}
          rightOverlay={dockOverlay}
          rightOverlayOpen={dockOpen}
          onRightOverlayClose={closeRight}
          sidebar={
            <Sidebar
              collapsed={collapsed}
              sessions={sessions}
              activeId={viewRoute.name === 'session' ? viewRoute.id : null}
              loading={sessionsLoading}
              error={sessionsError}
              onOpen={open}
              onNew={back}
              onNewInWorkspace={newSessionIn}
              onSettings={settings}
              onRetry={reloadSessions}
              onToggleCollapsed={() => onCollapsedChange(!collapsed)}
              version={version}
              pins={pins}
              onTogglePin={togglePin}
              onArchive={archiveOne}
              onArchiveMany={archiveMany}
              onDelete={deleteOne}
              hasMore={nextCursor !== null}
              loadingMore={loadingMore}
              onLoadMore={loadMoreSessions}
              workspace={workspace}
              workspaces={workspaces}
              workspacePicking={workspacePicking}
              workspaceError={workspaceError}
              onPickWorkspace={chooseWorkspace}
              onChooseWorkspace={setWorkspace}
            />
          }
          right={
            viewRoute.name === 'session' && dockMounted ? (
              <DockPanel
                sessionId={viewRoute.id}
                tabs={tabsForPanel}
                active={dock.active}
                overlay={!wide}
                onActiveChange={(next) => {
                  dockTouched.current.add(viewRoute.id);
                  docks.setActive(viewRoute.id, next);
                }}
                fullscreen={dock.fullscreen}
                onFullscreenChange={(next) => {
                  dockTouched.current.add(viewRoute.id);
                  docks.setFullscreen(viewRoute.id, next);
                }}
                onClose={closeRight}
                files={<div className="dock-files-slot" ref={setFilesSlot} />}
                plan={<div className="dock-plan-slot" ref={setPlanSlot} />}
                presents={
                  <Presents
                    load={() => api.presents()}
                    workspace={
                      sessions.find((session) => session.id === viewRoute.id)?.workspace ?? undefined
                    }
                    loadFile={loadArtifact}
                    onOpen={(path) => {
                      dockTouched.current.add(viewRoute.id);
                      docks.setOpen(viewRoute.id, true);
                      docks.setActive(viewRoute.id, 'files');
                      return openInWorkbench({ sessionId: viewRoute.id, path });
                    }}
                  />
                }
                details={<div className="dock-details-slot" ref={setDetailsSlot} />}
                planSummary={<div className="dock-plan-summary-slot" ref={setPlanSummarySlot} />}
                // 两个都按会话 id 加 key：它们各自持有 WS 连接与 store，换会话必须重挂载，
                // 否则新会话会接着用上一个会话的终端和手稿目录。
                terminal={
                  <TerminalPanel
                    key={viewRoute.id}
                    sessionId={viewRoute.id}
                    {...(terminalStore === null ? {} : { store: terminalStore })}
                  />
                }
                manuscript={<ManuscriptPage key={viewRoute.id} sessionId={viewRoute.id} />}
                browser={<BrowserPanel key={`${viewRoute.id}:${String(browserNonce)}`} sessionId={viewRoute.id} />}
                desktop={<DesktopPanel api={api} />}
              />
            ) : null
          }
        >
          {viewRoute.name === 'plugin' ? (
            <PluginPageView
              key={`${viewRoute.plugin}/${viewRoute.page}/${viewRoute.subpath}`}
              plugin={viewRoute.plugin}
              page={viewRoute.page}
              subpath={viewRoute.subpath}
            />
          ) : viewRoute.name === 'session' ? (
            <SessionView
              key={viewRoute.id}
              api={api}
              sessionId={viewRoute.id}
              token={token}
              {...(baseUrl === undefined ? {} : { baseUrl })}
              onBack={back}
              onForked={open}
              workbenches={workbenches}
              rightOpen={dockVisible}
              onToggleRight={toggleRight}
              filesSlot={filesSlot}
              {...(terminalStore === null ? {} : { terminalStore })}
              planSlot={planSlot}
              planSummarySlot={planSummarySlot}
              detailsSlot={detailsSlot}
              onOpenDetails={openDetailsPanel}
              onOpenHost={openHost}
              onOpenPlan={openPlanPanel}
              onOpenChanges={openChangesPanel}
              onOpenExternalLink={openExternalLink}
              onWorkbenchKnown={onWorkbenchKnown}
            />
          ) : (
            <NewSessionPage
              packs={wb.packs}
              approvals={wb.approvals}
              defaultApprove={wb.defaultApprove}
              loading={wb.loading}
              error={wb.error}
              creating={wb.creating}
              createError={wb.createError}
              workspace={workspace}
              workspaces={workspaces}
              onPickWorkspace={chooseWorkspace}
              workspacePicking={workspacePicking}
              workspaceError={workspaceError}
              onChooseWorkspace={setWorkspace}
              defaultSlug={defaultSlug}
              presets={allPresets}
              defaultPresetId={presets.defaultId}
              defaults={prefs.newSession}
              modelApi={api}
              onCreate={create}
              onRetry={() => workbenches.refresh()}
            />
          )}
        </AppFrame>
      </div>
      {route.name === 'settings' ? (
        // fallback 不能借用 settings-* 的类：settings.css 跟着组件一起在动态 chunk 里，
        // 首帧它还没到，那样会先画出一个没有遮罩的裸边框，然后被真正的弹窗顶掉——正好
        // 是一次闪。这里复用首屏已有的 .approval-backdrop（同一个 --scrim 遮罩、同样铺满
        // 窗口）与 .muted 说明字：读者看到的是遮罩先落、对话框随后放上去，没有空白帧。
        settingsSurface(closeSettings, updatePlugin)
      ) : null}
      <QuotaNoticeHost
        useNotice={useQuotaNotice}
        dismissNotice={dismissNotice}
        keepNoticeOpen={keepNoticeOpen}
        renderSlotChain={(_key, _owner, options) => options.fallback}
        t={t}
      />
      {commandOpen ? (
        <Suspense fallback={null}>
          <CommandPaletteLazy
            open
            sessions={sessions}
            activeId={routeSessionId}
            onClose={() => setCommandOpen(false)}
            onOpenSession={open}
            onNew={back}
            onSettings={settings}
            onOpenHost={openHost}
            onToggleSidebar={toggleSidebar}
            onOpenPlan={openPlanPanel}
            onOpenChanges={openChangesPanel}
            onOpenShortcuts={() => setShortcutsOpen(true)}
            searchAll={searchMessages}
          />
        </Suspense>
      ) : null}
      {shortcutsOpen ? (
        <Suspense fallback={null}>
          <ShortcutsDialogLazy open onClose={() => setShortcutsOpen(false)} />
        </Suspense>
      ) : null}
    </div>
  );
}