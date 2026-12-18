// #/host —— 可停靠工作台宿主的真实入口。
//
// 与 #/morrow 预览的区别：宿主壳固定左栏会话/中列对话，右栏和底栏是面板；
// 数据源仍走同一条 useAgentModel，不新写一套 store。
//
// demo 路由（没有 source=h）只用于看壳：改名/归档/删除都只改
// 本地模型，不假装写过日志；真实路由的发送、停止、改名、归档、删除都落到
// SessionStore。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { JSX } from 'react';
import { AgentClient, captureToken } from '../../api/core/client';
import { MorrowHostShell, type HostRetryPrompt } from './MorrowHostShell';
import { CONTINUE_TURN_PROMPT_KEY } from '../../components/session/RetryTurnBanner';
import { dismissedTurn, dismissTurn } from '../../state/session/attention';
import { DEMO_PRIMARY_ID, demoModel } from '../shared/demo';
import { useAgentModel } from '../shared/agentAdapter';
import type { MorrowShellModel } from '../shared/types';
import { t as ui } from '../../i18n';
import {
  openHostDemoSessionHash,
  openHostLiveSessionHash,
  readMorrowQuery,
  type MorrowQuery,
} from './previewRoute';
// 宿主块只拉自己的样式；共享 token/字体仍由 morrow.css 统一提供。
import './morrow.css';
import '../shared/fonts';

export interface MorrowHostPageProps {
  onLeave: () => void;
  onOpenSettings: () => void;
  /** 新会话仍由 App 接管（真实路由要建日志）。 */
  onNewSession: () => void;
  /** 在指定文件夹里新建；App 会把它设为全局工作区再交给新会话页。 */
  onNewSessionIn?: (workspace: string) => void;
  workspaces?: string[];
  workspaceTitles?: Readonly<Record<string, string>>;
  removedWorkspaces?: readonly string[];
  workspace?: string;
  onPickWorkspace?: () => Promise<string | null>;
  onRemoveWorkspace?: (path: string) => void;
  onRenameWorkspace?: (path: string, title: string) => void;
  sidebarGroupBy?: import('../../state/preferences/preferences').SidebarGroupBy;
  onSidebarGroupBy?: (mode: import('../../state/preferences/preferences').SidebarGroupBy) => void;
  sidebarArchived?: import('../../state/preferences/preferences').SidebarArchived;
  onSidebarArchived?: (mode: import('../../state/preferences/preferences').SidebarArchived) => void;
  pins?: ReadonlySet<string>;
  onTogglePin?: (id: string) => void;
  workspacePicking?: boolean;
  workspaceError?: string | null;
  /** `/healthz` 报的版本。空串表示没读到，侧栏就不画版本号。 */
  version?: string;
}

