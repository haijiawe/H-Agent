// 会话统计条：composer 上方那一条「N 轮 · M 步 / 模型用时 / 工具用时」。
//
// 画它的是逐字搬来的 StatsPills（vendor/chat/chat/StatsPills.tsx），这里只提供它
// 要的三个座位：会话快照、服务端投影（本树没有，如实返回 undefined，让它走原件
// 自带的窗口折叠）、呈现策略。数字全部来自 state/transcript/sessionStats.ts 折出来的真实
// 时间戳；探不出来的（首 token 时刻）留空，绝不补零。
import { useMemo } from 'react';
import { ActivityPill, UsagePill } from '../../vendor/chat/chat/StatsPills';
import { EMPTY_CHAT_SNAPSHOT } from '../../vendor/chat/contract/snapshot';
import type { ChatSnapshot } from '../../vendor/chat/contract/snapshot';
import type { PerformanceUsageMode } from '../../vendor/chat/contract/slots';
import type { UseProjection } from '../../vendor/chat/shims/session-controller';
import { statsNodesOf, tokenUsageOf, latestTokenUsageOf, cacheFactsOf, contextFactsOf } from '../../state/transcript/sessionStats';
import type { CacheFacts } from '../../state/transcript/sessionStats';
import type { Row } from '../../state/transcript/rows';
import { statsCountText } from '../../i18n';
import { t } from './chatSeats';
import { ContextLedger } from './ContextLedger';

export interface ChatStatsBarProps {
  rows: readonly Row[];
  /**
   * 行的新鲜度信号：`rows` 是累加器内部那个数组，push 进去时身份不变，
   * 只依赖它会让统计停在第一次算出来的结果上（Transcript 踩过同一个坑）。
   */
  rowKeys: readonly string[];
}

/**
 * 本树没有服务端投影；返回 undefined 让原件退到自己的窗口折叠。
 * `tokenUsage` 是例外：它由本文件从行投影折出来（见 state/transcript/sessionStats.ts），
 * 因为「计费输入的三个桶」不是一个窗口折叠，而是整份日志的账。
 */
const NO_PROJECTION: UseProjection = () => undefined;

/** 详细档：显示轮/步与耗时；紧凑档在本树没有解码速度可报，会什么都不画。 */
const USE_PERFORMANCE_USAGE = <T,>(selector: (value: PerformanceUsageMode) => T): T => selector('detailed');

// 取值认不出来就原样显示：一个供应商新造的词，比一个编出来的中文译名更诚实。
const MODE_KEYS: Record<string, string> = {
  automatic: 'cache.mode.automatic',
  explicit: 'cache.mode.explicit',
  unknown: 'cache.mode.unknown',
};
const SCOPE_KEYS: Record<string, string> = {
  shared: 'cache.scope.shared',
  account: 'cache.scope.account',
  unknown: 'cache.scope.unknown',
};

function labelFor(table: Record<string, string>, value: string): string {
  const key = table[value];
  return key === undefined ? value : t(key);
}

function policyLabel(facts: CacheFacts): string {
  const mode = facts.mode === undefined ? '—' : labelFor(MODE_KEYS, facts.mode);
  return facts.scope === undefined ? mode : `${mode}/${labelFor(SCOPE_KEYS, facts.scope)}`;
}

/**
 * 统计条右侧那枚只读的缓存账。文字只放最常看的两个事实（策略、裁了几条），
 * 悬停再给全：线路、改历史许可、字节、被拒次数、以及旧日志的次数。
 * 这里不画「前缀断裂」——那是 `haijiawe trace` 的判断，前端再算一份只会得到第二个答案。
 */
