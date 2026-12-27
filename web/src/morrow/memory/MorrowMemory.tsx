// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 记忆面板：读写 `/api/memory` —— 跨会话、只追加的那份「值得记住的事」。
// 结构取自 Morrow 的 features/memory.tsx（MemoryCenter）：作用域切换 + 列表 +
// 新增框 + 每行的改写与忘记。H 没有向量检索、没有演化建议、没有重要度排序，
// 所以这里一件也不画：一个假按钮比少一个按钮贵得多。
//
// 五条规矩，前四条来自 crates/server/src/memory_route.rs 的模块注释：
//   1. **作用域必须由读者明说。** GET /api/memory 缺省是 global，项目记忆只有在
//      带上 ?scope=project&workspace=<path> 时才看得见。服务端刻意没有「全部」
//      这种语义，所以这里也不做一个：切换器永远画在面板上，读不到东西时读者
//      第一眼看到的是「你正在看哪一边」，而不是一张像是空的表。
//   2. **三态不许压成两态。** 读着、读失败、确实为空是三件事。失败时绝不画空列表：
//      那样会把「没读到」读成「什么都没记住」，而这条存储的全部价值就是让人相信
//      它记得住。
//   3. **忘记是一行新记录，不是撤销。** 折叠之后那一行就不在了，所以先问一句，
//      问句里写清楚没有撤销。
//   4. 空列表是事实：这个作用域确实一条都没有。那就说这一句，并指出另一边。
//   5. 渲染路径只认 props（docs/18 §6）：数据源由外壳注入，缺省才自己用页面
//      token 现建一个客户端，测试直接给一个假的。
import { useCallback, useEffect, useState } from 'react';
import type { JSX } from 'react';
import { captureToken, AgentClient, type MemoryCompactReport, type MemoryEntry, type MemoryExplain, type MemoryList, type MemoryPurgeReport, type MemoryReview, type MemoryScope } from '../../api/core/client';
import { t as ui } from '../../i18n';
import './morrow-memory.css';

/**
 * 面板用到的那三个调用。
 *
 * 不直接收 `AgentApi`：它要求二十多个方法，而这个面板只碰三个。收窄之后
 * MorrowShell 继续按原样 `<MorrowMemory onClose={...} />` 调用（数据源缺省由面板
 * 自己拿），测试也只需要伪造这三个。
 */
export interface MemoryApi {
  /** 读一边。workspace 只在 project 作用域下有意义。 */
  memory(scope: MemoryScope, workspace?: string): Promise<MemoryList>;
  /** 追加一条；回来的那一行用于判断它是否已经替我们合并/忘记了旧条目。 */
  remember(scope: MemoryScope, text: string, workspace?: string): Promise<MemoryEntry>;
  /** 忘记一条：服务端追加一行 forget，不是重写文件。 */
  forget(id: string): Promise<unknown>;
  /**
   * 预览或执行历史重复整理。`dryRun` 为真时只回答计划，一行都不写。
   * 老测试替身可以没有这个方法；没有时面板不画整理入口。
   */
  compact?(scope: MemoryScope, workspace: string, dryRun: boolean): Promise<MemoryCompactReport>;
  /** 只读历史审查：current 加 corrected/forgotten/expired 历史。没有时面板不画历史入口。 */
  history?(scope: MemoryScope, workspace: string): Promise<MemoryReview>;
  /** 预览或执行物理清理：重写 JSONL，抹掉 forgotten/expired 条目。没有时面板不画清理入口。 */
  purge?(scope: MemoryScope, workspace: string, dryRun: boolean): Promise<MemoryPurgeReport>;
  /**
   * 为什么召回：给定查询时活条目的名次、命中的词与原因。没有时面板只做本地过滤，
   * 不画召回解释。
   */
  memoryExplain?(scope: MemoryScope, workspace: string, query: string): Promise<MemoryExplain>;
}

