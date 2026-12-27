import { useEffect, useMemo, useRef, useState } from 'react';
import { t as ui } from '../../../i18n';
import type { Plan } from '../../../state/session/plan';
import { planCounts } from '../../../state/session/plan';
import {
  countKind,
  countState,
  EMPTY_EXECUTION_OUTCOME,
  turnOutcome,
  type ExecutionGraph,
  type ExecutionKind,
  type ExecutionNode,
  type ExecutionOutcome,
  type ExecutionState,
  type ExecutionTurn,
} from '../../../state/execution/graph';
import '../../../styles/shell/execution.css';

export interface ExecutionPanelProps {
  graph: ExecutionGraph;
  /** The session is still producing events; the last lane can grow. */
  live: boolean;
  /** Older events exist on the server and are not in this graph yet. */
  partial?: boolean;
  /** The plan the session is working to, when one was recorded. */
  plan?: Plan | null;
  /** Open a child session in the existing subagent window. */
  onOpenSubagent?: (childId: string) => void;
  /** Reveal this node's log position in the transcript. Omitted without a chat view. */
  onJumpToNode?: (node: ExecutionNode) => void;
  /** Open the raw session event that produced this node. Omitted without an event log view. */
  onOpenEvent?: (node: ExecutionNode) => void;
  /** Switch the dock to the full plan page. */
  onOpenPlan?: () => void;
  /** Switch the dock to the turn's file changes. */
  onOpenChanges?: (turn: number) => void;
}

type ExecutionView = 'trajectory' | 'timeline' | 'structure';

type RenderItem =
  | { kind: 'node'; node: ExecutionNode }
  | { kind: 'group'; id: string; tool: string; nodes: ExecutionNode[] };

interface TimelineRow {
  node: ExecutionNode;
  depth: number;
}

const KIND_LABEL: Record<ExecutionKind, string> = {
  input: 'execution.kind.input',
  step: 'execution.kind.step',
  llm: 'execution.kind.llm',
  tool: 'execution.kind.tool',
  approval: 'execution.kind.approval',
  subagent: 'execution.kind.subagent',
  message: 'execution.kind.message',
  error: 'execution.kind.error',
};

const STATE_LABEL: Record<ExecutionState, string> = {
  running: 'execution.state.running',
  ok: 'execution.state.ok',
  error: 'execution.state.error',
  waiting: 'execution.state.waiting',
  denied: 'execution.state.denied',
  cancelled: 'execution.state.cancelled',
};

const KIND_GLYPH: Record<ExecutionKind, string> = {
  input: '↳',
  step: '▸',
  llm: '✦',
  tool: '⚒',
  approval: '?',
  subagent: '⌁',
  message: '✎',
  error: '!',
};

const VIEW_META: readonly { id: ExecutionView; label: string; glyph: string }[] = [
  { id: 'trajectory', label: 'execution.view.trajectory', glyph: '≋' },
  { id: 'timeline', label: 'execution.view.timeline', glyph: '▭' },
  { id: 'structure', label: 'execution.view.structure', glyph: '⌘' },
];

function stateWord(state: ExecutionState): string {
  return ui(STATE_LABEL[state]);
}

function kindWord(kind: ExecutionKind): string {
  return ui(KIND_LABEL[kind]);
}

function hasProblem(node: ExecutionNode): boolean {
  if (node.state === 'error' || node.state === 'denied' || node.state === 'waiting') return true;
  return node.children.some(hasProblem);
}

function turnHasProblem(turn: ExecutionTurn): boolean {
  if (turn.state === 'error' || turn.state === 'cancelled') return true;
  return turn.nodes.some(hasProblem);
}

function countNodes(nodes: readonly ExecutionNode[], kind: ExecutionKind): number {
  let count = 0;
  const walk = (list: readonly ExecutionNode[]): void => {
    for (const node of list) {
      if (node.kind === kind) count += 1;
      walk(node.children);
    }
  };
  walk(nodes);
  return count;
}

function duration(value: number | undefined): string {
  if (value === undefined) return '';
  if (value < 1000) return `${String(Math.round(value))}ms`;
  return `${(value / 1000).toFixed(value < 10_000 ? 1 : 0)}s`;
}

function durationText(value: number | undefined): string {
  return value === undefined ? '—' : duration(value);
}

function nodeDuration(node: ExecutionNode): number | undefined {
  if (node.durationMs !== undefined) return node.durationMs;
  let total = 0;
  let known = false;
  for (const child of node.children) {
    const childDuration = nodeDuration(child);
    if (childDuration !== undefined) {
      total += childDuration;
      known = true;
    }
  }
  return known ? total : undefined;
}

function allNodes(nodes: readonly ExecutionNode[]): ExecutionNode[] {
  const out: ExecutionNode[] = [];
  const walk = (list: readonly ExecutionNode[]): void => {
    for (const node of list) {
      out.push(node);
      walk(node.children);
    }
  };
  walk(nodes);
  return out;
}

function findNode(turns: readonly ExecutionTurn[], id: string): ExecutionNode | null {
  for (const turn of turns) {
    for (const node of allNodes(turn.nodes)) {
      if (node.id === id) return node;
    }
  }
  return null;
}

function pathToNode(nodes: readonly ExecutionNode[], id: string): ExecutionNode[] {
  for (const node of nodes) {
    if (node.id === id) return [node];
    const childPath = pathToNode(node.children, id);
    if (childPath.length > 0) return [node, ...childPath];
  }
  return [];
}

function containsNode(node: ExecutionNode, id: string): boolean {
  return node.id === id || node.children.some((child) => containsNode(child, id));
}

