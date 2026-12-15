// The last verification report and pull request the CLI recorded for this
// session, plus an explicit create-PR form. A token can be sent once or kept in
// the operating system's credential store; neither path ever echoes it back.
// `verify` is still typed by a person: nothing here starts it.
import { useEffect, useState, type FormEvent } from 'react';
import {
  verifySummary,
  type DeliveryReport,
  type GithubCredentialStatus,
  type PrReport,
  type PublishAccepted,
  type PublishRequest,
  type VerifyReport,
} from '../../api/delivery/delivery';
import { ApiError } from '../../api/core/client';
import { t as ui } from '../../i18n';

export interface CredentialApi {
  load: () => Promise<GithubCredentialStatus>;
  save: (token: string) => Promise<GithubCredentialStatus>;
  remove: () => Promise<GithubCredentialStatus>;
}

export interface DeliveryPanelProps {
  report: DeliveryReport | null;
  error?: string | null;
  sessionId: string;
  /** Start `haijiawe pr --publish`; omitted on a read-only mount. */
  publish?: (session: string, request: PublishRequest) => Promise<PublishAccepted>;
  /** Omitted on a mount that must not touch the credential store. */
  credential?: CredentialApi;
  /** 右栏详情页里这是当前分面，默认展开；对话底部那条旧卡片保持收起。 */
  defaultOpen?: boolean;
}

function when(millis: number): string {
  if (!Number.isFinite(millis) || millis <= 0) return '—';
  return new Date(millis).toLocaleString();
}

function statusTone(status: string): string {
  if (status === 'pass') return 'delivery-pass';
  if (status === 'fail') return 'delivery-fail';
  if (status === 'planned') return 'delivery-planned';
  return '';
}