export interface MorrowMemoryProps {
  /** 当前面板看的是哪一边的记忆。缺省全局：那是服务端的缺省，也是跨会话的那一份。 */
  scope?: MemoryScope;
  /** 项目作用域点名的工作区。没有它，项目记忆查不出来（服务端 422 或空）。 */
  workspace?: string;
  /** 数据源。由外壳注入；不给时面板用页面 token 现建一个客户端。 */
  source?: MemoryApi;
  onClose: () => void;
}

/** 缺省数据源：和 MorrowConnectors 一样，用页面的 token 现建一个客户端，只建一次。 */
let sharedClient: AgentClient | null = null;
function defaultSource(): MemoryApi {
  sharedClient ??= new AgentClient({ token: captureToken() });
  return sharedClient;
}

/** 时间：记忆的 ts 是毫秒。0 或缺字段说「不知道」，不是 1970 年。 */
function formatWhen(ms: number): string {
  if (ms <= 0) return ui('morrow.memory.unknownTime');
  const date = new Date(ms);
  const pad = (n: number): string => String(n).padStart(2, '0');
  return (
    String(date.getFullYear()) +
    '-' +
    pad(date.getMonth() + 1) +
    '-' +
    pad(date.getDate()) +
    ' ' +
    pad(date.getHours()) +
    ':' +
    pad(date.getMinutes())
  );
}

