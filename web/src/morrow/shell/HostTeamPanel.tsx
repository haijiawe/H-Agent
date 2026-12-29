// The host's team page: the read/write view of what this session delegated to.
//
// This is the new shell's replacement for the classic #/classic details pane.
// The old pane owned the whole SessionView lifecycle; this one owns only the
// data it draws and calls the same HTTP routes, so opening it does not mount a
// second transcript or a second session socket.
//
// Writes stay explicit: spawn/prompt/interrupt a child, publish a PR, dispatch
// a roster team. The read-only preview in MorrowHostDetails remains a separate
// component for pages that must not touch the workspace.
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { JSX } from 'react';
import { createPortal } from 'react-dom';
import { AgentClient, captureToken } from '../../api/core/client';
import type { CapabilityReport } from '../../api/control/capabilities';
import type { SubagentRow, SubagentTree } from '../../api/collaboration/subagents';
import type {
  CiCommentRequest,
  CiMergeRequest,
  CiRerunRequest,
  CiReviewRequest,
  CiStatusQuery,
  DeliveryReport,
} from '../../api/delivery/delivery';
import { readFile } from '../../api/workspace/workbench';
import type { MorrowPresent } from '../shared/types';
import type { SessionDetailSection } from '../../components/session/SessionDetails';
import { SessionDetails } from '../../components/session/SessionDetails';
import { CapabilityPanel } from '../../components/session/panels/CapabilityPanel';
import { SubagentPanel } from '../../components/collaboration/SubagentPanel';
import { SubagentWindow } from '../../components/collaboration/SubagentWindow';
import { DeliveryPanel } from '../../components/delivery/DeliveryPanel';
import { Presents } from '../../components/delivery/Presents';
import { UsagePanel } from '../../components/session/UsagePanel';
import { TeamBoards } from '../../components/collaboration/TeamBoards';
import { t as ui } from '../../i18n';

export interface HostTeamPanelProps {
  sessionId: string | null;
  /** Names from the newest llm/call event; empty before the first request. */
  toolNames: readonly string[];
  /** Files handed over with `present`; the run page is where they now live. */
  presents?: readonly MorrowPresent[];
  workspace?: string;
  /** Open a workspace-relative file in the files panel. */
  onOpenFile?: (path: string, line?: number) => void;
  /** Board only: switch the centre chat to this child instead of opening the overlay. */
  onOpenSubagent?: (row: SubagentRow) => void;
}

