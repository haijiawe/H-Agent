// The cost panel: tokens the log recorded, plus an optional cost estimate when
// the server has a price table configured.
//
// `reportedMessages === 0` is the honest "the provider did not report usage"
// state. Rendering it as ¥0.00 would be a lie with a currency symbol.
// `costUsd === null` means "not priced", never zero dollars.
import { useEffect, useState } from 'react';
import type { SessionUsage } from '../../api/control/usage';
import { ApiError } from '../../api/core/client';
import { t as ui } from '../../i18n';

export interface UsagePanelProps {
  session: string;
  load: (session: string) => Promise<SessionUsage>;
}

function thousands(value: number): string {
  return value.toLocaleString('en-US');
}

function usd(value: number): string {
  const digits = value > 0 && value < 0.01 ? 6 : 4;
  return `$${value.toFixed(digits)}`;
}

function describeError(cause: unknown): string {
  if (cause instanceof ApiError) return cause.message;
  if (cause instanceof Error) return cause.message;
  return String(cause);
}

export function UsagePanel({ session, load }: UsagePanelProps) {
  const [usage, setUsage] = useState<SessionUsage | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let live = true;
    setBusy(true);
    setError(null);
    load(session)
      .then((value) => {
        if (live) setUsage(value);
      })
      .catch((cause: unknown) => {
        if (!live) return;
        setUsage(null);
        setError(describeError(cause));
      })
      .finally(() => {
        if (live) setBusy(false);
      });
    return () => {
      live = false;
    };
  }, [load, session, attempt]);

  return (
    <section className="usage-panel" aria-label={ui('会话用量')}>
      <div className="usage-head">
        <h3 className="usage-title">{ui('会话用量')}</h3>
        <button
          type="button"
          className="button usage-refresh"
          disabled={busy}
          onClick={() => {
            setAttempt((previous) => previous + 1);
          }}
        >
          {busy ? ui('读取中…') : ui('刷新')}
        </button>
      </div>
      <p className="muted usage-note">
        {ui('只汇总日志里')} <code>assistant/message.usage</code>{ui('写下的 token；未配置价格表时不显示金额。')}
      </p>
      {error === null ? null : (
        <p className="banner banner-error" role="alert">
          {ui('用量读取失败：{v1}', { v1: error })}
        </p>
      )}
      {usage === null ? (
        busy ? <p className="muted">{ui('读取中…')}</p> : null
      ) : (
        <>
          <dl className="usage-grid">
            <div>
              <dt>{ui('模型')}</dt>
              <dd className="mono">{usage.model === '' ? ui('未知') : usage.model}</dd>
            </div>
            <div>
              <dt>{ui('轮次')}</dt>
              <dd className="mono">{thousands(usage.turns)}</dd>
            </div>
            <div>
              <dt>{ui('输入 token')}</dt>
              <dd className="mono">{thousands(usage.inputTokens)}</dd>
            </div>
            <div>
              <dt>{ui('输出 token')}</dt>
              <dd className="mono">{thousands(usage.outputTokens)}</dd>
            </div>
            <div>
              <dt>{ui('缓存读')}</dt>
              <dd className="mono">{thousands(usage.cacheReadTokens)}</dd>
            </div>
            <div>
              <dt>{ui('缓存写')}</dt>
              <dd className="mono">{thousands(usage.cacheWriteTokens)}</dd>
            </div>
            <div>
              <dt>{ui('最近上下文')}</dt>
              <dd className="mono">{thousands(usage.contextTokens)}</dd>
            </div>
            <div>
              <dt>{ui('压缩次数')}</dt>
              <dd className="mono">{thousands(usage.compactions)}</dd>
            </div>
            {usage.costUsd === null ? null : (
              <div>
                <dt>{ui('估算费用（USD）')}</dt>
                <dd className="mono">{usd(usage.costUsd)}</dd>
              </div>
            )}
          </dl>
          {usage.reportedMessages === 0 ? (
            <p className="banner usage-unreported" role="status">
              {ui('这次会话的上游没有回报 usage，token 数值不可知，不是 0。')}
            </p>
          ) : (
            <p className="muted usage-reported">
              {ui('已汇总 {v1} 条带 usage 的助手消息。', { v1: thousands(usage.reportedMessages) })}
            </p>
          )}
        </>
      )}
    </section>
  );
}