function nodeMatches(node: ExecutionNode, query: string): boolean {
  if (query === '') return true;
  const needle = query.toLowerCase();
  const haystack = [
    node.label,
    node.detail,
    node.inputPreview ?? '',
    node.outputPreview ?? '',
    node.reasoningPreview ?? '',
    node.planItem ?? '',
    node.tool ?? '',
    node.eventType,
  ]
    .join(' ')
    .toLowerCase();
  return haystack.includes(needle) || node.children.some((child) => nodeMatches(child, query));
}

/**
 * The newest assistant reply in the visible turns, not the newest tool output.
 *
 * A model call that received an assistant message keeps its `llm` kind; the
 * reply lives in `outputPreview`. A standalone message node is the fallback.
 */
function latestReply(turns: readonly ExecutionTurn[]): ExecutionNode | null {
  for (let turnIndex = turns.length - 1; turnIndex >= 0; turnIndex -= 1) {
    const turn = turns[turnIndex];
    if (turn === undefined) continue;
    const nodes = allNodes(turn.nodes);
    for (let index = nodes.length - 1; index >= 0; index -= 1) {
      const node = nodes[index];
      if (node === undefined) continue;
      if (node.kind === 'llm' && node.outputPreview !== undefined && node.outputPreview !== '') return node;
      if (node.kind === 'message' && node.detail !== '') return node;
    }
  }
  return null;
}

function replyText(node: ExecutionNode): string {
  return node.kind === 'message' ? node.detail : (node.outputPreview ?? node.detail);
}

function stepHeading(node: ExecutionNode): string {
  if (node.kind !== 'step') return node.label;
  if (node.planItem !== undefined) {
    return ui('execution.stepPlanHeading', { v1: node.label, v2: node.planItem });
  }
  const tool = node.children.find((child) => child.kind === 'tool');
  if (tool !== undefined) {
    const toolName = tool.tool ?? tool.label;
    return `${node.label} · ${toolName}`;
  }
  const message = node.children.find((child) => child.kind === 'message' && child.detail !== '');
  if (message !== undefined) return `${node.label} · ${message.detail.slice(0, 42)}`;
  const llm = node.children.find((child) => child.kind === 'llm');
  if (llm !== undefined) return `${node.label} · ${kindWord('llm')}`;
  return node.label;
}

function aggregateState(nodes: readonly ExecutionNode[]): ExecutionState {
  if (nodes.some((node) => node.state === 'error')) return 'error';
  if (nodes.some((node) => node.state === 'waiting')) return 'waiting';
  if (nodes.some((node) => node.state === 'running')) return 'running';
  if (nodes.some((node) => node.state === 'denied')) return 'denied';
  if (nodes.some((node) => node.state === 'cancelled')) return 'cancelled';
  return 'ok';
}

function groupNodes(nodes: readonly ExecutionNode[]): RenderItem[] {
  const out: RenderItem[] = [];
  let pending: ExecutionNode[] = [];
  const flush = (): void => {
    if (pending.length >= 3) {
      const first = pending[0];
      const last = pending[pending.length - 1];
      if (first !== undefined && last !== undefined) {
        out.push({
          kind: 'group',
          id: `group:${first.id}:${last.id}`,
          tool: first.tool ?? first.label,
          nodes: pending,
        });
      }
    } else {
      for (const node of pending) out.push({ kind: 'node', node });
    }
    pending = [];
  };

  for (const node of nodes) {
    if (node.kind === 'tool' && node.tool !== undefined && pending[0]?.tool === node.tool) {
      pending.push(node);
      continue;
    }
    flush();
    if (node.kind === 'tool' && node.tool !== undefined) pending = [node];
    else out.push({ kind: 'node', node });
  }
  flush();
  return out;
}

function groupKeys(nodes: readonly ExecutionNode[]): string[] {
  const out: string[] = [];
  for (const item of groupNodes(nodes)) {
    if (item.kind === 'group') out.push(item.id);
    const children = item.kind === 'group' ? item.nodes : [item.node];
    for (const node of children) out.push(...groupKeys(node.children));
  }
  return out;
}

function timelineRows(turn: ExecutionTurn): TimelineRow[] {
  const out: TimelineRow[] = [];
  const walk = (node: ExecutionNode, depth: number): void => {
    out.push({ node, depth });
    for (const child of node.children) walk(child, depth + 1);
  };
  for (const node of turn.nodes) {
    if (node.kind !== 'step') out.push({ node, depth: 0 });
  }
  for (const node of turn.nodes) {
    if (node.kind === 'step') walk(node, 0);
  }
  return out;
}

function sumDuration(rows: readonly TimelineRow[]): number {
  return rows.reduce((sum, row) => sum + (nodeDuration(row.node) ?? 0), 0);
}