function VerifyBlock({ report }: { report: VerifyReport }) {
  return (
    <section className="delivery-block" aria-label={ui('验证结果')}>
      <div className="delivery-block-head">
        <h4 className="delivery-block-title">{ui('验证')}</h4>
        <span className={`pill ${report.passed === report.total ? 'delivery-pass' : 'delivery-fail'}`}>
          {verifySummary(report)}
        </span>
        <span className="muted delivery-when">{when(report.recordedAt)}</span>
      </div>
      <p className="muted delivery-meta">
        <code>{report.manifest}</code>
        {report.sandbox === '' ? null : <> · sandbox <code>{report.sandbox}</code></>}
        {report.dryRun ? <> · {ui('只规划，未运行')}</> : null}
        {report.remote !== undefined ? <> · <code>{report.remote.target}</code></> : null}
      </p>
      {report.error !== undefined && (
        <p className="banner banner-error" role="alert">{report.error}</p>
      )}
      {report.commands.length > 0 && (
        <table className="delivery-table">
          <thead>
            <tr>
              <th scope="col">{ui('阶段')}</th>
              <th scope="col">{ui('命令')}</th>
              <th scope="col">{ui('结果')}</th>
              <th scope="col">{ui('耗时')}</th>
            </tr>
          </thead>
          <tbody>
            {report.commands.map((command, index) => (
              <tr key={`${String(index)}:${command.kind}:${command.command}`}>
                <td className="mono">{command.kind}</td>
                <td className="mono delivery-command">{command.command}</td>
                <td className={statusTone(command.status)} title={command.code}>
                  {command.status}
                  {command.exitCode === undefined ? '' : ` (${String(command.exitCode)})`}
                </td>
                <td className="mono">{String(command.durationMs)} ms</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {report.commands.some((command) => command.status === 'fail' && command.output !== '') && (
        <details className="delivery-output">
          <summary>{ui('失败输出')}</summary>
          {report.commands
            .filter((command) => command.status === 'fail' && command.output !== '')
            .map((command, index) => (
              <pre key={`${String(index)}:${command.command}`} className="delivery-pre">
                {command.output}
              </pre>
            ))}
        </details>
      )}
    </section>
  );
}

function PullRequestBody({ report }: { report: PrReport }) {
  return (
    <section className="delivery-block" aria-label={ui('PR 草稿')}>
      <div className="delivery-block-head">
        <h4 className="delivery-block-title">{ui('PR 草稿')}</h4>
        <span className="muted delivery-when">{when(report.recordedAt)}</span>
      </div>
      <p className="delivery-pr-title">{report.title === '' ? ui('（无标题）') : report.title}</p>
      {report.error !== undefined && (
        <p className="banner banner-error" role="alert">{report.error}</p>
      )}
      {report.git !== undefined && report.git !== null && (
        <p className="muted delivery-meta">
          {ui('分支')} <code>{report.git.branch}</code> · {ui('基于')} <code>{report.git.base}</code> ·{' '}
          {report.git.changedFiles} {ui('个文件改动')}
          {report.git.clean ? ` · ${ui('工作树干净')}` : ''}
        </p>
      )}
      {report.publish !== undefined && report.publish !== null && (
        <p className="delivery-publish">
          {report.publish.pullRequest !== undefined ? (
            <>
              {ui('已创建 PR #{v1}：', { v1: String(report.publish.pullRequest.number) })}
              <a href={report.publish.pullRequest.url} target="_blank" rel="noreferrer">
                {report.publish.pullRequest.url}
              </a>
            </>
          ) : report.publish.error !== undefined ? (
            <>{ui('发布失败：{v1}', { v1: report.publish.error })}</>
          ) : report.publish.attempted ? (
            <>{ui('发布已尝试，没有返回 PR')}</>
          ) : (
            <>{ui('仅草稿，未发布')}</>
          )}
        </p>
      )}
    </section>
  );
}

function PublishForm({
  session,
  publish,
  onStarted,
  hasSavedToken,
}: {
  session: string;
  publish: (session: string, request: PublishRequest) => Promise<PublishAccepted>;
  onStarted: (reply: PublishAccepted) => void;
  hasSavedToken: boolean;
}) {
  const [repo, setRepo] = useState('');
  const [base, setBase] = useState('main');
  const [title, setTitle] = useState('');
  const [token, setToken] = useState('');
  const [draft, setDraft] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const canSubmit = repo.trim() !== '' && base.trim() !== '' && (token.trim() !== '' || hasSavedToken);
    if (busy || !canSubmit) return;
    setBusy(true);
    setError(null);
    const request: PublishRequest = {
      repo: repo.trim(),
      base: base.trim(),
      ...(title.trim() === '' ? {} : { title: title.trim() }),
      draft,
    };
    // An empty field means "use the saved credential"; the browser never asks
    // the server for the token it already has.
    if (token.trim() !== '') request.token = token.trim();
    publish(session, request)
      .then((reply) => {
        // The typed token is dropped as soon as the accepted reply arrives.
        setToken('');
        onStarted(reply);
      })
      .catch((cause: unknown) => {
        setError(
          cause instanceof ApiError || cause instanceof Error
            ? cause.message
            : String(cause),
        );
      })
      .finally(() => {
        setBusy(false);
      });
  };

  return (
    <form className="delivery-publish-form" onSubmit={submit} data-testid="publish-form">
      <h4 className="delivery-block-title">{ui('创建 PR')}</h4>
      <p className="muted delivery-note">
        {ui('运行')} <code>haijiawe pr --publish</code>
        {ui('：工作树必须干净，不会提交或强推。token 可以只随这一次请求发送，也可以使用下方已保存的系统凭据；两者都不回显。创建结果写入本会话的')}{' '}
        <code>pr.json</code>{ui('，完成后刷新本面板。')}
      </p>
      <div className="delivery-publish-row">
        <label>
          {ui('仓库')}
          <input
            className="input"
            value={repo}
            onChange={(event) => setRepo(event.target.value)}
            placeholder="owner/name"
            autoComplete="off"
            required
          />
        </label>
        <label>
          {ui('基分支')}
          <input
            className="input"
            value={base}
            onChange={(event) => setBase(event.target.value)}
            placeholder="main"
            autoComplete="off"
            required
          />
        </label>
        <label>
          {ui('标题（可选）')}
          <input
            className="input"
            value={title}
            onChange={(event) => setTitle(event.target.value)}
            autoComplete="off"
          />
        </label>
        <label>
          GitHub token{hasSavedToken ? ui('（留空使用已保存凭据）') : ''}
          <input
            className="input"
            type="password"
            value={token}
            onChange={(event) => setToken(event.target.value)}
            placeholder={hasSavedToken ? ui('留空则使用系统凭据') : 'ghp_… / github_pat_…'}
            autoComplete="off"
            spellCheck={false}
            required={!hasSavedToken}
          />
        </label>
      </div>
      <label className="delivery-draft">
        <input
          type="checkbox"
          checked={draft}
          onChange={(event) => setDraft(event.target.checked)}
        />
        {ui('作为草稿 PR 创建')}
      </label>
      <button
        type="submit"
        className="button delivery-publish-submit"
        disabled={
          busy ||
          repo.trim() === '' ||
          base.trim() === '' ||
          (token.trim() === '' && !hasSavedToken)
        }
      >
        {busy ? ui('启动中…') : ui('创建 PR')}
      </button>
      {error === null ? null : (
        <p className="banner banner-error" role="alert">{ui('创建失败：{v1}', { v1: error })}</p>
      )}
    </form>
  );
}

function CredentialBox({
  api,
  status,
  onChange,
}: {
  api: CredentialApi;
  status: GithubCredentialStatus | null;
  onChange: (status: GithubCredentialStatus) => void;
}) {
  const [token, setToken] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const save = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    if (busy || token.trim() === '') return;
    setBusy(true);
    setError(null);
    api
      .save(token.trim())
      .then((next) => {
        setToken('');
        onChange(next);
      })
      .catch((cause: unknown) => {
        setError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => setBusy(false));
  };

  const remove = (): void => {
    if (busy) return;
    setBusy(true);
    setError(null);
    api
      .remove()
      .then(onChange)
      .catch((cause: unknown) => {
        setError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => setBusy(false));
  };

  return (
    <section className="delivery-credential" aria-label={ui('GitHub 系统凭据')}>
      <h4 className="delivery-block-title">{ui('GitHub 系统凭据')}</h4>
      <p className="muted delivery-note">
        {ui('保存在本机操作系统凭据存储（Windows Credential Manager），不写配置文件、不回显。这里只保存一个令牌；创建 PR 时可以留空自动使用它。')}
      </p>
      <p className="delivery-credential-status" data-testid="github-credential-status">
        {status === null
          ? ui('读取中…')
          : status.saved
            ? ui('已保存 · {v1}', { v1: status.backend })
            : status.available
              ? ui('未保存 · {v1}', { v1: status.backend })
              : status.note}
      </p>
      {status !== null && !status.available ? null : (
        <form className="delivery-credential-form" onSubmit={save}>
          <label>
            {ui('新 token')}
            <input
              className="input"
              type="password"
              value={token}
              onChange={(event) => setToken(event.target.value)}
              placeholder="ghp_… / github_pat_…"
              autoComplete="off"
              spellCheck={false}
              data-testid="github-token-input"
            />
          </label>
          <button
            type="submit"
            className="button"
            disabled={busy || token.trim() === ''}
          >
            {busy ? ui('保存中…') : ui('保存到系统凭据')}
          </button>
          {status?.saved === true && (
            <button
              type="button"
              className="button"
              onClick={remove}
              disabled={busy}
            >
              {ui('删除已保存凭据')}
            </button>
          )}
        </form>
      )}
      {error === null ? null : (
        <p className="banner banner-error" role="alert">{ui('凭据操作失败：{v1}', { v1: error })}</p>
      )}
    </section>
  );
}

export function DeliveryPanel({ report, error, sessionId, publish, credential, defaultOpen = false }: DeliveryPanelProps) {
  const [open, setOpen] = useState(defaultOpen);
  const [accepted, setAccepted] = useState<PublishAccepted | null>(null);
  const [credentialStatus, setCredentialStatus] = useState<GithubCredentialStatus | null>(null);
  const [credentialError, setCredentialError] = useState<string | null>(null);
  useEffect(() => {
    if (credential === undefined) return;
    let live = true;
    credential.load().then(
      (status) => {
        if (!live) return;
        setCredentialStatus(status);
        setCredentialError(null);
      },
      (cause: unknown) => {
        if (!live) return;
        setCredentialStatus(null);
        setCredentialError(
          cause instanceof Error ? cause.message : ui('读取系统凭据状态失败'),
        );
      },
    );
    return () => {
      live = false;
    };
  }, [credential]);

  const hasVerify = report?.verify !== undefined;
  const hasPr = report?.pullRequest !== undefined;
  const hasSavedToken = credentialStatus?.saved === true;
  return (
    <details className="delivery" data-testid="delivery-panel" open={open}>
      <summary
        className="delivery-summary"
        onClick={(event) => {
          event.preventDefault();
          setOpen((previous) => !previous);
        }}
      >
        {ui('交付检查')}
        {hasVerify || hasPr ? (
          <span className="delivery-badge">
            {hasVerify ? 'verify' : null}
            {hasVerify && hasPr ? ' · ' : null}
            {hasPr ? 'PR' : null}
          </span>
        ) : null}
      </summary>
      <p className="muted delivery-note">
        {ui('verify 仍由命令行运行：')}<code>haijiawe verify --session {sessionId}</code>{ui('，刷新后读取报告。创建 PR 可用下方表单，也可运行')}{' '}
        <code>haijiawe pr --session {sessionId} --publish</code>
      </p>
      {accepted !== null && (
        <p className="banner delivery-publish-accepted" role="status">
          {ui('已启动 PR 创建（日志')} <code>{accepted.log}</code>{ui('）。完成后刷新本面板查看结果。')}
        </p>
      )}
      {credential === undefined ? null : (
        <CredentialBox
          api={credential}
          status={credentialStatus}
          onChange={(status) => {
            setCredentialStatus(status);
            setCredentialError(null);
          }}
        />
      )}
      {credentialError === null ? null : (
        <p className="banner banner-error" role="alert">
          {ui('系统凭据状态读取失败：{v1}', { v1: credentialError })}
        </p>
      )}
      {publish === undefined ? null : (
        <PublishForm
          session={sessionId}
          publish={publish}
          onStarted={setAccepted}
          hasSavedToken={hasSavedToken}
        />
      )}
      {error !== undefined && error !== null && (
        <p className="banner banner-error" role="alert">{ui('交付报告读取失败：{v1}', { v1: error })}</p>
      )}
      {report === null && error === undefined ? (
        <p className="muted delivery-empty">{ui('读取中…')}</p>
      ) : null}
      {report !== null && !hasVerify && !hasPr && (
        <p className="muted delivery-empty">
          {ui('还没有记录。这个会话没有跑过 verify，也没有生成过 PR 草稿。')}
        </p>
      )}
      {report?.verify !== undefined && <VerifyBlock report={report.verify} />}
      {report?.pullRequest !== undefined && <PullRequestBody report={report.pullRequest} />}
    </details>
  );
}
