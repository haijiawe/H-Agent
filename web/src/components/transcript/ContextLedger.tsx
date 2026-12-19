// The context ledger: what the newest request actually sent, and how much of a
// declared window that occupied.
//
// It is a disclosure, not a dashboard. The chip is one line in the stats row;
// opening it shows the fields `request/context` and the matching assistant
// usage recorded. Every missing field renders as an em dash, because "not
// recorded" and "zero" are different facts and a context gauge that invents the
// first one is worse than no gauge.
import { useMemo } from 'react';
import { formatTokens } from '../../vendor/chat/chat/token-format';
import { contextFactsOf } from '../../state/transcript/sessionStats';
import type { Row } from '../../state/transcript/rows';
import { t } from './chatSeats';
import './context-ledger.css';

export interface ContextLedgerProps {
  rows: readonly Row[];
  rowKeys: readonly string[];
}

function exact(value: number | undefined): string {
  return value === undefined ? '—' : formatTokens(value, t);
}

function bytes(value: number | undefined): string {
  if (value === undefined) return '—';
  if (value < 1024) return `${String(value)} B`;
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KB`;
  return `${(value / (1024 * 1024)).toFixed(1)} MB`;
}

export function ContextLedger({ rows, rowKeys }: ContextLedgerProps) {
  const facts = useMemo(() => contextFactsOf(rows), [rows, rowKeys]);
  if (facts === undefined) return null;

  const percent =
    facts.contextWindow !== undefined &&
    facts.contextWindow > 0 &&
    facts.promptTokens !== undefined
      ? Math.min(100, (facts.promptTokens / facts.contextWindow) * 100)
      : null;
  const tone = percent === null ? 'plain' : percent >= 90 ? 'bad' : percent >= 75 ? 'warn' : 'good';
  const percentText = percent === null ? null : `${percent < 10 ? percent.toFixed(1) : String(Math.round(percent))}%`;
  const summary = percentText ?? (facts.promptTokens === undefined ? '—' : exact(facts.promptTokens));

  return (
    <details className="context-ledger" data-context-ledger>
      <summary
        className={`context-pill context-pill-${tone}`}
        title={t('上下文账：展开查看最近一次请求携带了什么')}
      >
        <span className="context-pill-label">{t('上下文')}</span>
        <span className="context-pill-value">{summary}</span>
        {percent === null ? null : (
          <span className="context-meter" aria-hidden="true">
            <span style={{ width: `${String(percent)}%` }} />
          </span>
        )}
      </summary>
      <div className="context-panel" role="group" aria-label={t('上下文账')}>
        <div className="context-panel-head">
          <strong>{t('最近一次请求')}</strong>
          <span className="muted">{facts.model ?? t('模型未记录')}</span>
        </div>
        <dl className="context-grid">
          <dt>{t('线路')}</dt>
          <dd className="mono">{facts.provider ?? '—'}</dd>
          <dt>{t('消息')}</dt>
          <dd>{exact(facts.messages)}</dd>
          <dt>{t('工具')}</dt>
          <dd>{exact(facts.tools)}</dd>
          <dt>{t('系统提示')}</dt>
          <dd>{bytes(facts.systemBytes)}</dd>
          <dt>{t('工具表')}</dt>
          <dd>{bytes(facts.toolsBytes)}</dd>
          <dt>{t('输出上限')}</dt>
          <dd>{facts.maxTokens === undefined ? '—' : `${formatTokens(facts.maxTokens, t)} tokens`}</dd>
          <dt>{t('声明窗口')}</dt>
          <dd>{facts.contextWindow === undefined ? t('未记录') : `${formatTokens(facts.contextWindow, t)} tokens`}</dd>
        </dl>

        <div className="context-occupancy">
          <div className="context-occupancy-head">
            <span>{t('输入占用')}</span>
            <span className="mono">
              {facts.contextWindow === undefined
                ? t('未声明窗口，无法计算百分比')
                : `${exact(facts.promptTokens)} / ${formatTokens(facts.contextWindow, t)}`}
            </span>
          </div>
          {percent === null ? null : (
            <div className="context-bar" role="meter" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(percent)}>
              <span className={`context-bar-fill context-bar-${tone}`} style={{ width: `${String(percent)}%` }} />
            </div>
          )}
          {facts.promptTokens === undefined && (
            <p className="context-note">{t('这次请求还没有可拆开的输入用量。')}</p>
          )}
        </div>

        <dl className="context-grid context-grid-bottom">
          <dt>{t('未命中输入')}</dt>
          <dd>{exact(facts.uncachedInputTokens)}</dd>
          <dt>{t('缓存读取')}</dt>
          <dd>{exact(facts.cacheReadTokens)}</dd>
          <dt>{t('缓存写入')}</dt>
          <dd>{exact(facts.cacheWriteTokens)}</dd>
          <dt>{t('输出')}</dt>
          <dd>{exact(facts.outputTokens)}</dd>
          <dt>{t('本次裁剪')}</dt>
          <dd>{facts.pruned === 0 ? t('无') : `${String(facts.pruned)} · ${bytes(facts.prunedBytes)}`}</dd>
        </dl>
        <p className="context-foot">{t('数字来自事件日志；没有记录的一律写作「—」，不按模型名猜。')}</p>
      </div>
    </details>
  );
}
