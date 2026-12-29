// 宿主里的「详情」页：把旧会话页右栏的五个分面搬进一个可停靠面板。
//
// 这不是把 SessionView 的 portal 硬塞进宿主。SessionView 仍持有自己的 store
// 与输入区；这里用同一批展示组件、同一批 GET 路由，自己读一份只读数据。
// 两边回答的是同一个问题（这个会话发生了什么），但互不依赖对方的生命周期。
//
// 团队分面在数据源提供写方法时会接线派工、停止、重跑、重试任务、入队与重新打开；
// 只注入读方法的测试/只读挂载不传写回调，TeamBoards 因而不画写控件。其他分面
// （发子代理 prompt、创建 PR）仍是纯观察面，写动作去会话页或宿主团队面板。
import { useEffect, useMemo, useState } from 'react';
import type { JSX } from 'react';
import { AgentClient, captureToken } from '../../api/core/client';
import type { CapabilityReport } from '../../api/control/capabilities';
import type { SubagentTree } from '../../api/collaboration/subagents';
import type { DeliveryReport } from '../../api/delivery/delivery';
import { CapabilityPanel } from '../../components/session/panels/CapabilityPanel';
import { SubagentPanel } from '../../components/collaboration/SubagentPanel';
import { DeliveryPanel } from '../../components/delivery/DeliveryPanel';
import { UsagePanel } from '../../components/session/UsagePanel';
import { TeamBoards } from '../../components/collaboration/TeamBoards';
import {
  SessionDetails,
  type SessionDetailSection,
} from '../../components/session/SessionDetails';

export interface MorrowHostDetailsProps {
  sessionId: string | null;
  toolNames: readonly string[];
}

/** 数据源；测试可以只注入读方法，不碰网络。写方法省略时团队分面不画写控件。 */
export type HostDetailsSource = Pick<
  AgentClient,
  'capabilities' | 'subagents' | 'delivery' | 'usage' | 'teams'
> &
  Partial<
    Pick<
      AgentClient,
      | 'teamRoster'
      | 'dispatchTeam'
      | 'teamLog'
      | 'stopTeam'
      | 'retryTeam'
      | 'enqueueTask'
      | 'retryTeamTask'
      | 'reopenTeamTask'
    >
  >;

let sharedClient: AgentClient | null = null;
function defaultSource(): HostDetailsSource {
  sharedClient ??= new AgentClient({ token: captureToken() });
  return sharedClient;
}

function reason(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

export function MorrowHostDetails({
  sessionId,
  toolNames,
  source,
}: MorrowHostDetailsProps & { source?: HostDetailsSource }): JSX.Element {
  const api = useMemo(() => source ?? defaultSource(), [source]);
  const [section, setSection] = useState<SessionDetailSection>('tools');
  const [capabilities, setCapabilities] = useState<CapabilityReport | null>(null);
  const [capabilityError, setCapabilityError] = useState<string | null>(null);
  const [tree, setTree] = useState<SubagentTree | null>(null);
  const [treeError, setTreeError] = useState<string | null>(null);
  const [delivery, setDelivery] = useState<DeliveryReport | null>(null);
  const [deliveryError, setDeliveryError] = useState<string | null>(null);

  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    setCapabilities(null);
    setTree(null);
    setDelivery(null);
    setCapabilityError(null);
    setTreeError(null);
    setDeliveryError(null);
    api.capabilities().then(
      (report) => {
        if (live) setCapabilities(report);
      },
      (failure: unknown) => {
        if (live) setCapabilityError(reason(failure));
      },
    );
    api.subagents(sessionId).then(
      (next) => {
        if (live) setTree(next);
      },
      (failure: unknown) => {
        if (live) setTreeError(reason(failure));
      },
    );
    api.delivery(sessionId).then(
      (report) => {
        if (live) setDelivery(report);
      },
      (failure: unknown) => {
        if (live) setDeliveryError(reason(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId]);

  if (sessionId === null) {
    return (
      <div className="mo-host-details-empty">
        <p className="mo-host-files-empty-title">还没有会话</p>
        <p className="mo-host-files-empty-note">详情读的是当前会话的日志；先在左侧选一条会话。</p>
      </div>
    );
  }

  const sections = {
    tools: (
      <CapabilityPanel
        names={toolNames}
        report={capabilities}
        reportError={capabilityError}
        defaultOpen
      />
    ),
    subagents: <SubagentPanel tree={tree} error={treeError} />,
    delivery: (
      <DeliveryPanel
        report={delivery}
        error={deliveryError}
        sessionId={sessionId}
        defaultOpen
      />
    ),
    usage: <UsagePanel session={sessionId} load={(id) => api.usage(id)} />,
    teams: (
      <TeamBoards
        load={() => api.teams()}
        {...(api.teamRoster === undefined ? {} : { roster: () => api.teamRoster!() })}
        {...(api.dispatchTeam === undefined
          ? {}
          : { dispatch: (team: string, maxParallel?: number) => api.dispatchTeam!(team, maxParallel) })}
        {...(api.teamLog === undefined ? {} : { log: (board: string) => api.teamLog!(board) })}
        {...(api.stopTeam === undefined ? {} : { stop: (board: string) => api.stopTeam!(board) })}
        {...(api.retryTeam === undefined
          ? {}
          : { retry: (board: string, team: string) => api.retryTeam!(board, team) })}
        {...(api.enqueueTask === undefined
          ? {}
          : { enqueue: (board: string, request: Parameters<AgentClient['enqueueTask']>[1]) => api.enqueueTask!(board, request) })}
        {...(api.retryTeamTask === undefined
          ? {}
          : { retryTask: (board: string, id: string) => api.retryTeamTask!(board, id) })}
        {...(api.reopenTeamTask === undefined
          ? {}
          : { reopenTask: (board: string, id: string) => api.reopenTeamTask!(board, id) })}
      />
    ),
  };

  return (
    <div className="mo-host-details">
      <SessionDetails section={section} onSection={setSection} sections={sections} />
    </div>
  );
}
