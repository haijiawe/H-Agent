// 跨会话用量总览：把 `GET /api/usage` 的合计、按模型/线路/工具分组和会话排行
// 接进设置页。
//
// 统计只来自会话日志里上游真正回报的 usage。服务端配置了价格表时，报告会带上
// 按消息估算的 `costUsd` 和已计价/未计价条数；未配置时没有金额，也不从 token
// 推算金额——面板只写「未配置价格表」。工具只报调用/失败次数——一条 assistant
// 消息可以调用多个工具，token 不能诚实地摊到某个工具上。读失败时保留上一份报告
// ——那是最后一次真正读到的数字——同时把错误说出来，读者能分清「这次没读到」
// 和「就是 0」。

import { useEffect, useState } from 'react';
import type { AgentClient } from '../../api/core/client';
import type { UsageOverview } from '../../api/control/usage';
import { t as ui } from '../../i18n';

interface UsageState {
  report: UsageOverview | null;
  loading: boolean;
  error: string | null;
  unusable: boolean;
}

function messageOf(error: unknown, fallback: string): string {
  return error instanceof Error && error.message !== '' ? error.message : fallback;
}

function thousands(value: number): string {
  return value.toLocaleString('en-US');
}

function usd(value: number | null): string {
  if (value === null) return '—';
  const digits = value > 0 && value < 0.01 ? 6 : 4;
  return `$${value.toFixed(digits)}`;
}

function modelLabel(model: string): string {
  return model === '' ? ui('settings.usage.unknownModel') : model;
}

function providerLabel(provider: string): string {
  return provider === '' ? ui('settings.usage.unknownProvider') : provider;
}

function toolLabel(tool: string): string {
  return tool === '' ? ui('settings.usage.unknownTool') : tool;
}