export function MorrowHostPage({
  onLeave,
  onOpenSettings,
  onNewSession,
  onNewSessionIn,
  workspaces = [],
  workspaceTitles,
  removedWorkspaces,
  workspace = '',
  onPickWorkspace,
  onRemoveWorkspace,
  onRenameWorkspace,
  sidebarGroupBy,
  onSidebarGroupBy,
  sidebarArchived,
  onSidebarArchived,
  pins,
  onTogglePin,
  workspacePicking = false,
  workspaceError = null,
  version = '',
}: MorrowHostPageProps): JSX.Element {
  const [query, setQuery] = useState<MorrowQuery>(readMorrowQuery);
  const [autoSessionDone, setAutoSessionDone] = useState(false);
  const [demoTitle, setDemoTitle] = useState<string | null>(null);
  const [demoArchived, setDemoArchived] = useState(false);
  const [demoDeleted, setDemoDeleted] = useState<string | null>(null);
  const [dismissed, setDismissed] = useState<number | null>(() =>
    query.source === 'h' && query.session !== null ? dismissedTurn(query.session) : null,
  );
  const [retryBusy, setRetryBusy] = useState<'continue' | 'retry' | null>(null);
  const retryBusyRef = useRef(false);

  // #/host 不带参数时先找最近一条真实会话：宿主是工作台，不该默认拿一份
  // demo fixture 冒充当前工作。没有 token、没有会话或请求失败时才落回 demo。
  // 想明确看 demo 用 #/host?s=<demo-id>。
  const autoSession =
    !autoSessionDone &&
    query.source === 'demo' &&
    query.demo === null &&
    !window.location.hash.includes('source=');

  useEffect(() => {
    if (!autoSession) return undefined;
    let live = true;
    const api = new AgentClient({ token: captureToken() });
    api.listSessions().then(
      (page) => {
        if (!live) return;
        const chosen = page.sessions.find((session) => (session.turns ?? 0) > 0) ?? page.sessions[0];
        if (chosen === undefined) {
          setAutoSessionDone(true);
          return;
        }
        const base = window.location.href.split('#')[0];
        window.location.replace(
          `${base}#/host?source=h&session=${encodeURIComponent(chosen.id)}`,
        );
        // Replace the hash and the in-memory query together. Waiting for the
        // hashchange event leaves one render where the hash already says
        // `source=h` (so autoSession is false) while the query state still
        // points at the demo fixture, which makes panels fetch demo-morrow.
        setQuery({ source: 'h', session: chosen.id, demo: null });
      },
      () => {
        if (live) setAutoSessionDone(true);
      },
    );
    return () => {
      live = false;
    };
  }, [autoSession]);

  useEffect(() => {
    const onHashChange = (): void => {
      setQuery(readMorrowQuery());
      setAutoSessionDone(false);
    };
    window.addEventListener('hashchange', onHashChange);
    return () => window.removeEventListener('hashchange', onHashChange);
  }, []);

  const demo = useMemo(() => demoModel(query.demo ?? DEMO_PRIMARY_ID), [query.demo]);
  const live = useAgentModel(query.source === 'h' ? query.session : null, version);
  const base = live ?? demo;
  const activeSessionId = query.source === 'h' ? query.session : null;
  // While a live session is still loading the shell paints the demo fixture
  // for its chrome, but panels must never fetch API routes for the demo id:
  // scope the model to the real session id as soon as one is requested.
  const scopedBase =
    activeSessionId === null || base.activeSessionId === activeSessionId
      ? base
      : { ...base, activeSessionId };

  // 失败回合的「放弃」只记在这台浏览器上；换会话必须重新读一遍，否则上一个
  // 会话的号会误伤这个会话同号的失败轮。
  useEffect(() => {
    setDismissed(activeSessionId === null ? null : dismissedTurn(activeSessionId));
    setRetryBusy(null);
    retryBusyRef.current = false;
  }, [activeSessionId]);

  const model: MorrowShellModel =
    demoTitle === null
      ? scopedBase
      : {
          ...scopedBase,
          title: demoTitle,
          sessions: scopedBase.sessions.map((session) =>
            session.id === scopedBase.activeSessionId ? { ...session, title: demoTitle } : session,
          ),
        };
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

  const onOpenSession = useCallback(
    (id: string) => {
      if (query.source === 'h') openHostLiveSessionHash(id);
      else openHostDemoSessionHash(id);
    },
    [query.source],
  );

  const onSend = useCallback(
    async (text: string): Promise<boolean> => {
      if (query.source !== 'h') return true;
      return live?.send(text) ?? false;
    },
    [query.source, live],
  );

  const onSendRich = useCallback(
    async (
      text: string,
      attachments: readonly import('../../api/core/client').OutgoingAttachment[],
      plan: boolean,
    ): Promise<boolean> => {
      if (query.source !== 'h') return true;
      return live?.sendMessage(text, attachments, plan) ?? false;
    },
    [query.source, live],
  );

  const onStop = useCallback(async (): Promise<boolean> => (live?.stop() ?? false), [live]);

  const retryTarget = live?.failedTurn ?? null;
  const visibleRetry = retryTarget !== null && retryTarget.turn !== dismissed ? retryTarget : null;

  const runRetryAction = useCallback(
    async (kind: 'continue' | 'retry', action: () => Promise<boolean>): Promise<void> => {
      if (retryBusyRef.current) return;
      retryBusyRef.current = true;
      setRetryBusy(kind);
      try {
        await action();
      } finally {
        retryBusyRef.current = false;
        setRetryBusy(null);
      }
    },
    [],
  );

  const onContinueFailedTurn = useCallback(() => {
    void runRetryAction('continue', () => live?.send(ui(CONTINUE_TURN_PROMPT_KEY)) ?? Promise.resolve(false));
  }, [live, runRetryAction]);

  const onRetryFailedTurn = useCallback(() => {
    void runRetryAction('retry', () => live?.retryLastTurn() ?? Promise.resolve(false));
  }, [live, runRetryAction]);

  const onAbandonFailedTurn = useCallback(() => {
    if (activeSessionId === null || visibleRetry === null) return;
    dismissTurn(activeSessionId, visibleRetry.turn);
    setDismissed(visibleRetry.turn);
  }, [activeSessionId, visibleRetry]);

  const retryPrompt: HostRetryPrompt | null =
    visibleRetry === null
      ? null
      : {
          target: visibleRetry,
          busy: retryBusy,
          onContinue: onContinueFailedTurn,
          onRetry: onRetryFailedTurn,
          onAbandon: onAbandonFailedTurn,
        };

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

  if (autoSession) {
    return <div className="morrow-loading" role="status">{ui('morrow.host.loading')}</div>;
  }

  return (
    <MorrowHostShell
      model={shown}
      variant="board"
      onNewSession={onNewSession}
      {...(onNewSessionIn === undefined ? {} : { onNewSessionIn })}
      workspaces={workspaces}
      {...(workspaceTitles === undefined ? {} : { workspaceTitles })}
      {...(removedWorkspaces === undefined ? {} : { removedWorkspaces })}
      workspace={workspace}
      {...(onPickWorkspace === undefined ? {} : { onPickWorkspace })}
      {...(onRemoveWorkspace === undefined ? {} : { onRemoveWorkspace })}
      {...(onRenameWorkspace === undefined ? {} : { onRenameWorkspace })}
      {...(sidebarGroupBy === undefined ? {} : { sidebarGroupBy })}
      {...(onSidebarGroupBy === undefined ? {} : { onSidebarGroupBy })}
      {...(sidebarArchived === undefined ? {} : { sidebarArchived })}
      {...(onSidebarArchived === undefined ? {} : { onSidebarArchived })}
      {...(pins === undefined ? {} : { pins })}
      {...(onTogglePin === undefined ? {} : { onTogglePin })}
      workspacePicking={workspacePicking}
      workspaceError={workspaceError}
      onOpenSession={onOpenSession}
      onOpenSettings={onOpenSettings}
      onLeave={onLeave}
      onSend={onSend}
      onSendRich={query.source === 'h' ? onSendRich : undefined}
      onQueueMessage={live?.queueMessage}
      inboxApi={live?.inboxApi}
      inboxSessionId={activeSessionId ?? undefined}
      inboxSeq={live?.inboxSeq ?? 0}
      onSteer={live?.steer}
      modelOptions={live?.modelCatalog}
      onSelectModel={live?.selectModel}
      effort={live?.effort}
      effortSupported={live?.effortSupported}
      onSelectEffort={live?.setEffort}
      onSelectPermission={live?.selectPermission}
      onStop={onStop}
      {...(live === null ? {} : { onFork: live.forkAt, onFeedback: live.recordFeedback })}
      pendingApproval={live?.pendingApproval ?? null}
      onDecideApproval={live?.decide}
      onHoldApproval={live?.holdApproval}
      retryPrompt={retryPrompt}
      actionError={live?.actionError ?? null}
      onDismissActionError={live?.clearActionError}
      onRenameSession={onRenameSession}
      onArchiveSession={onArchiveSession}
      onDeleteSession={onDeleteSession}
    />
  );
}
