// Host-only run surfaces: goal, schedules, the on-demand trajectory, and the
// activity list that the session header shows as background tasks.
//
// These panels deliberately read the same routes the rest of the app reads:
// goal from GET /api/sessions/{id}/goal, schedules from GET /api/schedules,
// trajectory from GET /api/sessions/{id}/events, jobs from
// GET /api/sessions/{id}/activity. No panel keeps a second copy of those facts,
// and a failed read is painted as a failure rather than an empty state.
import { useEffect, useMemo, useState } from 'react';
import type { JSX } from 'react';
import { ExecutionPanel } from '../../components/session/execution/ExecutionPanel';
import type { Activity } from '../../api/core/types';
import type { Event } from '../../api/core/events';
import type { SubagentRow, SubagentTree } from '../../api/collaboration/subagents';
import { HaijiaweClient, captureToken } from '../../api/core/client';
import { buildExecutionGraph } from '../../state/execution/graph';
import { MorrowGoal } from '../work/MorrowGoal';
import { MorrowSchedules } from '../memory/MorrowSchedules';
import type { MorrowSchedule, MorrowShellModel } from '../shared/types';
import { t as ui } from '../../i18n';

let client: HaijiaweClient | null = null;

function http(): HaijiaweClient {
  client ??= new HaijiaweClient({ token: captureToken() });
  return client;
}

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

export function HostWorkPanel({
  model,
  onClose,
}: {
  model: MorrowShellModel;
  onClose: () => void;
}): JSX.Element {
  const [tab, setTab] = useState<'goal' | 'schedules'>('goal');
  const [schedules, setSchedules] = useState<readonly MorrowSchedule[]>([]);
  const [diagnostics, setDiagnostics] = useState<readonly string[]>([]);
  const [scheduleError, setScheduleError] = useState('');
  const [loading, setLoading] = useState(false);
  const sessionId = model.activeSessionId;

  useEffect(() => {
    if (tab !== 'schedules') return undefined;
    let live = true;
    setLoading(true);
    setScheduleError('');
    http().schedules().then(
      (report) => {
        if (!live) return;
        setSchedules(
          report.tasks.map((task) => ({
            id: task.id,
            rule: task.rule,
            prompt: task.prompt,
            nextMs: task.nextMs,
            lastRunMs: task.lastRunMs,
            runs: task.runs,
            paused: task.paused,
            runRequestedMs: task.runRequestedMs,
            diagnostics: report.diagnostics,
          })),
        );
        setDiagnostics(report.diagnostics);
      },
      (cause: unknown) => {
        if (!live) return;
        // A failed read is not "no tasks": keep the list empty but say why.
        setSchedules([]);
        setScheduleError(messageOf(cause));
      },
    ).finally(() => {
      if (live) setLoading(false);
    });
    return () => { live = false; };
  }, [tab]);

  return (
    <section className="mo-host-work" aria-label={ui('morrow.host.work')}>
      <header className="mo-host-work-head">
        <button
          type="button"
          className={`mo-host-work-tab${tab === 'goal' ? ' is-active' : ''}`}
          aria-pressed={tab === 'goal'}
          onClick={() => { setTab('goal'); }}
        >{ui('morrow.host.work.goal')}</button>
        <button
          type="button"
          className={`mo-host-work-tab${tab === 'schedules' ? ' is-active' : ''}`}
          aria-pressed={tab === 'schedules'}
          onClick={() => { setTab('schedules'); }}
        >{ui('morrow.host.work.schedules')}</button>
      </header>
      {tab === 'goal' ? (
        sessionId === null ? (
          <p className="mo-host-work-empty">{ui('morrow.host.work.noSession')}</p>
        ) : (
          <MorrowGoal model={model} onClose={onClose} />
        )
      ) : (
        <div className="mo-host-work-schedules">
          {loading ? <p className="mo-host-work-note">{ui('morrow.host.files.loading')}</p> : null}
          {scheduleError === '' ? null : (
            <p className="mo-host-work-note is-error" role="alert">{scheduleError}</p>
          )}
          {loading || scheduleError !== '' ? null : (
            <MorrowSchedules
              schedules={schedules}
              diagnostics={diagnostics}
              onClose={onClose}
            />
          )}
        </div>
      )}
    </section>
  );
}

export function HostTrajectoryPanel({ sessionId }: { sessionId: string | null }): JSX.Element {
  const [events, setEvents] = useState<readonly Event[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    setLoading(true);
    setError('');
    const load = async (): Promise<void> => {
      const collected: Event[] = [];
      let after = 0;
      for (let page = 0; page < 40; page += 1) {
        const answer = await http().events(sessionId, after, 500);
        collected.push(...(answer.events as Event[]));
        if (answer.nextAfter <= after || answer.nextAfter > answer.lastSeq) break;
        after = answer.nextAfter;
      }
      if (!live) return;
      setEvents(collected);
    };
    load().catch((cause: unknown) => {
      if (!live) return;
      setEvents([]);
      setError(messageOf(cause));
    }).finally(() => {
      if (live) setLoading(false);
    });
    return () => { live = false; };
  }, [sessionId]);

  const graph = useMemo(() => buildExecutionGraph(events), [events]);
  if (sessionId === null) {
    return <p className="mo-host-work-empty">{ui('morrow.host.work.noSession')}</p>;
  }
  if (loading) return <p className="mo-host-work-note">{ui('morrow.host.files.loading')}</p>;
  if (error !== '') return <p className="mo-host-work-note is-error" role="alert">{error}</p>;
  return (
    <div className="mo-host-trajectory">
      <ExecutionPanel graph={graph} live={false} />
    </div>
  );
}