function reason(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

/** The page a reader lands on when they open the Team preset. */
const TEAM_SECTION: SessionDetailSection = 'subagents';

export function HostTeamPanel({
  sessionId,
  toolNames,
  presents = [],
  workspace,
  onOpenFile,
  onOpenSubagent,
}: HostTeamPanelProps): JSX.Element {
  const api = useMemo(() => new AgentClient({ token: captureToken() }), []);
  const [section, setSection] = useState<SessionDetailSection>(TEAM_SECTION);
  const [capabilities, setCapabilities] = useState<CapabilityReport | null>(null);
  const [capabilityError, setCapabilityError] = useState<string | null>(null);
  const [subagents, setSubagents] = useState<SubagentTree | null>(null);
  const [subagentError, setSubagentError] = useState<string | null>(null);
  const [subagentAttempt, setSubagentAttempt] = useState(0);
  const [delivery, setDelivery] = useState<DeliveryReport | null>(null);
  const [deliveryError, setDeliveryError] = useState<string | null>(null);
  const [watching, setWatching] = useState<SubagentRow | null>(null);

  // One read per session and one re-read after a write that can change the
  // child tree. These routes are cheap snapshots, not streams; polling them
  // while the panel is open would turn a viewing pane into a background load.
  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    setCapabilities(null);
    setCapabilityError(null);
    setSubagents(null);
    setSubagentError(null);
    setDelivery(null);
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
      (tree) => {
        if (!live) return;
        setSubagents(tree);
        setSubagentError(null);
      },
      (failure: unknown) => {
        if (live) setSubagentError(reason(failure));
      },
    );
    api.delivery(sessionId).then(
      (report) => {
        if (!live) return;
        setDelivery(report);
        setDeliveryError(null);
      },
      (failure: unknown) => {
        if (!live) return;
        setDelivery(null);
        setDeliveryError(reason(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId, subagentAttempt]);

  const promptSubagent = useCallback(
    async (child: string, text: string): Promise<void> => {
      if (sessionId === null) return;
      await api.promptSubagent(sessionId, child, text);
      setSubagentAttempt((attempt) => attempt + 1);
    },
    [api, sessionId],
  );

  const interruptSubagent = useCallback(
    async (child: string): Promise<void> => {
      if (sessionId === null) return;
      await api.interruptSubagent(sessionId, child);
      setSubagentAttempt((attempt) => attempt + 1);
    },
    [api, sessionId],
  );

  const spawnSubagent = useCallback(
    async (prompt: string): Promise<void> => {
      if (sessionId === null) return;
      // Continuable by default: a child that can be prompted again survives an
      // interruption or a spent token budget instead of becoming a dead record.
      await api.spawnSubagent(sessionId, { prompt, mode: 'continuable' });
      setSubagentAttempt((attempt) => attempt + 1);
    },
    [api, sessionId],
  );

  const retrySubagent = useCallback(
    async (child: string): Promise<void> => {
      if (sessionId === null) return;
      await api.retrySubagent(sessionId, child);
      setSubagentAttempt((attempt) => attempt + 1);
    },
    [api, sessionId],
  );

  const openChild = useCallback(
    (row: SubagentRow): void => {
      if (onOpenSubagent !== undefined) onOpenSubagent(row);
      else setWatching(row);
    },
    [onOpenSubagent],
  );

  // A fresh credential API object per mount keeps the token form's read and
  // write paths on the same client. It is memoized because DeliveryPanel holds
  // the object in a ref for its one-time status read.
  const credentialApi = useMemo(
    () => ({
      load: () => api.githubCredential(),
      save: (token: string) => api.saveGithubCredential(token),
      remove: () => api.removeGithubCredential(),
    }),
    [api],
  );
  const ciApi = useMemo(
    () => ({
      load: (id: string, query?: CiStatusQuery) => api.ciStatus(id, query),
      rerun: (id: string, request: CiRerunRequest) => api.rerunCi(id, request),
      review: (id: string, request: CiReviewRequest) => api.reviewCi(id, request),
      comment: (id: string, request: CiCommentRequest) => api.commentCi(id, request),
      merge: (id: string, request: CiMergeRequest) => api.mergeCi(id, request),
    }),
    [api],
  );

  // The preview reads through the same workspace-scoped route as the editor;
  // an absolute path is never sent to the browser file API.
  const loadPresentFile = useCallback(
    (path: string) => readFile(sessionId ?? '', path),
    [sessionId],
  );

  const presentKey = presents
    .map((item) => `${String(item.ts)}:${item.path}`)
    .join('|');

  if (sessionId === null) {
    return (
      <div className="mo-host-details mo-host-details-empty" data-testid="host-team-empty">
        <p className="mo-host-files-empty-title">{ui('morrow.host.run.empty')}</p>
        <p className="mo-host-files-empty-note">{ui('morrow.host.run.emptyNote')}</p>
      </div>
    );
  }

  const sections: Record<SessionDetailSection, JSX.Element> = {
    tools: (
      <CapabilityPanel
        names={toolNames}
        report={capabilities}
        reportError={capabilityError}
        defaultOpen
      />
    ),
    subagents: (
      <SubagentPanel
        tree={subagents}
        error={subagentError}
        onPrompt={promptSubagent}
        onInterrupt={interruptSubagent}
        onSpawn={spawnSubagent}
        onRetry={retrySubagent}
        onOpen={openChild}
      />
    ),
    delivery: (
      <div className="mo-host-delivery">
        {presents.length === 0 ? null : (
          <Presents
            key={presentKey}
            load={() => Promise.resolve({
              presents,
              skipped: 0,
              truncated: false,
              note: null,
            })}
            {...(workspace === undefined ? {} : { workspace })}
            loadFile={loadPresentFile}
            {...(onOpenFile === undefined
              ? {}
              : {
                  onOpen: (path: string): boolean => {
                    onOpenFile(path);
                    return true;
                  },
                })}
          />
        )}
        <DeliveryPanel
          report={delivery}
          error={deliveryError}
          sessionId={sessionId}
          publish={(id, request) => api.publishPr(id, request)}
          credential={credentialApi}
          ci={ciApi}
          defaultOpen
        />
      </div>
    ),
    usage: <UsagePanel session={sessionId} load={(id) => api.usage(id)} />,
    teams: (
      <TeamBoards
        load={() => api.teams()}
        roster={() => api.teamRoster()}
        dispatch={(team, maxParallel) => api.dispatchTeam(team, maxParallel)}
        log={(board) => api.teamLog(board)}
        stop={(board) => api.stopTeam(board)}
        retry={(board, team) => api.retryTeam(board, team)}
        enqueue={(board, request) => api.enqueueTask(board, request)}
        retryTask={(board, id) => api.retryTeamTask(board, id)}
        reopenTask={(board, id) => api.reopenTeamTask(board, id)}
      />
    ),
  };

  return (
    <div className="mo-host-details" data-testid="host-team-panel">
      <SessionDetails section={section} onSection={setSection} sections={sections} />
      {watching === null
        ? null
        : createPortal(
            <SubagentWindow
              api={api}
              child={watching}
              live={watching.timing?.active === true}
              onClose={() => setWatching(null)}
            />,
            document.body,
          )}
    </div>
  );
}