export function UsageOverviewSection({ client }: { client: AgentClient }) {
  const [state, setState] = useState<UsageState>({
    report: null,
    loading: true,
    error: null,
    unusable: false,
  });
  const [seq, setSeq] = useState(0);

  useEffect(() => {
    let live = true;
    if (client.usageOverview === undefined) {
      setState({ report: null, loading: false, error: null, unusable: true });
      return;
    }
    setState((current) => ({ ...current, loading: true, error: null, unusable: false }));
    client.usageOverview().then(
      (report) => {
        if (!live) return;
        if (report === null) {
          setState({ report: null, loading: false, error: null, unusable: true });
          return;
        }
        setState({ report, loading: false, error: null, unusable: false });
      },
      (error: unknown) => {
        if (!live) return;
        // 保留上一份报告：它仍是最后一次真正读到的数字。
        setState((current) => ({
          ...current,
          loading: false,
          error: messageOf(error, ui('settings.usage.error')),
        }));
      },
    );
    return () => {
      live = false;
    };
  }, [client, seq]);

  const report = state.report;
  return (
    <div className="settings-usage" data-testid="settings-usage">
      <div className="settings-row settings-row-actions settings-usage-actions">
        <button
          type="button"
          className="button"
          data-testid="settings-usage-refresh"
          disabled={state.loading}
          onClick={() => {
            setSeq((n) => n + 1);
          }}
        >
          {state.loading ? ui('settings.usage.refreshing') : ui('settings.usage.refresh')}
        </button>
      </div>

      {state.error ? (
        <div className="index-error" role="alert" data-testid="settings-usage-error">
          <p>{state.error}</p>
        </div>
      ) : null}

      {state.unusable ? (
        <p className="settings-note" role="status" data-testid="settings-usage-unusable">
          {ui('settings.usage.badReply')}
        </p>
      ) : null}

      {report === null ? (
        state.loading ? (
          <p className="muted" role="status" data-testid="settings-usage-loading">
            {ui('settings.usage.loading')}
          </p>
        ) : null
      ) : (
        <>
          <p className="settings-usage-summary" data-testid="settings-usage-summary" aria-live="polite">
            {ui('settings.usage.summary', {
              sessions: thousands(report.sessions),
              turns: thousands(report.totals.turns),
              reported: thousands(report.totals.reportedMessages),
            })}
          </p>

          <dl className="settings-usage-grid" data-testid="settings-usage-totals">
            <div>
              <dt>{ui('settings.usage.turns')}</dt>
              <dd className="mono">{thousands(report.totals.turns)}</dd>
            </div>
            <div>
              <dt>{ui('settings.usage.input')}</dt>
              <dd className="mono">{thousands(report.totals.inputTokens)}</dd>
            </div>
            <div>
              <dt>{ui('settings.usage.output')}</dt>
              <dd className="mono">{thousands(report.totals.outputTokens)}</dd>
            </div>
            <div>
              <dt>{ui('settings.usage.cacheRead')}</dt>
              <dd className="mono">{thousands(report.totals.cacheReadTokens)}</dd>
            </div>
            <div>
              <dt>{ui('settings.usage.cacheWrite')}</dt>
              <dd className="mono">{thousands(report.totals.cacheWriteTokens)}</dd>
            </div>
            <div>
              <dt>{ui('settings.usage.compactions')}</dt>
              <dd className="mono">{thousands(report.totals.compactions)}</dd>
            </div>
            {report.priced ? (
              <div data-testid="settings-usage-cost-total">
                <dt>{ui('settings.usage.costEstimate')}</dt>
                <dd className="mono">{usd(report.totals.costUsd)}</dd>
              </div>
            ) : null}
          </dl>

          {report.priced ? (
            <p className="settings-note" data-testid="settings-usage-cost-note">
              {ui('settings.usage.pricedNote', {
                priced: thousands(report.totals.pricedMessages),
                unpriced: thousands(report.totals.unpricedMessages),
              })}
            </p>
          ) : (
            <p className="settings-note" data-testid="settings-usage-no-price">
              {ui('settings.usage.noPrice')}
            </p>
          )}

          {report.sessions > 0 && report.totals.reportedMessages === 0 ? (
            <p className="banner usage-unreported" role="status" data-testid="settings-usage-unreported">
              {ui('settings.usage.unreported')}
            </p>
          ) : null}

          {report.truncated ? (
            <p className="settings-note" data-testid="settings-usage-truncated">
              {ui('settings.usage.truncated')}
            </p>
          ) : null}

          {report.unreadable.length > 0 ? (
            <p className="settings-note" data-testid="settings-usage-unreadable">
              {ui('settings.usage.unreadable', {
                count: String(report.unreadable.length),
                ids: report.unreadable.join(', '),
              })}
            </p>
          ) : null}

          {report.models.length > 0 ? (
            <table className="settings-usage-table" data-testid="settings-usage-models">
              <caption>{ui('settings.usage.byModel')}</caption>
              <thead>
                <tr>
                  <th scope="col">{ui('settings.usage.col.model')}</th>
                  <th scope="col">{ui('settings.usage.col.sessions')}</th>
                  <th scope="col">{ui('settings.usage.col.input')}</th>
                  <th scope="col">{ui('settings.usage.col.output')}</th>
                  <th scope="col">{ui('settings.usage.col.cacheRead')}</th>
                  <th scope="col">{ui('settings.usage.col.cacheWrite')}</th>
                </tr>
              </thead>
              <tbody>
                {report.models.map((model) => (
                  <tr key={model.model === '' ? 'unknown-model' : model.model}>
                    <td className="mono">{modelLabel(model.model)}</td>
                    <td className="mono">{thousands(model.sessions)}</td>
                    <td className="mono">{thousands(model.inputTokens)}</td>
                    <td className="mono">{thousands(model.outputTokens)}</td>
                    <td className="mono">{thousands(model.cacheReadTokens)}</td>
                    <td className="mono">{thousands(model.cacheWriteTokens)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : null}

          {report.providers.length > 0 ? (
            <table className="settings-usage-table" data-testid="settings-usage-providers">
              <caption>{ui('settings.usage.byProvider')}</caption>
              <thead>
                <tr>
                  <th scope="col">{ui('settings.usage.col.provider')}</th>
                  <th scope="col">{ui('settings.usage.col.sessions')}</th>
                  <th scope="col">{ui('settings.usage.col.messages')}</th>
                  <th scope="col">{ui('settings.usage.col.input')}</th>
                  <th scope="col">{ui('settings.usage.col.output')}</th>
                  <th scope="col">{ui('settings.usage.col.cacheRead')}</th>
                  <th scope="col">{ui('settings.usage.col.cacheWrite')}</th>
                  {report.priced ? <th scope="col">{ui('settings.usage.col.cost')}</th> : null}
                </tr>
              </thead>
              <tbody>
                {report.providers.map((provider) => (
                  <tr key={provider.provider === '' ? 'unknown-provider' : provider.provider}>
                    <td className="mono">{providerLabel(provider.provider)}</td>
                    <td className="mono">{thousands(provider.sessions)}</td>
                    <td className="mono">{thousands(provider.reportedMessages)}</td>
                    <td className="mono">{thousands(provider.inputTokens)}</td>
                    <td className="mono">{thousands(provider.outputTokens)}</td>
                    <td className="mono">{thousands(provider.cacheReadTokens)}</td>
                    <td className="mono">{thousands(provider.cacheWriteTokens)}</td>
                    {report.priced ? <td className="mono">{usd(provider.costUsd)}</td> : null}
                  </tr>
                ))}
              </tbody>
            </table>
          ) : null}

          {report.tools.length > 0 ? (
            <table className="settings-usage-table" data-testid="settings-usage-tools">
              <caption>{ui('settings.usage.byTool')}</caption>
              <thead>
                <tr>
                  <th scope="col">{ui('settings.usage.col.tool')}</th>
                  <th scope="col">{ui('settings.usage.col.sessions')}</th>
                  <th scope="col">{ui('settings.usage.col.calls')}</th>
                  <th scope="col">{ui('settings.usage.col.failed')}</th>
                </tr>
              </thead>
              <tbody>
                {report.tools.map((tool) => (
                  <tr key={tool.tool === '' ? 'unknown-tool' : tool.tool}>
                    <td className="mono">{toolLabel(tool.tool)}</td>
                    <td className="mono">{thousands(tool.sessions)}</td>
                    <td className="mono">{thousands(tool.calls)}</td>
                    <td className="mono">{thousands(tool.failed)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : null}

          {report.rows.length === 0 ? (
            <p className="settings-note" data-testid="settings-usage-empty">
              {ui('settings.usage.empty')}
            </p>
          ) : (
            <table className="settings-usage-table" data-testid="settings-usage-rows">
              <caption>{ui('settings.usage.bySession')}</caption>
              <thead>
                <tr>
                  <th scope="col">{ui('settings.usage.col.session')}</th>
                  <th scope="col">{ui('settings.usage.col.model')}</th>
                  <th scope="col">{ui('settings.usage.col.input')}</th>
                  <th scope="col">{ui('settings.usage.col.output')}</th>
                  <th scope="col">{ui('settings.usage.col.context')}</th>
                  {report.priced ? <th scope="col">{ui('settings.usage.col.cost')}</th> : null}
                </tr>
              </thead>
              <tbody>
                {report.rows.map((row) => (
                  <tr key={row.session}>
                    <td>
                      <code className="settings-pack-code">{row.session}</code>
                    </td>
                    <td className="mono">{modelLabel(row.model)}</td>
                    <td className="mono">{thousands(row.inputTokens)}</td>
                    <td className="mono">{thousands(row.outputTokens)}</td>
                    <td className="mono">{thousands(row.contextTokens)}</td>
                    {report.priced ? <td className="mono">{usd(row.costUsd)}</td> : null}
                  </tr>
                ))}
              </tbody>
            </table>
          )}

          {report.omitted > 0 ? (
            <p className="settings-note" data-testid="settings-usage-omitted">
              {ui('settings.usage.omitted', {
                shown: thousands(report.rows.length),
                omitted: thousands(report.omitted),
              })}
            </p>
          ) : null}
        </>
      )}

      <p className="settings-note">{ui('settings.usage.note')}</p>
    </div>
  );
}