// Read-only guard posture for one session: whether automatic review is really
// active, which external hook files the kernel discovered in the workspace, and
// which terminal surfaces this host offers. Nothing here writes: approval mode
// and sandbox changes belong to the composer's permission menu.
import { useEffect, useState } from 'react';
import type { JSX } from 'react';
import type { AgentApi } from '../../../api/core/client';
import type { GuardExternalHook, SessionGuardReport } from '../../../api/control/guard';
import { t as ui } from '../../../i18n';
import './guard-panel.css';

export interface GuardPanelProps {
  api: AgentApi;
  sessionId: string;
  onClose(): void;
}

function failureText(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

function modeLabel(mode: string): string {
  switch (mode) {
    case 'auto':
      return ui('自动审查');
    case 'web':
      return ui('网页确认');
    case 'never':
      return ui('拒绝');
    case 'always':
      return ui('总是批准');
    case '':
      return ui('未设置');
    default:
      return mode;
  }
}

function capabilityLabel(value: string): string {
  switch (value) {
    case 'never':
      return ui('不限制');
    case 'auto':
      return ui('自动');
    case 'always':
      return ui('总是');
    default:
      return value === '' ? ui('未知') : value;
  }
}

function HookRow({ hook }: { hook: GuardExternalHook }): JSX.Element {
  return (
    <li className="hs-guard-hook" data-testid="guard-hook-row">
      <div className="hs-guard-hook-head">
        <span className="hs-guard-event mo-mono">{hook.event}</span>
        <span className={`hs-guard-pill${hook.active ? ' is-on' : ' is-off'}`}>
          {hook.active ? ui('启用') : ui('已跳过')}
        </span>
        <span className="hs-guard-timeout">{ui('超时 {v1} 秒', { v1: String(hook.timeoutSec) })}</span>
      </div>
      {hook.matcher === undefined ? null : (
        <p className="hs-guard-matcher">{ui('匹配：{v1}', { v1: hook.matcher })}</p>
      )}
      <pre className="hs-guard-command mo-mono">{hook.command}</pre>
      {hook.active ? null : (
        <p className="hs-guard-skip">{ui('当前内核不触发这类外部 Hook，配置会被保留但不会执行。')}</p>
      )}
    </li>
  );
}

function TerminalRow({ label, available, detail }: { label: string; available: boolean; detail: string }): JSX.Element {
  return (
    <li className="hs-guard-term-row">
      <div className="hs-guard-term-main">
        <span className="hs-guard-term-name">{label}</span>
        <span className="hs-guard-term-detail">{detail}</span>
      </div>
      <span className={`hs-guard-pill${available ? ' is-on' : ' is-off'}`} data-testid="guard-terminal-pill">
        {available ? ui('可用') : ui('不可用')}
      </span>
    </li>
  );
}

export function GuardPanel({ api, sessionId, onClose }: GuardPanelProps): JSX.Element {
  const [report, setReport] = useState<SessionGuardReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let live = true;
    setError(null);
    setLoading(true);
    if (api.guard === undefined) {
      setReport(null);
      setLoading(false);
      setError(ui('当前客户端不支持读取护栏状态。'));
      return () => {
        live = false;
      };
    }
    api.guard(sessionId).then(
      (next) => {
        if (!live) return;
        setReport(next);
        setLoading(false);
      },
      (failure: unknown) => {
        if (!live) return;
        setError(failureText(failure));
        setLoading(false);
      },
    );
    return () => {
      live = false;
    };
  }, [api, sessionId, reloadKey]);

  const auto = report?.autoReview;
  const hooks = report?.externalHooks;
  const terminal = report?.terminal;

  return (
    <section className="hs-guard" aria-label={ui('护栏与审查')} data-testid="guard-panel">
      <header className="hs-guard-head">
        <span className="hs-guard-heading">{ui('护栏与审查')}</span>
        <button
          type="button"
          className="hs-guard-refresh"
          data-testid="guard-refresh"
          onClick={() => setReloadKey((value) => value + 1)}
          disabled={loading}
        >
          {loading ? ui('读取中…') : ui('刷新')}
        </button>
        <button type="button" className="hs-guard-close" onClick={onClose}>{ui('收起')}</button>
      </header>
      <div className="hs-guard-body">
        {error !== null ? (
          <div className="hs-guard-error" role="alert">
            <p>{ui('读不出来：{v1}', { v1: error })}</p>
            {api.guard === undefined ? null : (
              <button type="button" className="hs-guard-retry" onClick={() => setReloadKey((value) => value + 1)}>
                {ui('再试一次')}
              </button>
            )}
          </div>
        ) : report === null || auto === undefined || hooks === undefined || terminal === undefined ? (
          <p className="hs-guard-idle">{ui('读取中…')}</p>
        ) : (
          <>
            <section className="hs-guard-card" data-testid="guard-auto-review">
              <div className="hs-guard-card-head">
                <h2 className="hs-guard-card-title">{ui('自动审查')}</h2>
                <span
                  className={`hs-guard-pill${auto.active ? ' is-on' : ' is-off'}`}
                  data-testid="guard-auto-status"
                >
                  {auto.active ? ui('已启用') : ui('未启用')}
                </span>
              </div>
              <p className="hs-guard-desc">
                {auto.active
                  ? ui('自动审查已开启：受限操作先由模型审查决定，减少逐次弹窗。')
                  : ui('自动审查未开启：按当前审批模式处理受限操作。')}
              </p>
              <dl className="hs-guard-grid">
                <div>
                  <dt>{ui('审批模式')}</dt>
                  <dd data-testid="guard-auto-mode">
                    <span>{modeLabel(auto.mode)}</span>
                    <span className="hs-guard-raw mo-mono">{auto.mode || '—'}</span>
                  </dd>
                </div>
                <div>
                  <dt>{ui('进程上限')}</dt>
                  <dd data-testid="guard-process-cap">
                    <span>{capabilityLabel(auto.processCap)}</span>
                    <span className="hs-guard-raw mo-mono">{auto.processCap || '—'}</span>
                  </dd>
                </div>
                <div>
                  <dt>{ui('沙箱')}</dt>
                  <dd data-testid="guard-sandbox">
                    <span className="hs-guard-raw mo-mono">{auto.sandbox || '—'}</span>
                  </dd>
                </div>
              </dl>
            </section>

            <section className="hs-guard-card" data-testid="guard-hooks">
              <div className="hs-guard-card-head">
                <h2 className="hs-guard-card-title">{ui('外部 Hook')}</h2>
                <span className="hs-guard-count">{hooks.hooks.length} {ui('条')}</span>
              </div>
              <p className="hs-guard-desc">
                {ui('来自工作区里 Claude / Codex 兼容的 Hook 配置文件。')}
              </p>
              {hooks.files.length === 0 ? (
                <p className="hs-guard-idle" data-testid="guard-hooks-empty">
                  {ui('没有发现外部 Hook 配置文件（.claude/hooks.json、.codex/hooks.json 等）。')}
                </p>
              ) : (
                <ul className="hs-guard-files" aria-label={ui('外部 Hook 文件')}>
                  {hooks.files.map((file) => (
                    <li key={file} className="mo-mono" title={file}>{file}</li>
                  ))}
                </ul>
              )}
              {hooks.hooks.length === 0 ? (
                <p className="hs-guard-idle">{ui('尚未声明 Hook。')}</p>
              ) : (
                <ul className="hs-guard-hooks">
                  {hooks.hooks.map((hook, index) => (
                    <HookRow key={`${hook.event}:${hook.command}:${String(index)}`} hook={hook} />
                  ))}
                </ul>
              )}
              {hooks.notes.length === 0 ? null : (
                <ul className="hs-guard-notes" aria-label={ui('提示')}>
                  {hooks.notes.map((note) => (
                    <li key={note}>{note}</li>
                  ))}
                </ul>
              )}
            </section>

            <section className="hs-guard-card" data-testid="guard-terminal">
              <div className="hs-guard-card-head">
                <h2 className="hs-guard-card-title">{ui('终端能力')}</h2>
              </div>
              <ul className="hs-guard-terms">
                <TerminalRow
                  label={ui('命令行终端')}
                  available={terminal.command}
                  detail={ui('按会话沙箱执行单条命令。')}
                />
                <TerminalRow
                  label={ui('持久交互终端')}
                  available={terminal.interactive}
                  detail={ui('常驻 shell，仅全权限本机会话可用。')}
                />
              </ul>
            </section>
          </>
        )}
      </div>
    </section>
  );
}