function NodeCard(props: {
  node: ExecutionNode;
  collapsed: ReadonlySet<string>;
  expandedGroups: ReadonlySet<string>;
  onToggle(id: string): void;
  onToggleGroup(id: string): void;
  onSelect(node: ExecutionNode): void;
  selected: string | null;
  query: string;
}): React.JSX.Element {
  const {
    node,
    collapsed,
    expandedGroups,
    onToggle,
    onToggleGroup,
    onSelect,
    selected,
    query,
  } = props;
  const hasChildren = node.children.length > 0;
  const isCollapsed = collapsed.has(node.id);
  const dimmed = query !== '' && !nodeMatches(node, query);
  const showInput = node.inputPreview !== undefined && node.inputPreview !== '' && node.inputPreview !== node.detail;
  return (
    <div
      className={`exec-node exec-node-${node.kind}${dimmed ? ' exec-node-dimmed' : ''}`}
      data-kind={node.kind}
      data-state={node.state}
      data-node-id={node.id}
    >
      <div className="exec-node-row">
        {hasChildren ? (
          <button
            type="button"
            className="exec-node-toggle"
            aria-expanded={!isCollapsed}
            aria-label={isCollapsed ? ui('execution.expand') : ui('execution.collapse')}
            onClick={() => onToggle(node.id)}
          >
            {isCollapsed ? '▸' : '▾'}
          </button>
        ) : (
          <span className="exec-node-toggle-spacer" aria-hidden="true" />
        )}
        <button
          type="button"
          className={`exec-node-card${selected === node.id ? ' exec-node-card-selected' : ''}`}
          onClick={() => onSelect(node)}
          aria-pressed={selected === node.id}
        >
          <span className={`exec-node-glyph exec-glyph-${node.kind}`} aria-hidden="true">
            {KIND_GLYPH[node.kind]}
          </span>
          <span className="exec-node-copy">
            <span className="exec-node-title">
              <span className="exec-node-kind">{kindWord(node.kind)}</span>
              <span className="exec-node-label">{stepHeading(node)}</span>
            </span>
            {node.detail !== '' && (
              <span className="exec-node-detail" title={node.detail}>
                {node.detail}
              </span>
            )}
            {node.reasoningPreview !== undefined && (
              <span className="exec-node-thinking" title={node.reasoningPreview}>
                <span className="exec-node-io-label">{ui('execution.inspect.thinking')}</span>
                {node.reasoningPreview}
              </span>
            )}
            {showInput && (
              <span className="exec-node-input" title={node.inputPreview}>
                <span className="exec-node-io-label">{ui('execution.inspect.input')}</span>
                {node.inputPreview}
              </span>
            )}
          </span>
          <span className="exec-node-side">
            <span className={`exec-state exec-state-${node.state}`}>{stateWord(node.state)}</span>
            {duration(nodeDuration(node)) !== '' && (
              <span className="exec-node-duration">{duration(nodeDuration(node))}</span>
            )}
            <span className="exec-node-seq">#{node.seq}</span>
          </span>
        </button>
      </div>
      {hasChildren && !isCollapsed && (
        <div className="exec-node-children">
          <NodeList
            nodes={node.children}
            collapsed={collapsed}
            expandedGroups={expandedGroups}
            onToggle={onToggle}
            onToggleGroup={onToggleGroup}
            onSelect={onSelect}
            selected={selected}
            query={query}
          />
        </div>
      )}
    </div>
  );
}