function cacheBadge(facts: CacheFacts): { text: string; title: string } {
  const policy = policyLabel(facts);
  let text = t('cache.pill', { policy });
  if (facts.pruned > 0) text += ` · ${t('cache.pill.pruned', { count: String(facts.pruned) })}`;
  if (facts.blocked > 0) text += ` · ${t('cache.pill.blocked')}`;
  const lines = [t('cache.title.policy', { policy, provider: facts.provider ?? '—' })];
  if (facts.rewrite === true) lines.push(t('cache.title.rewrite.allowed'));
  if (facts.rewrite === false) lines.push(t('cache.title.rewrite.denied'));
  if (facts.pruned > 0) {
    lines.push(t('cache.title.pruned', { count: String(facts.pruned), bytes: String(facts.prunedBytes) }));
  }
  if (facts.blocked > 0) lines.push(t('cache.title.blocked', { count: String(facts.blocked) }));
  if (facts.undeclared > 0) lines.push(t('cache.title.undeclared', { count: String(facts.undeclared) }));
  return { text, title: lines.join('\n') };
}

export function ChatStatsBar({ rows, rowKeys }: ChatStatsBarProps) {
  const nodes = useMemo(() => statsNodesOf(rows), [rows, rowKeys]);
  // 拆不开用量时是 undefined：用量条自己会隐藏，不画一个猜出来的拆分。
  // 最近一次单独留在 `latest` 里：整场均值会被冷启动拉低，两个数一起读才不误导。
  const latestUsage = useMemo(() => latestTokenUsageOf(rows), [rows, rowKeys]);
  const tokenUsage = useMemo(() => {
    const total = tokenUsageOf(rows);
    return total === undefined || latestUsage === undefined ? total : { ...total, latest: latestUsage };
  }, [rows, rowKeys, latestUsage]);
  // 日志里没有任何 request/context 时返回 undefined：没有请求就没有账，不画。
  const cache = useMemo(() => cacheFactsOf(rows), [rows, rowKeys]);
  // A context row alone is a reason to draw the strip: the operator can inspect
  // a request even when no turn/tool timing is available (for example, a
  // request that failed before producing an answer).
  const context = useMemo(() => contextFactsOf(rows), [rows, rowKeys]);
  // 一条「未知/未知」不是缓存事实，只是缺记录。没有策略、也没有裁剪或
  // 拦截数字时把这一枚藏起来，别让统计条用问号占掉最贵的一行。
  const cacheKnown = cache !== undefined
    && ((cache.mode !== undefined && cache.mode !== 'unknown')
      || (cache.scope !== undefined && cache.scope !== 'unknown')
      || cache.pruned > 0
      || cache.blocked > 0);
  const cacheNote = cacheKnown ? cacheBadge(cache) : undefined;
  const useProjection: UseProjection = <K extends keyof import('../../vendor/chat/shims/session-controller').ProjectionMap>(
    key: K,
  ) => (key === 'tokenUsage' ? (tokenUsage as never) : undefined);
  const snapshot = useMemo<ChatSnapshot>(() => ({
    ...EMPTY_CHAT_SNAPSHOT,
    legacy: { ...EMPTY_CHAT_SNAPSHOT.legacy, nodes },
  }), [nodes]);
  // 原件的座位签名是选择器钩子；这里它就是「对这份快照取值」，不需要订阅。
  const useChat = <U,>(selector: (value: ChatSnapshot) => U): U => selector(snapshot);
  if (nodes.length === 0 && context === undefined) return null;
  // The vendored pill asks for one template with two counts. Give it units that
  // already agree with their count, so English does not say "1 turns · 1 steps".
  const statsT: typeof t = (key, params) => {
    if (key === 'stats.counts') {
      return statsCountText(Number(params?.['turns'] ?? 0), Number(params?.['steps'] ?? 0));
    }
    return t(key, params);
  };
  return (
    <div className="chat-stats" data-chat-stats>
      <ActivityPill useChat={useChat} useProjection={NO_PROJECTION} usePerformanceUsage={USE_PERFORMANCE_USAGE} t={statsT} />
      <UsagePill useChat={useChat} useProjection={useProjection} usePerformanceUsage={USE_PERFORMANCE_USAGE} t={t} />
      {cacheNote === undefined ? null : (
        <span className="chat-cache" title={cacheNote.title} data-chat-cache>{cacheNote.text}</span>
      )}
      <ContextLedger rows={rows} rowKeys={rowKeys} />
    </div>
  );
}