export function HostJobsPanel({ sessionId }: { sessionId: string | null }): JSX.Element {
  const [activity, setActivity] = useState<Activity | null>(null);
  const [tree, setTree] = useState<SubagentTree | null>(null);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(false);
  const [stopping, setStopping] = useState<string[]>([]);

  useEffect(() => {
    if (sessionId === null) return undefined;
    let live = true;
    const read = (): void => {
      http().activity(sessionId, 100).then(
        (answer) => {
          if (!live) return;
          setActivity(answer);
          setError('');
        },
        (cause: unknown) => {
          if (!live) return;
          setError(messageOf(cause));
        },
      ).finally(() => {
        if (live) setLoading(false);
      });
      http().subagents(sessionId).then(
        (answer) => { if (live) setTree(answer); },
        (cause: unknown) => { if (live) setError(messageOf(cause)); },
      );
    };
    setLoading(true);
    read();
    const timer = window.setInterval(read, 2000);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [sessionId]);

  const stop = (child: string): void => {
    if (sessionId === null) return;
    setStopping((current) => [...current, child]);
    http().interruptSubagent(sessionId, child).then(
      () => {
        setStopping((current) => current.filter((item) => item !== child));
      },
      (cause: unknown) => {
        setStopping((current) => current.filter((item) => item !== child));
        setError(messageOf(cause));
      },
    );
  };

  if (sessionId === null) {
    return <p className="mo-host-work-empty">{ui('morrow.host.work.noSession')}</p>;
  }
  if (error !== '' && activity === null && tree === null) {
    return <p className="mo-host-work-note is-error" role="alert">{error}</p>;
  }
  if (loading && activity === null) return <p className="mo-host-work-note">{ui('morrow.host.files.loading')}</p>;
  const calls = activity?.calls ?? [];
  const running = calls.filter((call) => call.state === 'running');
  const ended = calls.filter((call) => call.state !== 'running');
  const agents = tree === null ? [] : flattenSubagents(tree.subagents);
  const runningAgents = agents.filter((agent) => agent.timing?.active === true);
  const endedAgents = agents.filter((agent) => agent.timing?.active !== true);
  return (
    <section className="mo-host-jobs" aria-label={ui('morrow.host.jobs')}>
      {error === '' ? null : (
        <p className="mo-host-work-note is-error" role="alert">{error}</p>
      )}
      {runningAgents.length === 0 ? null : (
        <>
          <h3 className="mo-host-jobs-head">{ui('morrow.host.jobs.agents')}</h3>
          <ul className="mo-host-jobs-list">
            {runningAgents.map((agent) => (
              <li key={agent.sessionId} className="mo-host-jobs-row">
                <span className="mo-host-jobs-dot is-running" aria-hidden="true" />
                <span className="mo-host-jobs-tool">{agent.label ?? agent.name ?? agent.sessionId}</span>
                <span className="mo-host-jobs-meta">{String(agent.timing?.turns ?? 0)} {ui('morrow.host.jobs.turn')}</span>
                <button
                  type="button"
                  className="mo-host-jobs-kill"
                  disabled={stopping.includes(agent.sessionId)}
                  onClick={() => { stop(agent.sessionId); }}
                >{ui('morrow.host.jobs.stop')}</button>
              </li>
            ))}
          </ul>
        </>
      )}
      {calls.length === 0 && agents.length === 0 ? (
        <p className="mo-host-work-note">{ui('morrow.host.jobs.empty')}</p>
      ) : null}
      {running.length === 0 ? null : (
        <>
          <h3 className="mo-host-jobs-head">{ui('morrow.host.jobs.running')}</h3>
          <ul className="mo-host-jobs-list">
            {running.map((call) => (
              <li key={call.callId} className="mo-host-jobs-row">
                <span className="mo-host-jobs-dot is-running" aria-hidden="true" />
                <span className="mo-host-jobs-tool">{call.tool}</span>
                <span className="mo-host-jobs-meta">#{String(call.seq)} · {ui('morrow.host.jobs.turn')} {String(call.turn)}</span>
              </li>
            ))}
          </ul>
        </>
      )}
      {ended.length === 0 ? null : (
        <>
          <h3 className="mo-host-jobs-head">{ui('morrow.host.jobs.settled')}</h3>
          <ul className="mo-host-jobs-list">
            {ended.map((call) => (
              <li key={call.callId} className={`mo-host-jobs-row is-${call.state}`}>
                <span className={`mo-host-jobs-dot is-${call.state}`} aria-hidden="true" />
                <span className="mo-host-jobs-tool">{call.tool}</span>
                <span className="mo-host-jobs-meta">#{String(call.seq)} · {call.state}</span>
              </li>
            ))}
          </ul>
        </>
      )}
      {endedAgents.length === 0 ? null : (
        <>
          <h3 className="mo-host-jobs-head">{ui('morrow.host.jobs.agentsSettled')}</h3>
          <ul className="mo-host-jobs-list">
            {endedAgents.map((agent) => (
              <li key={agent.sessionId} className="mo-host-jobs-row">
                <span className="mo-host-jobs-dot" aria-hidden="true" />
                <span className="mo-host-jobs-tool">{agent.label ?? agent.name ?? agent.sessionId}</span>
                <span className="mo-host-jobs-meta">{String(agent.timing?.turns ?? 0)} {ui('morrow.host.jobs.turn')}</span>
              </li>
            ))}
          </ul>
        </>
      )}
    </section>
  );
}

function flattenSubagents(rows: readonly SubagentRow[]): SubagentRow[] {
  const out: SubagentRow[] = [];
  for (const row of rows) {
    out.push(row);
    out.push(...flattenSubagents(row.children));
  }
  return out;
}