function reason(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

const SCOPE_TITLE: Record<MemoryScope, string> = {
  project: 'morrow.memory.scope.project',
  global: 'morrow.memory.scope.global',
};

const RECORD_STATE_TITLE: Record<MemoryReview['history'][number]['state'], string> = {
  current: 'morrow.memory.state.current',
  corrected: 'morrow.memory.state.corrected',
  forgotten: 'morrow.memory.state.forgotten',
  expired: 'morrow.memory.state.expired',
};

const REASON_TITLE: Record<MemoryExplain['entries'][number]['reasons'][number], string> = {
  current: 'morrow.memory.explain.reason.current',
  scope: 'morrow.memory.explain.reason.scope',
  'query-match': 'morrow.memory.explain.reason.queryMatch',
  'no-query-match': 'morrow.memory.explain.reason.noQueryMatch',
  'newest-first': 'morrow.memory.explain.reason.newestFirst',
};

const ORDER_TITLE: Record<MemoryExplain['order'], string> = {
  relevance: 'morrow.memory.explain.order.relevance',
  'newest-first': 'morrow.memory.explain.order.newestFirst',
};

export function MorrowMemory({
  scope: initialScope = 'global',
  workspace = '',
  source,
  onClose,
}: MorrowMemoryProps): JSX.Element {
  const [scope, setScope] = useState<MemoryScope>(initialScope);
  /** 读到的列表；null 表示「这一次还没读到」，它和空列表是两件事。 */
  const [report, setReport] = useState<MemoryList | null>(null);
  /** 读失败的那句话。非 null 时列表一个都不画。 */
  const [error, setError] = useState<string | null>(null);
  /** 写失败（加一条、忘一条）的那句话。它不动列表，只在下面说一句。 */
  const [actionError, setActionError] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const [saving, setSaving] = useState(false);
  /** 正在等确认的那一行。记忆没有撤销，所以删除永远先问。 */
  const [pendingId, setPendingId] = useState<string | null>(null);
  /** 正在改写的那一行，以及它的草稿。改写不是原地覆盖，见 saveEdit。 */
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState('');
  /** 预览到的整理计划；非 null 时画确认块，绝不直接落盘。 */
  const [compactPlan, setCompactPlan] = useState<MemoryCompactReport | null>(null);
  /** 预览到的物理清理计划；非 null 时画确认块，绝不直接重写文件。 */
  const [purgePlan, setPurgePlan] = useState<MemoryPurgeReport | null>(null);
  /** 重读的计数器：写完不加一条对应关系，直接让服务端把折叠后的结果再说一遍。 */
  const [nonce, setNonce] = useState(0);
  /** 搜索框：只过滤当前已读到的活条目，不重新请求。 */
  const [query, setQuery] = useState('');
  /** 历史审查结果；null 表示还没请求过。 */
  const [history, setHistory] = useState<MemoryReview | null>(null);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [historyLoading, setHistoryLoading] = useState(false);
  /** 召回解释：只在查询非空且数据源支持时请求；null 表示当前没有可画的解释。 */
  const [explanation, setExplanation] = useState<MemoryExplain | null>(null);
  const [explainError, setExplainError] = useState<string | null>(null);

  // 项目记忆按工作区查。没有工作区路径就不发请求：那个「空」是假的空，正是这份
  // 面板最不该说出口的一句话。
  const blocked = scope === 'project' && workspace.trim() === '';

  useEffect(() => {
    if (blocked) {
      // 作用域被切到一个没有工作区的项目：旧计划属于另一个查询，不能再留着。
      setCompactPlan(null);
      setPurgePlan(null);
      return;
    }
    let live = true;
    const api = source ?? defaultSource();
    setError(null);
    setCompactPlan(null);
    setPurgePlan(null);
    api.memory(scope, scope === 'project' ? workspace : '').then(
      (list) => {
        if (!live) return;
        setReport(list);
        setError(null);
      },
      (failure: unknown) => {
        if (!live) return;
        // 失败时把列表清掉：错误和空列表同屏，读者会以为记忆是空的。
        setReport(null);
        setError(reason(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [blocked, source, scope, workspace, nonce]);

  const chooseScope = useCallback(
    (next: MemoryScope) => {
      if (next === scope) return;
      setExplanation(null);
      setExplainError(null);
      // 列表属于另一个作用域，留着它就是在展示一份没被请求过的数据。
      setScope(next);
      setReport(null);
      setPendingId(null);
      setEditingId(null);
      setCompactPlan(null);
      setPurgePlan(null);
      setActionError(null);
      setQuery('');
      setHistory(null);
      setHistoryError(null);
    },
    [scope],
  );

  const submit = useCallback(async () => {
    const text = draft.trim();
    if (text === '' || blocked || saving) return;
    const api = source ?? defaultSource();
    setSaving(true);
    setActionError(null);
    try {
      await api.remember(scope, text, scope === 'project' ? workspace : '');
      // 写完重读：服务端分配的 seq、落盘的时间、折叠后的顺序，都只有它说得准。
      setDraft('');
      setNonce((n) => n + 1);
    } catch (failure: unknown) {
      setActionError(reason(failure));
    } finally {
      setSaving(false);
    }
  }, [blocked, draft, saving, scope, source, workspace]);

  const confirmForget = useCallback(
    async (id: string) => {
      const api = source ?? defaultSource();
      setSaving(true);
      setActionError(null);
      try {
        await api.forget(id);
        setPendingId(null);
        setNonce((n) => n + 1);
      } catch (failure: unknown) {
        setActionError(reason(failure));
      } finally {
        setSaving(false);
      }
    },
    [source],
  );

  const beginEdit = useCallback((entry: MemoryEntry) => {
    setPendingId(null);
    setEditingId(entry.id);
    setEditDraft(entry.text);
    setActionError(null);
  }, []);

  const saveEdit = useCallback(
    async (entry: MemoryEntry) => {
      const text = editDraft.trim();
      if (text === '' || saving) return;
      // 原文没变就不写：remember 会按同文本去重，接着 forget 会把这一条删掉。
      if (text === entry.text.trim()) {
        setEditingId(null);
        return;
      }
      const api = source ?? defaultSource();
      setSaving(true);
      setActionError(null);
      let appended = false;
      try {
        // 记忆是只追加的：先写新条目，再忘记旧条目。两步之间失败最多留下重复，
        // 不会把旧内容先删掉。remember 也可能已经做了近义归并并替我们忘记了旧条目，
        // 这时再 forget 一次会得到 404；看它的 supersedes 再决定第二步。
        const saved = await api.remember(scope, text, scope === 'project' ? workspace : '');
        appended = true;
        if (saved.id === entry.id || saved.supersedes === entry.id) {
          setEditingId(null);
          setNonce((n) => n + 1);
          return;
        }
        await api.forget(entry.id);
        setEditingId(null);
        setNonce((n) => n + 1);
      } catch (failure: unknown) {
        // 如果是第二步失败，列表里现在可能同时有新旧两条。重读，让读者看见真实的
        // 折叠结果，而不是听界面猜。
        setActionError(appended ? ui('morrow.memory.editPartial') : reason(failure));
        if (appended) setNonce((n) => n + 1);
      } finally {
        setSaving(false);
      }
    },
    [editDraft, saving, scope, source, workspace],
  );

  const previewCompact = useCallback(async () => {
    const api = source ?? defaultSource();
    if (blocked || saving || api.compact === undefined) return;
    setSaving(true);
    setActionError(null);
    setCompactPlan(null);
    try {
      // 先预览。整理可能让多条旧记忆退场，不能点一下就落盘。
      const plan = await api.compact(scope, scope === 'project' ? workspace : '', true);
      setCompactPlan(plan);
    } catch (failure: unknown) {
      setActionError(reason(failure));
    } finally {
      setSaving(false);
    }
  }, [blocked, saving, scope, source, workspace]);

  const applyCompact = useCallback(async () => {
    const api = source ?? defaultSource();
    if (saving || api.compact === undefined) return;
    setSaving(true);
    setActionError(null);
    try {
      await api.compact(scope, scope === 'project' ? workspace : '', false);
      setCompactPlan(null);
      // 重读，不在这里猜哪些条目被折叠掉了。
      setNonce((n) => n + 1);
    } catch (failure: unknown) {
      setActionError(reason(failure));
    } finally {
      setSaving(false);
    }
  }, [saving, scope, source, workspace]);

  const previewPurge = useCallback(async () => {
    const api = source ?? defaultSource();
    if (blocked || saving || api.purge === undefined) return;
    setSaving(true);
    setActionError(null);
    setPurgePlan(null);
    try {
      const plan = await api.purge(scope, scope === 'project' ? workspace : '', true);
      setPurgePlan(plan);
    } catch (failure: unknown) {
      setActionError(reason(failure));
    } finally {
      setSaving(false);
    }
  }, [blocked, saving, scope, source, workspace]);

  const applyPurge = useCallback(async () => {
    const api = source ?? defaultSource();
    if (saving || api.purge === undefined) return;
    setSaving(true);
    setActionError(null);
    try {
      await api.purge(scope, scope === 'project' ? workspace : '', false);
      setPurgePlan(null);
      setHistory(null);
      setNonce((n) => n + 1);
    } catch (failure: unknown) {
      setActionError(reason(failure));
    } finally {
      setSaving(false);
    }
  }, [saving, scope, source, workspace]);

  const loadHistory = useCallback(async () => {
    const api = source ?? defaultSource();
    if (blocked || api.history === undefined) return;
    setHistoryLoading(true);
    setHistoryError(null);
    try {
      const review = await api.history(scope, scope === 'project' ? workspace : '');
      setHistory(review);
    } catch (failure: unknown) {
      setHistoryError(reason(failure));
      setHistory(null);
    } finally {
      setHistoryLoading(false);
    }
  }, [blocked, scope, source, workspace]);

  // 召回解释跟着搜索框走：有查询且数据源支持时才请求；服务端用与模型召回同一套
  // 词法打分，面板只负责把它给的名次、命中词和原因画出来。
  useEffect(() => {
    const asked = query.trim();
    const api = source ?? defaultSource();
    if (blocked || asked === '' || api.memoryExplain === undefined) {
      setExplanation(null);
      setExplainError(null);
      return;
    }
    let live = true;
    setExplainError(null);
    api.memoryExplain(scope, scope === 'project' ? workspace : '', asked).then(
      (next) => {
        if (!live) return;
        setExplanation(next);
        setExplainError(null);
      },
      (failure: unknown) => {
        if (!live) return;
        setExplanation(null);
        setExplainError(reason(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [blocked, nonce, query, scope, source, workspace]);

  const entries = report === null ? [] : report.entries;
  const needle = query.trim().toLowerCase();
  const visibleEntries =
    needle === ''
      ? entries
      : entries.filter(
          (entry) =>
            entry.text.toLowerCase().includes(needle) ||
            (entry.sourceSession ?? '').toLowerCase().includes(needle),
        );

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.memory.aria')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.memory.title')}</span>
        <span className="mo-spacer" />
        <button
          type="button"
          className="mo-canvas-close"
          onClick={onClose}
          title={ui('morrow.memory.collapse')}
        >
          {ui('morrow.memory.collapse')}
        </button>
      </header>
      <div className="mo-canvas-body">
        <p className="mo-mem-note">
          {scope === 'global'
            ? ui('morrow.memory.noteGlobal')
            : ui('morrow.memory.noteProject')}
        </p>
        {/* 切换器永远画出来，哪怕这次读失败了：它回答的是「你在看哪一边」，
            而这正是记忆为空时最容易被误解的地方。 */}
        <div className="mo-mem-scopes" role="group" aria-label={ui('morrow.memory.scopeGroup')}>
          {(['project', 'global'] as const).map((value) => (
            <button
              key={value}
              type="button"
              className={'mo-mem-scope' + (value === scope ? ' is-on' : '')}
              aria-pressed={value === scope}
              onClick={() => chooseScope(value)}
            >
              {ui(SCOPE_TITLE[value])}
            </button>
          ))}
        </div>
        {/* 项目记忆是按工作区筛的，所以「在查哪一个」必须写在面板上：同一个路径下
            没有记忆，和这个面板根本没在查，长得一模一样。 */}
        {scope === 'project' && workspace !== '' ? (
          <p className="mo-mem-workspace mo-mono">
            {ui('morrow.memory.workspace', { v1: workspace })}
          </p>
        ) : null}

        {/* 整理入口只对能读到的列表开放。它先 dry-run，确认块里再决定是否落盘；
            没有 compact 方法的老替身不画入口，免得点出一个不存在的请求。 */}
        {(source ?? defaultSource()).history !== undefined || (source ?? defaultSource()).compact !== undefined || (source ?? defaultSource()).purge !== undefined ? (
          <div className="mo-mem-compact">
            {(source ?? defaultSource()).history === undefined ? null : (
              <button
                type="button"
                className="mo-mem-compact-btn mo-mem-history-btn"
                disabled={historyLoading || report === null || saving}
                onClick={() => {
                  void loadHistory();
                }}
              >
                {history === null
                  ? ui('morrow.memory.history')
                  : ui('morrow.memory.historyRefresh')}
              </button>
            )}
            {(source ?? defaultSource()).compact === undefined ? null : (
              <button
                type="button"
                className="mo-mem-compact-btn"
                disabled={saving || report === null}
                onClick={() => {
                  void previewCompact();
                }}
              >
                {ui('morrow.memory.compact')}
              </button>
            )}
            {(source ?? defaultSource()).purge === undefined ? null : (
              <button
                type="button"
                className="mo-mem-compact-btn mo-mem-purge-btn"
                disabled={saving || report === null}
                onClick={() => {
                  void previewPurge();
                }}
              >
                {ui('morrow.memory.purge')}
              </button>
            )}
          </div>
        ) : null}

        {historyError === null ? null : (
          <p className="mo-mem-action-error" role="status">
            {ui('morrow.memory.historyError', { v1: historyError })}
          </p>
        )}
        {history === null ? null : (
          <div className="mo-mem-history">
            <p className="mo-mem-history-title">
              {ui('morrow.memory.historyTitle', { v1: String(history.history.length) })}
            </p>
            {history.history.length === 0 ? (
              <p className="mo-mem-note">{ui('morrow.memory.historyEmpty')}</p>
            ) : (
              <ul className="mo-mem-history-list">
                {history.history.map((record) => (
                  <li key={record.entry.id} className="mo-mem-history-row">
                    <span className="mo-mem-badge">
                      {ui(RECORD_STATE_TITLE[record.state])}
                    </span>{' '}
                    {record.entry.kind === 'todo' ? (
                      <span className="mo-mem-badge mo-mem-todo">
                        {ui('morrow.memory.kind.todo')}
                      </span>
                    ) : null}{' '}
                    <span className="mo-mem-history-text">{record.entry.text}</span>
                    <span className="mo-mem-meta mo-mono">
                      #{record.entry.seq} · {formatWhen(record.entry.ts)}
                      {record.entry.sourceSession === undefined
                        ? ''
                        : ' · ' + ui('morrow.memory.source', { v1: record.entry.sourceSession })}
                      {record.entry.confidence === undefined
                        ? ''
                        : ' · ' +
                          ui('morrow.memory.confidence', { v1: String(record.entry.confidence) })}
                      {record.entry.expiresAt === undefined
                        ? ''
                        : ' · ' +
                          ui('morrow.memory.expires', { v1: formatWhen(record.entry.expiresAt) })}
                    </span>
                    <p className="mo-mem-hint">{record.detail}</p>
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}

        {compactPlan === null ? null : (
          <div className="mo-mem-ask mo-mem-compact-plan" role="group" aria-label={ui('morrow.memory.compactGroup')}>
            {compactPlan.forgotten.length === 0 ? (
              <p className="mo-mem-ask-text">
                {ui('morrow.memory.compactNone', { v1: String(compactPlan.considered) })}
              </p>
            ) : (
              <>
                <p className="mo-mem-ask-text">
                  {ui('morrow.memory.compactPlan', {
                    v1: String(compactPlan.forgotten.length),
                    v2: String(compactPlan.kept),
                  })}
                </p>
                <ul className="mo-mem-compact-list">
                  {compactPlan.forgotten.map((item) => (
                    <li key={item.id}>
                      #{item.seq} {item.text} → #{item.keptSeq} {item.keptText}
                    </li>
                  ))}
                </ul>
              </>
            )}
            <div className="mo-mem-ask-actions">
              {compactPlan.forgotten.length === 0 ? null : (
                <button
                  type="button"
                  className="mo-mem-confirm"
                  disabled={saving}
                  onClick={() => {
                    void applyCompact();
                  }}
                >
                  {ui('morrow.memory.compactConfirm')}
                </button>
              )}
              <button
                type="button"
                className="mo-mem-cancel"
                onClick={() => setCompactPlan(null)}
              >
                {ui('morrow.memory.cancel')}
              </button>
            </div>
          </div>
        )}

        {purgePlan === null ? null : (
          <div className="mo-mem-ask mo-mem-purge-plan" role="group" aria-label={ui('morrow.memory.purgeGroup')}>
            {purgePlan.removed === 0 ? (
              <p className="mo-mem-ask-text">{ui('morrow.memory.purgeNone')}</p>
            ) : (
              <p className="mo-mem-ask-text">
                {ui('morrow.memory.purgePlan', {
                  v1: String(purgePlan.removed),
                  v2: String(purgePlan.rowsRemoved),
                  v3: String(purgePlan.kept),
                })}
              </p>
            )}
            <div className="mo-mem-ask-actions">
              {purgePlan.removed === 0 ? null : (
                <button
                  type="button"
                  className="mo-mem-confirm mo-mem-purge-confirm"
                  disabled={saving}
                  onClick={() => {
                    void applyPurge();
                  }}
                >
                  {ui('morrow.memory.purgeConfirm')}
                </button>
              )}
              <button
                type="button"
                className="mo-mem-cancel"
                onClick={() => setPurgePlan(null)}
              >
                {ui('morrow.memory.cancel')}
              </button>
            </div>
          </div>
        )}

        {blocked ? (
          <p className="mo-mem-note">{ui('morrow.memory.blockedNote')}</p>
        ) : error !== null ? (
          <div className="mo-mem-error" role="status">
            <p className="mo-mem-error-title">{ui('morrow.memory.errorTitle')}</p>
            <p className="mo-mem-error-body">{error}</p>
            <p className="mo-mem-note">{ui('morrow.memory.errorNotProof')}</p>
            <button
              type="button"
              className="mo-mem-retry"
              onClick={() => setNonce((n) => n + 1)}
            >
              {ui('morrow.memory.retry')}
            </button>
          </div>
        ) : report === null ? (
          <p className="mo-mem-loading">
            {ui('morrow.memory.loading', { v1: ui(SCOPE_TITLE[scope]) })}
          </p>
        ) : (
          <>
            <p className="mo-mem-path mo-mono">{report.path === '' ? '' : report.path}</p>
            {entries.length === 0 ? null : (
              <input
                type="search"
                className="mo-mem-search"
                value={query}
                aria-label={ui('morrow.memory.searchAria')}
                placeholder={ui('morrow.memory.searchPlaceholder')}
                onChange={(event) => setQuery(event.target.value)}
              />
            )}
            {needle === '' ? null : explainError !== null ? (
              <p className="mo-mem-action-error mo-mem-explain-error" role="status">
                {ui('morrow.memory.explain.error', { v1: explainError })}
              </p>
            ) : explanation === null ? null : (
              <div className="mo-mem-explain">
                <p className="mo-mem-explain-title">
                  {ui('morrow.memory.explain.title')} · {ui(ORDER_TITLE[explanation.order])}
                </p>
                <ol className="mo-mem-explain-list">
                  {explanation.entries.map((item) => (
                    <li key={item.entry.id} className="mo-mem-explain-row">
                      <span className="mo-mem-explain-rank mo-mono">#{item.rank}</span>{' '}
                      <span className="mo-mem-explain-text">{item.entry.text}</span>
                      <span className="mo-mem-explain-why">
                        {item.reasons.map((code) => (
                          <span key={code} className="mo-mem-badge mo-mem-explain-reason">
                            {ui(REASON_TITLE[code])}
                          </span>
                        ))}
                        {item.matchedTerms.length === 0 ? null : (
                          <span className="mo-mem-explain-terms">
                            {ui('morrow.memory.explain.matched', {
                              v1: item.matchedTerms.join(', '),
                            })}
                          </span>
                        )}
                      </span>
                    </li>
                  ))}
                </ol>
              </div>
            )}
            {entries.length === 0 ? (
              <p className="mo-mem-empty">
                {ui('morrow.memory.emptySelf')}
                {scope === 'global'
                  ? ui('morrow.memory.emptyHintProject')
                  : ui('morrow.memory.emptyHintGlobal')}
              </p>
            ) : visibleEntries.length === 0 ? (
              <p className="mo-mem-empty">{ui('morrow.memory.searchEmpty')}</p>
            ) : (
              <ul className="mo-mem-list">
                {visibleEntries.map((entry: MemoryEntry) => (
                  <li key={entry.id} className="mo-mem-row">
                    {editingId === entry.id ? (
                      <div className="mo-mem-editor">
                        <textarea
                          className="mo-mem-input mo-mem-edit-input"
                          value={editDraft}
                          aria-label={ui('morrow.memory.editAria', { v1: entry.text })}
                          onChange={(event) => setEditDraft(event.target.value)}
                          rows={3}
                        />
                        <div className="mo-mem-editor-actions">
                          <button
                            type="button"
                            className="mo-mem-save"
                            disabled={saving || editDraft.trim() === ''}
                            onClick={() => {
                              void saveEdit(entry);
                            }}
                          >
                            {ui('morrow.memory.save')}
                          </button>
                          <button
                            type="button"
                            className="mo-mem-cancel"
                            onClick={() => setEditingId(null)}
                          >
                            {ui('morrow.memory.editCancel')}
                          </button>
                        </div>
                        <p className="mo-mem-hint">{ui('morrow.memory.editHint')}</p>
                      </div>
                    ) : (
                      <>
                        {entry.kind === 'todo' ? (
                          <span className="mo-mem-badge mo-mem-todo">
                            {ui('morrow.memory.kind.todo')}
                          </span>
                        ) : null}
                        <p className="mo-mem-text">{entry.text}</p>
                        <div className="mo-mem-row-actions">
                          <button
                            type="button"
                            className="mo-mem-edit"
                            onClick={() => beginEdit(entry)}
                            disabled={pendingId !== null || editingId !== null || saving}
                            aria-label={ui('morrow.memory.editAria', { v1: entry.text })}
                          >
                            {ui('morrow.memory.edit')}
                          </button>
                          <button
                            type="button"
                            className="mo-mem-forget"
                            onClick={() => setPendingId(entry.id)}
                            disabled={pendingId !== null || editingId !== null || saving}
                            aria-label={ui('morrow.memory.forgetAria', { v1: entry.text })}
                          >
                            {ui('morrow.memory.forget')}
                          </button>
                        </div>
                      </>
                    )}
                    <span className="mo-mem-meta mo-mono">
                      #{entry.seq} · {formatWhen(entry.ts)}
                      {entry.workspace === '' ? '' : ' · ' + entry.workspace}
                      {entry.supersedes === undefined ? '' : ' · ' + ui('morrow.memory.supersedes')}
                      {entry.sourceSession === undefined
                        ? ''
                        : ' · ' + ui('morrow.memory.source', { v1: entry.sourceSession })}
                      {entry.confidence === undefined
                        ? ''
                        : ' · ' +
                          ui('morrow.memory.confidence', { v1: String(entry.confidence) })}
                      {entry.expiresAt === undefined
                        ? ''
                        : ' · ' + ui('morrow.memory.expires', { v1: formatWhen(entry.expiresAt) })}
                    </span>
                    {pendingId === entry.id ? (
                      <div className="mo-mem-ask" role="group" aria-label={ui('morrow.memory.confirmGroup')}>
                        <p className="mo-mem-ask-text">
                          {ui('morrow.memory.confirmQuestion')}
                        </p>
                        <div className="mo-mem-ask-actions">
                          <button
                            type="button"
                            className="mo-mem-confirm"
                            disabled={saving}
                            onClick={() => {
                              void confirmForget(entry.id);
                            }}
                          >
                            {ui('morrow.memory.confirmDelete')}
                          </button>
                          <button
                            type="button"
                            className="mo-mem-cancel"
                            onClick={() => setPendingId(null)}
                          >
                            {ui('morrow.memory.cancel')}
                          </button>
                        </div>
                      </div>
                    ) : null}
                  </li>
                ))}
              </ul>
            )}
          </>
        )}

        {actionError === null ? null : (
          <p className="mo-mem-action-error" role="status">
            {actionError}
          </p>
        )}

        <div className="mo-mem-add">
          <textarea
            className="mo-mem-input"
            value={draft}
            aria-label={ui('morrow.memory.newAria', { v1: ui(SCOPE_TITLE[scope]) })}
            placeholder={
              blocked
                ? ui('morrow.memory.placeholderBlocked')
                : ui('morrow.memory.placeholder')
            }
            disabled={blocked}
            onChange={(event) => setDraft(event.target.value)}
            rows={3}
          />
          <div className="mo-mem-add-actions">
            <button
              type="button"
              className="mo-mem-submit"
              disabled={blocked || saving || draft.trim() === ''}
              onClick={() => {
                void submit();
              }}
            >
              {ui('morrow.memory.remember')}
            </button>
            <p className="mo-mem-hint">
              {ui('morrow.memory.writeHint', { v1: ui(SCOPE_TITLE[scope]) })}
            </p>
          </div>
        </div>
      </div>
    </section>
  );
}