function GroupCard(props: {
  item: Extract<RenderItem, { kind: 'group' }>;
  collapsed: ReadonlySet<string>;
  expandedGroups: ReadonlySet<string>;
  onToggle(id: string): void;
  onToggleGroup(id: string): void;
  onSelect(node: ExecutionNode): void;
  selected: string | null;
  query: string;
}): React.JSX.Element {
  const { item, collapsed, expandedGroups, onToggle, onToggleGroup, onSelect, selected, query } = props;
  const expanded = expandedGroups.has(item.id);
  const state = aggregateState(item.nodes);
  const total = item.nodes.reduce((sum, node) => sum + (nodeDuration(node) ?? 0), 0);
  const first = item.nodes[0];
  const last = item.nodes[item.nodes.length - 1];
  const dimmed = query !== '' && !item.nodes.some((node) => nodeMatches(node, query));
  return (
    <div className={`exec-node exec-node-group exec-node-tool${dimmed ? ' exec-node-dimmed' : ''}`} data-state={state}>
      <div className="exec-node-row">
        <button
          type="button"
          className="exec-node-toggle"
          aria-expanded={expanded}
          aria-label={expanded ? ui('execution.collapse') : ui('execution.expand')}
          onClick={() => onToggleGroup(item.id)}
        >
          {expanded ? '▾' : '▸'}
        </button>
        <button
          type="button"
          className={`exec-node-card exec-group-card${expanded ? ' exec-group-card-open' : ''}`}
          onClick={() => onToggleGroup(item.id)}
          aria-expanded={expanded}
        >
          <span className="exec-node-glyph" aria-hidden="true">
            ⚒
          </span>
          <span className="exec-node-copy">
            <span className="exec-node-title">
              <span className="exec-node-kind">{kindWord('tool')}</span>
              <span className="exec-node-label">
                {item.tool} × {String(item.nodes.length)}
              </span>
            </span>
            <span className="exec-node-detail">
              {ui('execution.groupHint', { v1: String(item.nodes.length) })}
            </span>
          </span>
          <span className="exec-node-side">
            <span className={`exec-state exec-state-${state}`}>{stateWord(state)}</span>
            {total > 0 && <span className="exec-node-duration">{duration(total)}</span>}
            {first !== undefined && last !== undefined && (
              <span className="exec-node-seq">
                #{first.seq}–#{last.seq}
              </span>
            )}
          </span>
        </button>
      </div>
      {expanded && (
        <div className="exec-node-children exec-group-children">
          {item.nodes.map((node) => (
            <NodeCard
              key={node.id}
              node={node}
              collapsed={collapsed}
              expandedGroups={expandedGroups}
              onToggle={onToggle}
              onToggleGroup={onToggleGroup}
              onSelect={onSelect}
              selected={selected}
              query={query}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function NodeList(props: {
  nodes: readonly ExecutionNode[];
  collapsed: ReadonlySet<string>;
  expandedGroups: ReadonlySet<string>;
  onToggle(id: string): void;
  onToggleGroup(id: string): void;
  onSelect(node: ExecutionNode): void;
  selected: string | null;
  query: string;
}): React.JSX.Element {
  return (
    <>
      {groupNodes(props.nodes).map((item) =>
        item.kind === 'group' ? (
          <GroupCard
            key={item.id}
            item={item}
            collapsed={props.collapsed}
            expandedGroups={props.expandedGroups}
            onToggle={props.onToggle}
            onToggleGroup={props.onToggleGroup}
            onSelect={props.onSelect}
            selected={props.selected}
            query={props.query}
          />
        ) : (
          <NodeCard
            key={item.node.id}
            node={item.node}
            collapsed={props.collapsed}
            expandedGroups={props.expandedGroups}
            onToggle={props.onToggle}
            onToggleGroup={props.onToggleGroup}
            onSelect={props.onSelect}
            selected={props.selected}
            query={props.query}
          />
        ),
      )}
    </>
  );
}

function MiniTimeline(props: {
  turns: readonly ExecutionTurn[];
  selected: string | null;
  onReveal(node: ExecutionNode): void;
}): React.JSX.Element | null {
  const entries = props.turns.flatMap((turn) =>
    turn.nodes
      .filter((node) => node.kind === 'step')
      .map((step) => ({
        turn,
        step,
        duration: nodeDuration(step) ?? 1,
      })),
  );
  if (entries.length < 2) return null;
  const total = entries.reduce((sum, entry) => sum + entry.duration, 0);
  return (
    <div className="exec-mini" data-testid="execution-mini-timeline">
      <span className="exec-mini-label">{ui('execution.miniTimeline')}</span>
      <div className="exec-mini-bars" role="group" aria-label={ui('execution.miniTimeline')}>
        {entries.map((entry) => {
          const active = props.selected !== null && containsNode(entry.step, props.selected);
          return (
            <button
              key={entry.step.id}
              type="button"
              className={`exec-mini-bar exec-mini-bar-${entry.step.state}${active ? ' exec-mini-bar-active' : ''}`}
              style={{ flexGrow: Math.max(entry.duration, 1) }}
              title={`${ui('execution.turn', { v1: String(entry.turn.number) })} · ${stepHeading(entry.step)} · ${durationText(nodeDuration(entry.step))}`}
              aria-label={`${ui('execution.turn', { v1: String(entry.turn.number) })} ${stepHeading(entry.step)}`}
              onClick={() => props.onReveal(entry.step)}
            />
          );
        })}
      </div>
      <span className="exec-mini-total">{duration(total)}</span>
    </div>
  );
}

function TimelineView(props: {
  turns: readonly ExecutionTurn[];
  selected: string | null;
  onSelect(node: ExecutionNode): void;
  query: string;
}): React.JSX.Element {
  const rows = props.turns.flatMap((turn) => timelineRows(turn).map((row) => ({ ...row, turn })));
  const max = Math.max(1, ...rows.map((row) => nodeDuration(row.node) ?? 1));
  if (rows.length === 0) {
    return <p className="exec-view-empty">{ui('execution.timelineEmpty')}</p>;
  }
  return (
    <div className="exec-timeline" data-testid="execution-timeline">
      <div className="exec-timeline-head">
        <span>{ui('execution.timelineHint')}</span>
        <span>{duration(max)}</span>
      </div>
      {props.turns.map((turn) => (
        <section key={turn.number} className="exec-timeline-turn">
          <div className="exec-timeline-turn-head">
            <span>{ui('execution.turn', { v1: String(turn.number) })}</span>
            <span>{duration(sumDuration(timelineRows(turn)))}</span>
          </div>
          {timelineRows(turn).map((row) => {
            const measured = nodeDuration(row.node);
            const width = Math.max(2, ((measured ?? 1) / max) * 100);
            const dimmed = props.query !== '' && !nodeMatches(row.node, props.query);
            return (
              <button
                key={row.node.id}
                type="button"
                className={`exec-timeline-row${props.selected === row.node.id ? ' exec-timeline-row-selected' : ''}${dimmed ? ' exec-timeline-row-dimmed' : ''}`}
                style={{ paddingLeft: `${String(8 + row.depth * 13)}px` }}
                onClick={() => props.onSelect(row.node)}
              >
                <span className="exec-timeline-label">
                  <span className={`exec-timeline-dot exec-timeline-dot-${row.node.kind}`} aria-hidden="true" />
                  <span>{stepHeading(row.node)}</span>
                </span>
                <span className="exec-timeline-track">
                  <span
                    className={`exec-timeline-bar exec-timeline-bar-${row.node.kind} exec-timeline-bar-${row.node.state}`}
                    style={{ width: `${String(width)}%` }}
                  />
                </span>
                <span className="exec-timeline-duration">{durationText(measured)}</span>
              </button>
            );
          })}
        </section>
      ))}
    </div>
  );
}

interface StructureBucket {
  key: string;
  label: string;
  count: number;
  state: ExecutionState;
  first: ExecutionNode;
}

function structureBuckets(nodes: readonly ExecutionNode[]): StructureBucket[] {
  const map = new Map<string, StructureBucket>();
  for (const node of nodes) {
    const key = node.kind === 'tool' ? `tool:${node.tool ?? node.label}` : node.kind;
    const existing = map.get(key);
    if (existing === undefined) {
      map.set(key, {
        key,
        label: node.kind === 'tool' ? `${kindWord('tool')} · ${node.tool ?? node.label}` : kindWord(node.kind),
        count: 1,
        state: node.state,
        first: node,
      });
    } else {
      existing.count += 1;
      existing.state = aggregateState([{ ...existing.first, state: existing.state }, node]);
    }
  }
  return [...map.values()];
}

function StructureView(props: {
  turns: readonly ExecutionTurn[];
  expanded: boolean;
  onToggleExpanded(): void;
  collapsed: ReadonlySet<string>;
  expandedGroups: ReadonlySet<string>;
  onToggle(id: string): void;
  onToggleGroup(id: string): void;
  onSelect(node: ExecutionNode): void;
  selected: string | null;
  query: string;
}): React.JSX.Element {
  return (
    <div className="exec-structure" data-testid="execution-structure">
      <div className="exec-structure-head">
        <span>{ui('execution.structure.aggregate')}</span>
        <button type="button" className="exec-button" onClick={props.onToggleExpanded} aria-pressed={props.expanded}>
          {props.expanded ? ui('execution.structure.collapse') : ui('execution.structure.expand')}
        </button>
      </div>
      {props.turns.map((turn) => (
        <section key={turn.number} className="exec-structure-turn">
          <div className="exec-structure-root">
            <span className={`exec-turn-dot exec-state-${turn.state}`} aria-hidden="true" />
            <strong>{ui('execution.turn', { v1: String(turn.number) })}</strong>
            <span>{ui('execution.turnMeta', { v1: String(countNodes(turn.nodes, 'step')), v2: String(countNodes(turn.nodes, 'tool')) })}</span>
          </div>
          <div className="exec-structure-branches">
            {turn.nodes
              .filter((node) => node.kind === 'step')
              .map((step) => (
                <div key={step.id} className="exec-structure-step">
                  <button
                    type="button"
                    className={`exec-structure-step-head${props.selected === step.id ? ' exec-structure-step-head-selected' : ''}`}
                    onClick={() => props.onSelect(step)}
                  >
                    <span className="exec-structure-step-mark" aria-hidden="true">
                      ▸
                    </span>
                    <span className="exec-structure-step-title">{stepHeading(step)}</span>
                    <span className={`exec-state exec-state-${step.state}`}>{stateWord(step.state)}</span>
                    {nodeDuration(step) !== undefined && (
                      <span className="exec-structure-duration">{durationText(nodeDuration(step))}</span>
                    )}
                  </button>
                  <div className="exec-structure-children">
                    {props.expanded ? (
                      <NodeList
                        nodes={step.children}
                        collapsed={props.collapsed}
                        expandedGroups={props.expandedGroups}
                        onToggle={props.onToggle}
                        onToggleGroup={props.onToggleGroup}
                        onSelect={props.onSelect}
                        selected={props.selected}
                        query={props.query}
                      />
                    ) : structureBuckets(step.children).length === 0 ? (
                      <span className="exec-structure-empty">{ui('execution.structure.empty')}</span>
                    ) : (
                      structureBuckets(step.children).map((bucket) => (
                        <button
                          key={bucket.key}
                          type="button"
                          className={`exec-structure-pill exec-structure-pill-${bucket.first.kind}${props.query !== '' && !nodeMatches(bucket.first, props.query) ? ' exec-structure-pill-dimmed' : ''}`}
                          onClick={() => props.onSelect(bucket.first)}
                          title={`${bucket.label} × ${String(bucket.count)}`}
                        >
                          <span>{bucket.label}</span>
                          <b>×{String(bucket.count)}</b>
                        </button>
                      ))
                    )}
                  </div>
                </div>
              ))}
          </div>
        </section>
      ))}
    </div>
  );
}

function outcomeHasValues(outcome: ExecutionOutcome): boolean {
  return (
    outcome.changedFiles.length > 0 ||
    outcome.commands.length > 0 ||
    outcome.checks.length > 0 ||
    outcome.artifacts.length > 0
  );
}

function OutcomeCard(props: {
  turn: ExecutionTurn;
  outcome: ExecutionOutcome;
  onOpenPlan?: () => void;
  onOpenChanges?: (turn: number) => void;
}): React.JSX.Element | null {
  const tools = countNodes(props.turn.nodes, 'tool');
  if (tools === 0 && !outcomeHasValues(props.outcome)) return null;
  const hasValues = outcomeHasValues(props.outcome);
  const groups: { key: keyof ExecutionOutcome; label: string }[] = [
    { key: 'changedFiles', label: 'execution.outcome.files' },
    { key: 'checks', label: 'execution.outcome.checks' },
    { key: 'commands', label: 'execution.outcome.commands' },
    { key: 'artifacts', label: 'execution.outcome.artifacts' },
  ];
  return (
    <div className="exec-outcome" data-testid={`execution-outcome-${String(props.turn.number)}`}>
      <div className="exec-outcome-head">
        <span className="exec-outcome-kicker">{ui('execution.outcome.title')}</span>
        <span className="exec-outcome-count">{ui('execution.outcome.tools', { v1: String(tools) })}</span>
        <span className="exec-outcome-actions">
          {props.onOpenPlan !== undefined && (
            <button type="button" className="exec-button" onClick={props.onOpenPlan}>
              {ui('execution.outcome.openPlan')}
            </button>
          )}
          {props.onOpenChanges !== undefined && (
            <button type="button" className="exec-button" onClick={() => props.onOpenChanges?.(props.turn.number)}>
              {ui('execution.outcome.openChanges')}
            </button>
          )}
        </span>
      </div>
      {hasValues ? (
        <div className="exec-outcome-groups">
          {groups.map(({ key, label }) =>
            props.outcome[key].length === 0 ? null : (
              <div key={key} className="exec-outcome-group">
                <span className="exec-outcome-label">{ui(label)}</span>
                <span className="exec-outcome-values">
                  {props.outcome[key].map((value) => (
                    <span key={`${key}:${value}`} className="exec-outcome-chip" title={value}>
                      {value}
                    </span>
                  ))}
                </span>
              </div>
            ),
          )}
        </div>
      ) : (
        <p className="exec-outcome-empty">{ui('execution.outcome.empty')}</p>
      )}
    </div>
  );
}

function InspectBlock({ label, value }: { label: string; value: string }): React.JSX.Element {
  return (
    <div className="exec-inspect-block">
      <span className="exec-inspect-block-label">{label}</span>
      <p>{value}</p>
    </div>
  );
}

function Inspector(props: {
  node: ExecutionNode;
  onClose(): void;
  onJumpToNode?: (node: ExecutionNode) => void;
  onOpenEvent?: (node: ExecutionNode) => void;
  onOpenSubagent?: (childId: string) => void;
}): React.JSX.Element {
  const { node, onClose, onJumpToNode, onOpenEvent, onOpenSubagent } = props;
  return (
    <aside className="exec-inspect exec-inspect-sheet" data-testid="execution-inspect" aria-label={ui('execution.inspect.title')}>
      <span className="exec-sheet-grip" aria-hidden="true" />
      <div className="exec-inspect-head">
        <span className="exec-inspect-kind">{kindWord(node.kind)}</span>
        <strong className="exec-inspect-title">{stepHeading(node)}</strong>
        <button type="button" className="exec-inspect-close" aria-label={ui('execution.close')} onClick={onClose}>
          ✕
        </button>
      </div>
      <p className="exec-inspect-detail">{node.detail === '' ? ui('execution.noDetail') : node.detail}</p>
      {node.reasoningPreview !== undefined && (
        <InspectBlock label={ui('execution.inspect.thinking')} value={node.reasoningPreview} />
      )}
      {node.inputPreview !== undefined && <InspectBlock label={ui('execution.inspect.input')} value={node.inputPreview} />}
      {node.outputPreview !== undefined && <InspectBlock label={ui('execution.inspect.output')} value={node.outputPreview} />}
      <dl className="exec-inspect-facts">
        <div>
          <dt>{ui('execution.fact.state')}</dt>
          <dd>{stateWord(node.state)}</dd>
        </div>
        <div>
          <dt>{ui('execution.fact.seq')}</dt>
          <dd>
            #{node.seq}
            {node.endSeq === undefined ? '' : ` – #${String(node.endSeq)}`}
          </dd>
        </div>
        <div>
          <dt>{ui('execution.fact.event')}</dt>
          <dd>{node.eventType}</dd>
        </div>
        {node.model !== undefined && (
          <div>
            <dt>{ui('execution.fact.model')}</dt>
            <dd>{node.model}</dd>
          </div>
        )}
        {nodeDuration(node) !== undefined && (
          <div>
            <dt>{ui('execution.fact.duration')}</dt>
            <dd>{durationText(nodeDuration(node))}</dd>
          </div>
        )}
        {node.inputTokens !== undefined && (
          <div>
            <dt>{ui('execution.fact.tokens')}</dt>
            <dd>
              {node.inputTokens === undefined ? '?' : String(node.inputTokens)} in ·{' '}
              {node.outputTokens === undefined ? '?' : String(node.outputTokens)} out
            </dd>
          </div>
        )}
      </dl>
      <div className="exec-inspect-actions">
        {onJumpToNode !== undefined && (
          <button type="button" className="exec-button exec-jump" onClick={() => onJumpToNode(node)}>
            {ui('execution.jumpToChat')}
          </button>
        )}
        {onOpenEvent !== undefined && node.seq > 0 && (
          <button
            type="button"
            className="exec-button exec-open-event"
            onClick={() => onOpenEvent(node)}
          >
            {ui('execution.openRawEvent', { v1: String(node.seq) })}
          </button>
        )}
        {node.kind === 'subagent' && node.childId !== undefined && onOpenSubagent !== undefined && (
          <button type="button" className="exec-button exec-open-child" onClick={() => onOpenSubagent(node.childId ?? '')}>
            {ui('execution.openChild')}
          </button>
        )}
      </div>
    </aside>
  );
}

export function ExecutionPanel(props: ExecutionPanelProps): React.JSX.Element {
  const { graph, live, partial = false, plan = null, onOpenSubagent, onJumpToNode, onOpenEvent, onOpenPlan, onOpenChanges } = props;
  const [collapsedTurns, setCollapsedTurns] = useState<ReadonlySet<number>>(() => new Set());
  const [collapsedNodes, setCollapsedNodes] = useState<ReadonlySet<string>>(() => new Set());
  const [expandedGroups, setExpandedGroups] = useState<ReadonlySet<string>>(() => new Set());
  const [problemOnly, setProblemOnly] = useState(false);
  const [focusTurn, setFocusTurn] = useState<number | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [view, setView] = useState<ExecutionView>('trajectory');
  const [query, setQuery] = useState('');
  const [structureExpanded, setStructureExpanded] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const panelRef = useRef<HTMLElement | null>(null);

  const visibleTurns = useMemo(() => {
    let turns = graph.turns;
    if (focusTurn !== null) turns = turns.filter((turn) => turn.number === focusTurn);
    if (problemOnly) turns = turns.filter(turnHasProblem);
    return turns;
  }, [graph.turns, focusTurn, problemOnly]);

  const selected = useMemo(
    () => (selectedId === null ? null : findNode(graph.turns, selectedId)),
    [graph.turns, selectedId],
  );
  const outcomes = useMemo(() => {
    const map = new Map<number, ExecutionOutcome>();
    for (const turn of graph.turns) map.set(turn.number, turnOutcome(turn));
    return map;
  }, [graph.turns]);
  const reply = useMemo(() => latestReply(visibleTurns), [visibleTurns]);
  const digestText = reply === null ? '' : replyText(reply);

  const planState = useMemo(() => (plan === null ? null : planCounts(plan.items)), [plan]);
  const planFocus =
    plan === null
      ? null
      : (plan.items.find((item) => item.status === 'in_progress') ??
        plan.items.find((item) => item.status === 'pending') ??
        plan.items[plan.items.length - 1]);

  const tools = countKind(graph, 'tool');
  const approvals = countKind(graph, 'approval');
  const subagents = countKind(graph, 'subagent');
  const errors = countState(graph, 'error') + countState(graph, 'denied');

  useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return;
      if (fullscreen) setFullscreen(false);
      else if (selectedId !== null) setSelectedId(null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [fullscreen, selectedId]);

  const toggleTurn = (number: number): void => {
    setCollapsedTurns((current) => {
      const next = new Set(current);
      if (next.has(number)) next.delete(number);
      else next.add(number);
      return next;
    });
  };

  const toggleNode = (id: string): void => {
    setCollapsedNodes((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const toggleGroup = (id: string): void => {
    setExpandedGroups((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const expandAll = (): void => {
    setCollapsedTurns(new Set());
    setCollapsedNodes(new Set());
    setExpandedGroups(new Set(groupKeys(graph.turns.flatMap((turn) => [...turn.nodes]))));
  };

  const collapseAll = (): void => {
    setCollapsedTurns(new Set(graph.turns.map((turn) => turn.number)));
    setCollapsedNodes(new Set());
    setExpandedGroups(new Set());
  };

  const revealNode = (node: ExecutionNode): void => {
    setCollapsedTurns((current) => {
      const next = new Set(current);
      next.delete(node.turn);
      return next;
    });
    const path = graph.turns.flatMap((turn) => pathToNode(turn.nodes, node.id));
    setCollapsedNodes((current) => {
      const next = new Set(current);
      for (const item of path) next.delete(item.id);
      return next;
    });
    setExpandedGroups((current) => {
      const next = new Set(current);
      for (const key of groupKeys(graph.turns.flatMap((turn) => [...turn.nodes]))) next.add(key);
      return next;
    });
    setSelectedId(node.id);
    setView('trajectory');
    requestAnimationFrame(() => {
      const element = panelRef.current?.querySelector<HTMLElement>(`[data-node-id="${node.id}"]`);
      element?.scrollIntoView?.({ block: 'center', behavior: 'smooth' });
    });
  };

  const selectNode = (node: ExecutionNode): void => {
    setSelectedId(node.id);
  };

  const empty = graph.turns.length === 0;
  const filtered = !empty && visibleTurns.length === 0;

  return (
    <section
      ref={panelRef}
      className={`exec-panel${fullscreen ? ' exec-panel-fullscreen' : ''}`}
      aria-label={ui('execution.title')}
      data-testid="execution-panel"
    >
      <header className="exec-head">
        <div className="exec-head-copy">
          <span className="exec-kicker">{ui('execution.kicker')}</span>
          <h2 className="exec-title">{ui('execution.title')}</h2>
        </div>
        <span className={`exec-live${live ? ' exec-live-on' : ''}`}>
          <span className="exec-live-dot" aria-hidden="true" />
          {live ? ui('execution.live') : ui('execution.settled')}
        </span>
      </header>

      <div className={`exec-scroll${selected !== null ? ' exec-scroll-inspect' : ''}`}>
        <div className="exec-summary" data-testid="execution-summary">
          <span>
            <b>{String(graph.turns.length)}</b> {ui('execution.unit.turns')}
          </span>
          <span>
            <b>{String(countKind(graph, 'step'))}</b> {ui('execution.unit.steps')}
          </span>
          <span>
            <b>{String(tools)}</b> {ui('execution.unit.tools')}
          </span>
          <span>
            <b>{String(approvals)}</b> {ui('execution.unit.approvals')}
          </span>
          {subagents > 0 && (
            <span>
              <b>{String(subagents)}</b> {ui('execution.unit.subagents')}
            </span>
          )}
          {errors > 0 && (
            <span className="exec-summary-bad">
              <b>{String(errors)}</b> {ui('execution.unit.problems')}
            </span>
          )}
        </div>

        {reply !== null && digestText !== '' && (
          onJumpToNode === undefined ? (
            <div className="exec-digest exec-digest-static" title={digestText}>
              <span className="exec-digest-kicker">{ui('execution.latestReply')}</span>
              <span className="exec-digest-text">{digestText}</span>
            </div>
          ) : (
            <button
              type="button"
              className="exec-digest"
              title={digestText}
              onClick={() =>
                onJumpToNode(reply.endSeq === undefined ? reply : { ...reply, seq: reply.endSeq })
              }
            >
              <span className="exec-digest-kicker">{ui('execution.latestReply')}</span>
              <span className="exec-digest-text">{digestText}</span>
              <span className="exec-digest-go" aria-hidden="true">
                ›
              </span>
            </button>
          )
        )}

        {plan !== null && planState !== null && onOpenPlan !== undefined && (
          <button type="button" className="exec-plan-context" onClick={onOpenPlan}>
            <span className="exec-plan-kicker">{ui('execution.plan')}</span>
            <span className="exec-plan-fraction">
              {String(planState.completed)} / {String(plan.items.length)}
            </span>
            {planFocus !== null && planFocus !== undefined && (
              <span className="exec-plan-focus">{planFocus.text}</span>
            )}
            <span className="exec-plan-open" aria-hidden="true">
              ›
            </span>
          </button>
        )}

        {graph.unknownEvents > 0 && (
          <p className="exec-note">{ui('execution.unknown', { v1: String(graph.unknownEvents) })}</p>
        )}
        {partial && <p className="exec-note">{ui('execution.partial')}</p>}

        {!empty && (
          <>
            <div className="exec-views" role="tablist" aria-label={ui('execution.view.switch')}>
              {VIEW_META.map((item) => (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  aria-selected={view === item.id}
                  className={`exec-view-tab${view === item.id ? ' exec-view-tab-on' : ''}`}
                  onClick={() => setView(item.id)}
                >
                  <span className="exec-view-glyph" aria-hidden="true">
                    {item.glyph}
                  </span>
                  {ui(item.label)}
                </button>
              ))}
            </div>

            <div className="exec-toolbar" role="toolbar" aria-label={ui('execution.toolbar')}>
              <label className="exec-select-wrap">
                <span className="exec-select-label">{ui('execution.replay')}</span>
                <select
                  className="exec-select"
                  aria-label={ui('execution.replay')}
                  value={focusTurn === null ? '' : String(focusTurn)}
                  onChange={(event) => {
                    const value = event.target.value;
                    setFocusTurn(value === '' ? null : Number(value));
                  }}
                >
                  <option value="">{ui('execution.allTurns')}</option>
                  {graph.turns.map((turn) => (
                    <option key={turn.number} value={String(turn.number)}>
                      {ui('execution.turn', { v1: String(turn.number) })}
                    </option>
                  ))}
                </select>
              </label>
              <button type="button" className="exec-button" onClick={expandAll}>
                {ui('execution.expandAll')}
              </button>
              <button type="button" className="exec-button" onClick={collapseAll}>
                {ui('execution.collapseAll')}
              </button>
              <button
                type="button"
                className={`exec-button${problemOnly ? ' exec-button-on' : ''}`}
                aria-pressed={problemOnly}
                onClick={() => setProblemOnly((current) => !current)}
              >
                {ui('execution.onlyProblems')}
              </button>
              <button
                type="button"
                className={`exec-button${fullscreen ? ' exec-button-on' : ''}`}
                aria-pressed={fullscreen}
                onClick={() => setFullscreen((current) => !current)}
              >
                {fullscreen ? ui('execution.fullscreen.exit') : ui('execution.fullscreen')}
              </button>
            </div>

            <label className="exec-search-wrap">
              <span className="exec-search-glyph" aria-hidden="true">
                ⌕
              </span>
              <input
                type="search"
                className="exec-search"
                value={query}
                placeholder={ui('execution.searchPlaceholder')}
                aria-label={ui('execution.search')}
                onChange={(event) => setQuery(event.target.value)}
              />
              {query !== '' && (
                <button type="button" className="exec-search-clear" aria-label={ui('execution.close')} onClick={() => setQuery('')}>
                  ✕
                </button>
              )}
            </label>
          </>
        )}

        {empty ? (
          <div className="exec-empty" data-testid="execution-empty">
            <span className="exec-empty-glyph" aria-hidden="true">
              ⌁
            </span>
            <p className="exec-empty-title">{ui('execution.empty')}</p>
            <p className="exec-empty-hint">{ui('execution.emptyHint')}</p>
          </div>
        ) : filtered ? (
          <div className="exec-empty" data-testid="execution-filtered">
            <p className="exec-empty-title">{ui('execution.filtered')}</p>
            <button
              type="button"
              className="exec-button"
              onClick={() => {
                setProblemOnly(false);
                setFocusTurn(null);
              }}
            >
              {ui('execution.showAll')}
            </button>
          </div>
        ) : (
          <div className={`exec-view exec-view-${view}`} data-view={view}>
            {view === 'trajectory' && (
              <>
                <MiniTimeline turns={visibleTurns} selected={selected?.id ?? null} onReveal={revealNode} />
                <div className="exec-lanes">
                  {visibleTurns.map((turn) => {
                    const collapsed = collapsedTurns.has(turn.number);
                    const turnTools = countNodes(turn.nodes, 'tool');
                    const turnSteps = countNodes(turn.nodes, 'step');
                    return (
                      <article
                        key={turn.number}
                        className="exec-turn"
                        data-state={turn.state}
                        data-testid={`execution-turn-${String(turn.number)}`}
                      >
                        <button
                          type="button"
                          className="exec-turn-head"
                          aria-expanded={!collapsed}
                          onClick={() => toggleTurn(turn.number)}
                        >
                          <span className={`exec-turn-dot exec-state-${turn.state}`} aria-hidden="true" />
                          <span className="exec-turn-title">{ui('execution.turn', { v1: String(turn.number) })}</span>
                          <span className={`exec-state exec-state-${turn.state}`}>{stateWord(turn.state)}</span>
                          <span className="exec-turn-meta">
                            {ui('execution.turnMeta', {
                              v1: String(turnSteps),
                              v2: String(turnTools),
                            })}
                          </span>
                          <span className="exec-turn-chevron" aria-hidden="true">
                            {collapsed ? '▸' : '▾'}
                          </span>
                        </button>
                        {!collapsed && (
                          <div className="exec-turn-body">
                            {turn.nodes.length === 0 ? (
                              <p className="exec-turn-empty">{ui('execution.turnEmpty')}</p>
                            ) : (
                              <>
                                <NodeList
                                  nodes={turn.nodes}
                                  collapsed={collapsedNodes}
                                  expandedGroups={expandedGroups}
                                  onToggle={toggleNode}
                                  onToggleGroup={toggleGroup}
                                  onSelect={selectNode}
                                  selected={selected?.id ?? null}
                                  query={query}
                                />
                                <OutcomeCard
                                  turn={turn}
                                  outcome={outcomes.get(turn.number) ?? EMPTY_EXECUTION_OUTCOME}
                                  {...(onOpenPlan === undefined ? {} : { onOpenPlan })}
                                  {...(onOpenChanges === undefined ? {} : { onOpenChanges })}
                                />
                              </>
                            )}
                          </div>
                        )}
                      </article>
                    );
                  })}
                </div>
              </>
            )}
            {view === 'timeline' && (
              <TimelineView
                turns={visibleTurns}
                selected={selected?.id ?? null}
                onSelect={selectNode}
                query={query}
              />
            )}
            {view === 'structure' && (
              <StructureView
                turns={visibleTurns}
                expanded={structureExpanded}
                onToggleExpanded={() => setStructureExpanded((current) => !current)}
                collapsed={collapsedNodes}
                expandedGroups={expandedGroups}
                onToggle={toggleNode}
                onToggleGroup={toggleGroup}
                onSelect={selectNode}
                selected={selected?.id ?? null}
                query={query}
              />
            )}
          </div>
        )}
      </div>

      {selected !== null && (
        <Inspector
          node={selected}
          onClose={() => setSelectedId(null)}
          {...(onJumpToNode === undefined ? {} : { onJumpToNode })}
          {...(onOpenEvent === undefined ? {} : { onOpenEvent })}
          {...(onOpenSubagent === undefined ? {} : { onOpenSubagent })}
        />
      )}
    </section>
  );
}
