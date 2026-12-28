// The last verification report and pull request the CLI recorded for this
// session, plus an explicit create-PR form. A token can be sent once or kept in
// the operating system's credential store; neither path ever echoes it back.
// `verify` is still typed by a person: nothing here starts it.
import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react';
import {
  verifySummary,
  type CiActionReceipt,
  type CiCommentRequest,
  type CiMergeMethod,
  type CiMergeRequest,
  type CiRerunAccepted,
  type CiRerunRequest,
  type CiReviewEvent,
  type CiReviewRequest,
  type CiStatus,
  type CiStatusQuery,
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

export interface CiApi {
  load: (session: string, query?: CiStatusQuery) => Promise<CiStatus>;
  rerun: (session: string, request: CiRerunRequest) => Promise<CiRerunAccepted>;
  /** Submit a confirmed pull-request review; omitted on a read-only mount. */
  review?: (session: string, request: CiReviewRequest) => Promise<CiActionReceipt>;
  /** Post a confirmed pull-request comment; omitted on a read-only mount. */
  comment?: (session: string, request: CiCommentRequest) => Promise<CiActionReceipt>;
  /** Merge a pull request after confirmation; omitted on a read-only mount. */
  merge?: (session: string, request: CiMergeRequest) => Promise<CiActionReceipt>;
}

export interface DeliveryPanelProps {
  report: DeliveryReport | null;
  error?: string | null;
  sessionId: string;
  /** Start `h-agent pr --publish`; omitted on a read-only mount. */
  publish?: (session: string, request: PublishRequest) => Promise<PublishAccepted>;
  /** Omitted on a mount that must not touch the credential store. */
  credential?: CredentialApi;
  /** Read PR/CI state and request a confirmed workflow rerun. */
  ci?: CiApi;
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
  const [confirming, setConfirming] = useState(false);

  const submit = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const canSubmit = repo.trim() !== '' && base.trim() !== '' && (token.trim() !== '' || hasSavedToken);
    if (busy || !canSubmit) return;
    if (!confirming) {
      setConfirming(true);
      return;
    }
    setConfirming(false);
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
        {ui('运行')} <code>h-agent pr --publish</code>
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
      {confirming ? (
        <div className="delivery-publish-confirm" data-testid="publish-confirm" role="alertdialog">
          <p className="muted delivery-note">
            {ui('确认创建 PR：')}
            <code>{repo.trim()}</code>
            {' ← '}
            <code>{base.trim()}</code>
            {draft ? ui('（草稿）') : ''}
            {ui('。确认后才会启动发布进程；完成后刷新本面板查看结果。')}
          </p>
          <button
            type="submit"
            className="button delivery-publish-submit"
            disabled={busy}
            data-testid="publish-confirm-submit"
          >
            {busy ? ui('启动中…') : ui('确认创建 PR')}
          </button>
          <button
            type="button"
            className="button"
            onClick={() => setConfirming(false)}
            disabled={busy}
          >
            {ui('取消')}
          </button>
        </div>
      ) : (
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
      )}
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

function parsePositiveInt(raw: string): number | undefined {
  const trimmed = raw.trim();
  if (trimmed === '') return undefined;
  const value = Number(trimmed);
  if (!Number.isInteger(value) || value <= 0) return undefined;
  return value;
}

function ciTone(state: string): string {
  if (state === 'success') return 'delivery-pass';
  if (state === 'failure' || state === 'error') return 'delivery-fail';
  if (state === 'pending') return 'delivery-planned';
  return '';
}

type PendingCiAction =
  | { kind: 'review'; event: CiReviewEvent; body: string }
  | { kind: 'comment'; body: string }
  | { kind: 'merge'; method: CiMergeMethod };

function reviewEventLabel(event: CiReviewEvent): string {
  if (event === 'approve') return ui('批准');
  if (event === 'request-changes') return ui('要求修改');
  return ui('仅评论');
}

function mergeMethodLabel(method: CiMergeMethod): string {
  if (method === 'squash') return ui('压缩合并');
  if (method === 'rebase') return ui('变基合并');
  return ui('创建合并提交');
}

function CiSection({
  sessionId,
  ci,
  report,
}: {
  sessionId: string;
  ci: CiApi;
  report: DeliveryReport | null;
}) {
  const defaultRepo =
    report?.pullRequest?.publish?.repo ?? report?.pullRequest?.git?.repo ?? '';
  const defaultRef =
    report?.pullRequest?.publish?.branch ?? report?.pullRequest?.git?.branch ?? '';
  const defaultPr = report?.pullRequest?.publish?.pullRequest?.number;
  const [repo, setRepo] = useState(defaultRepo);
  const [ref, setRef] = useState(defaultRef);
  const [pr, setPr] = useState(defaultPr === undefined ? '' : String(defaultPr));
  const [status, setStatus] = useState<CiStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [rerunTarget, setRerunTarget] = useState<number | null>(null);
  const [failedOnly, setFailedOnly] = useState(true);
  const [rerunBusy, setRerunBusy] = useState(false);
  const [rerunError, setRerunError] = useState<string | null>(null);
  const [rerunNotice, setRerunNotice] = useState<string | null>(null);
  const [reviewEvent, setReviewEvent] = useState<CiReviewEvent>('approve');
  const [actionBody, setActionBody] = useState('');
  const [mergeMethod, setMergeMethod] = useState<CiMergeMethod>('merge');
  const [pendingAction, setPendingAction] = useState<PendingCiAction | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionNotice, setActionNotice] = useState<string | null>(null);
  const seeded = useRef(false);
  const autoLoaded = useRef(false);

  useEffect(() => {
    if (seeded.current) return;
    if (defaultRepo === '' && defaultRef === '' && defaultPr === undefined) return;
    if (defaultRepo !== '') setRepo((current) => (current === '' ? defaultRepo : current));
    if (defaultRef !== '') setRef((current) => (current === '' ? defaultRef : current));
    if (defaultPr !== undefined) setPr((current) => (current === '' ? String(defaultPr) : current));
    seeded.current = true;
  }, [defaultRepo, defaultRef, defaultPr]);

  const loadStatus = useCallback(
    (query: CiStatusQuery): Promise<void> => {
      setLoading(true);
      setError(null);
      return ci
        .load(sessionId, query)
        .then((next) => {
          setStatus(next);
        })
        .catch((cause: unknown) => {
          setError(cause instanceof Error ? cause.message : String(cause));
        })
        .finally(() => {
          setLoading(false);
        });
    },
    [ci, sessionId],
  );

  const runQuery = (): void => {
    const query: CiStatusQuery = {};
    if (repo.trim() !== '') query.repo = repo.trim();
    if (ref.trim() !== '') query.ref = ref.trim();
    const prNumber = parsePositiveInt(pr);
    if (prNumber !== undefined) query.pr = prNumber;
    void loadStatus(query);
  };

  useEffect(() => {
    if (autoLoaded.current) return;
    const prNumber = parsePositiveInt(pr);
    if (prNumber === undefined && (repo.trim() === '' || ref.trim() === '')) return;
    autoLoaded.current = true;
    const query: CiStatusQuery = {};
    if (repo.trim() !== '') query.repo = repo.trim();
    if (ref.trim() !== '') query.ref = ref.trim();
    if (prNumber !== undefined) query.pr = prNumber;
    void loadStatus(query);
  }, [loadStatus, pr, ref, repo]);

  const confirmRerun = (): void => {
    if (rerunTarget === null || status === null || rerunBusy) return;
    setRerunBusy(true);
    setRerunError(null);
    ci.rerun(sessionId, {
      repo: status.repo,
      runId: rerunTarget,
      failedOnly,
      confirm: true,
    })
      .then((reply) => {
        setRerunNotice(
          reply.failedOnly
            ? ui('已请求重跑 #{v1} 的失败作业；稍后刷新查看结果。', { v1: String(reply.runId) })
            : ui('已请求重跑 #{v1}；稍后刷新查看结果。', { v1: String(reply.runId) }),
        );
        setRerunTarget(null);
      })
      .catch((cause: unknown) => {
        setRerunError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        setRerunBusy(false);
      });
  };

  const startAction = (action: PendingCiAction): void => {
    setActionError(null);
    setActionNotice(null);
    const needsBody =
      action.kind === 'comment' ||
      (action.kind === 'review' && action.event !== 'approve');
    if (needsBody && action.body.trim() === '') {
      setActionError(ui('请先填写评审或评论内容。'));
      return;
    }
    setPendingAction(action);
  };

  const confirmAction = (): void => {
    if (pendingAction === null || status === null || status.pr === undefined || actionBusy) {
      return;
    }
    const prNumber = status.pr.number;
    const repo = status.repo;
    let call: Promise<CiActionReceipt> | null = null;
    if (pendingAction.kind === 'review' && ci.review !== undefined) {
      call = ci.review(sessionId, {
        repo,
        pr: prNumber,
        event: pendingAction.event,
        body: pendingAction.body,
        confirm: true,
      });
    } else if (pendingAction.kind === 'comment' && ci.comment !== undefined) {
      call = ci.comment(sessionId, {
        repo,
        pr: prNumber,
        body: pendingAction.body,
        confirm: true,
      });
    } else if (pendingAction.kind === 'merge' && ci.merge !== undefined) {
      call = ci.merge(sessionId, {
        repo,
        pr: prNumber,
        method: pendingAction.method,
        confirm: true,
      });
    }
    if (call === null) {
      setActionError(ui('这个页面没有可用的 PR 写操作接口。'));
      return;
    }
    setActionBusy(true);
    setActionError(null);
    call
      .then((receipt) => {
        if (receipt.action === 'review') {
          setActionNotice(ui('已提交评审：{v1}', { v1: receipt.state }));
        } else if (receipt.action === 'comment') {
          setActionNotice(ui('已发表评论。'));
        } else {
          setActionNotice(ui('合并结果：{v1}', { v1: receipt.state }));
        }
        setPendingAction(null);
        setActionBody('');
        const query: CiStatusQuery = { repo, pr: prNumber };
        if (status.reference !== '') query.ref = status.reference;
        void loadStatus(query);
      })
      .catch((cause: unknown) => {
        setActionError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        setActionBusy(false);
      });
  };

  const pull = status?.pr;
  return (
    <section className="delivery-ci" data-testid="delivery-ci" aria-label={ui('CI 与评审')}>
      <div className="delivery-block-head">
        <h4 className="delivery-block-title">{ui('CI 与评审')}</h4>
        {status !== null && (
          <span className={`pill ${ciTone(status.state)}`} data-testid="ci-state">
            {status.state}
          </span>
        )}
        <button
          type="button"
          className="button"
          onClick={runQuery}
          disabled={loading}
          data-testid="ci-refresh"
        >
          {loading ? ui('读取中…') : ui('读取 CI')}
        </button>
      </div>
      <p className="muted delivery-note">
        {ui('用已保存的 GitHub 凭据读取 PR 状态、评审队列、check-runs 与工作流运行；读取不会修改 GitHub。重跑工作流必须再次确认。')}
      </p>
      <div className="delivery-ci-form">
        <label>
          {ui('仓库')}
          <input
            className="input"
            value={repo}
            onChange={(event) => setRepo(event.target.value)}
            placeholder="owner/name"
            autoComplete="off"
            data-testid="ci-repo"
          />
        </label>
        <label>
          {ui('引用')}
          <input
            className="input"
            value={ref}
            onChange={(event) => setRef(event.target.value)}
            placeholder="main"
            autoComplete="off"
            data-testid="ci-ref"
          />
        </label>
        <label>
          {ui('PR 编号（可选）')}
          <input
            className="input"
            value={pr}
            onChange={(event) => setPr(event.target.value.replace(/[^0-9]/g, ''))}
            placeholder="12"
            inputMode="numeric"
            autoComplete="off"
            data-testid="ci-pr"
          />
        </label>
      </div>
      {error === null ? null : (
        <p className="banner banner-error" role="alert">
          {ui('读取 CI 失败：{v1}', { v1: error })}
        </p>
      )}
      {rerunNotice === null ? null : (
        <p className="banner delivery-publish-accepted" role="status">
          {rerunNotice}
        </p>
      )}
      {status === null ? null : (
        <>
          <p className="muted delivery-meta">
            <code>{status.repo}</code>
            {status.reference === '' ? null : (
              <>
                {' · '}
                <code>{status.reference}</code>
              </>
            )}
            {status.sha === '' ? null : (
              <>
                {' · '}
                <code>{status.sha.slice(0, 12)}</code>
              </>
            )}
            {status.fetchedAt > 0 ? <> · {when(status.fetchedAt)}</> : null}
          </p>
          {pull !== undefined && (
            <div className="delivery-ci-pr" data-testid="ci-pr-status">
              <p>
                {ui('PR')}{' '}
                {pull.url === '' ? (
                  <strong>#{pull.number}</strong>
                ) : (
                  <a href={pull.url} target="_blank" rel="noreferrer">
                    #{pull.number}
                  </a>
                )}{' '}
                <strong>{pull.title}</strong>{' '}
                <span className="muted">
                  {pull.merged ? 'merged' : pull.state}
                  {pull.draft ? ui(' · 草稿') : ''}
                </span>
              </p>
              <p className="muted delivery-meta">
                <code>{pull.branch}</code> → <code>{pull.base}</code>
              </p>
              {pull.requested.length > 0 && (
                <p className="muted">
                  {ui('等待评审：{v1}', { v1: pull.requested.join(', ') })}
                </p>
              )}
              {pull.reviews.length === 0 ? (
                <p className="muted">{ui('暂无已提交评审。')}</p>
              ) : (
                <ul className="delivery-ci-list" data-testid="ci-reviews">
                  {pull.reviews.map((review, index) => (
                    <li key={`${review.author}-${review.state}-${String(index)}`}>
                      <strong>{review.author}</strong> {review.state}
                      {review.submittedAt === '' ? null : (
                        <span className="muted"> · {review.submittedAt}</span>
                      )}
                    </li>
                  ))}
                </ul>
              )}
              {!pull.merged &&
                (ci.review !== undefined || ci.comment !== undefined || ci.merge !== undefined) && (
                  <div className="delivery-ci-write" data-testid="ci-pr-actions">
                    <h5 className="delivery-block-title">{ui('评审与合并')}</h5>
                    <p className="muted delivery-note">
                      {ui('这些操作会修改 GitHub 上的 PR；每次提交前都要在下面再次确认。')}
                    </p>
                    {(ci.review !== undefined || ci.comment !== undefined) && (
                      <>
                        {ci.review !== undefined && (
                          <label className="delivery-draft">
                            {ui('评审结论')}
                            <select
                              value={reviewEvent}
                              onChange={(event) => setReviewEvent(event.target.value as CiReviewEvent)}
                              disabled={actionBusy}
                              data-testid="ci-review-event"
                            >
                              <option value="approve">{ui('批准')}</option>
                              <option value="request-changes">{ui('要求修改')}</option>
                              <option value="comment">{ui('仅评论')}</option>
                            </select>
                          </label>
                        )}
                        <label className="delivery-draft">
                          {ui('评审或评论内容')}
                          <textarea
                            className="input"
                            value={actionBody}
                            onChange={(event) => setActionBody(event.target.value)}
                            rows={3}
                            placeholder={ui('可选（批准）；要求修改与评论必须填写')}
                            disabled={actionBusy}
                            data-testid="ci-action-body"
                          />
                        </label>
                        <div className="delivery-publish-row">
                          {ci.review !== undefined && (
                            <button
                              type="button"
                              className="button"
                              disabled={actionBusy}
                              onClick={() =>
                                startAction({ kind: 'review', event: reviewEvent, body: actionBody })
                              }
                              data-testid="ci-review-open"
                            >
                              {ui('提交评审')}
                            </button>
                          )}
                          {ci.comment !== undefined && (
                            <button
                              type="button"
                              className="button"
                              disabled={actionBusy}
                              onClick={() => startAction({ kind: 'comment', body: actionBody })}
                              data-testid="ci-comment-open"
                            >
                              {ui('发表评论')}
                            </button>
                          )}
                        </div>
                      </>
                    )}
                    {ci.merge !== undefined && (
                      <div className="delivery-publish-row">
                        <label className="delivery-draft">
                          {ui('合并方式')}
                          <select
                            value={mergeMethod}
                            onChange={(event) => setMergeMethod(event.target.value as CiMergeMethod)}
                            disabled={actionBusy}
                            data-testid="ci-merge-method"
                          >
                            <option value="merge">{ui('创建合并提交')}</option>
                            <option value="squash">{ui('压缩合并')}</option>
                            <option value="rebase">{ui('变基合并')}</option>
                          </select>
                        </label>
                        <button
                          type="button"
                          className="button"
                          disabled={actionBusy}
                          onClick={() => startAction({ kind: 'merge', method: mergeMethod })}
                          data-testid="ci-merge-open"
                        >
                          {ui('合并 PR')}
                        </button>
                      </div>
                    )}
                    {actionNotice === null ? null : (
                      <p className="banner delivery-publish-accepted" role="status">
                        {actionNotice}
                      </p>
                    )}
                    {actionError !== null && pendingAction === null && (
                      <p className="banner banner-error" role="alert">
                        {actionError}
                      </p>
                    )}
                    {pendingAction !== null && (
                      <div
                        className="delivery-ci-confirm"
                        data-testid="ci-action-confirm"
                        role="alertdialog"
                      >
                        <p className="muted delivery-note">
                          {pendingAction.kind === 'review'
                            ? ui('确认以“{v1}”提交 PR #{v2} 的评审？', {
                                v1: reviewEventLabel(pendingAction.event),
                                v2: String(pull.number),
                              })
                            : pendingAction.kind === 'comment'
                              ? ui('确认在 PR #{v1} 发表这条评论？', {
                                  v1: String(pull.number),
                                })
                              : ui('确认合并 PR #{v1}（{v2}）？合并后不可撤销。', {
                                  v1: String(pull.number),
                                  v2: mergeMethodLabel(pendingAction.method),
                                })}
                        </p>
                        <div className="delivery-publish-row">
                          <button
                            type="button"
                            className="button delivery-publish-submit"
                            onClick={confirmAction}
                            disabled={actionBusy}
                            data-testid="ci-action-submit"
                          >
                            {actionBusy ? ui('提交中…') : ui('确认提交')}
                          </button>
                          <button
                            type="button"
                            className="button"
                            onClick={() => {
                              setPendingAction(null);
                              setActionError(null);
                            }}
                            disabled={actionBusy}
                            data-testid="ci-action-cancel"
                          >
                            {ui('取消')}
                          </button>
                        </div>
                        {actionError === null ? null : (
                          <p className="banner banner-error" role="alert">
                            {ui('操作失败：{v1}', { v1: actionError })}
                          </p>
                        )}
                      </div>
                    )}
                  </div>
                )}
            </div>
          )}
          <h5 className="delivery-block-title">{ui('检查')}</h5>
          {status.checks.length === 0 ? (
            <p className="muted">{ui('没有 check-run 或提交状态。')}</p>
          ) : (
            <ul className="delivery-ci-list" data-testid="ci-checks">
              {status.checks.map((check, index) => (
                <li key={`${check.source}-${check.name}-${String(index)}`}>
                  {check.url === '' ? (
                    <strong>{check.name}</strong>
                  ) : (
                    <a href={check.url} target="_blank" rel="noreferrer">
                      {check.name}
                    </a>
                  )}{' '}
                  <span className="muted">{check.status}</span>
                  {check.conclusion === undefined ? null : (
                    <>
                      {' '}
                      <span className={`pill ${ciTone(check.conclusion)}`}>
                        {check.conclusion}
                      </span>
                    </>
                  )}
                </li>
              ))}
            </ul>
          )}
          {status.checksTruncated && (
            <p className="muted">{ui('检查项超过 100 个，只显示前 100 个。')}</p>
          )}
          <h5 className="delivery-block-title">{ui('工作流运行')}</h5>
          {status.runs.length === 0 ? (
            <p className="muted">{ui('这个提交没有工作流运行。')}</p>
          ) : (
            <ul className="delivery-ci-list" data-testid="ci-runs">
              {status.runs.map((run) => (
                <li key={run.id}>
                  {run.url === '' ? (
                    <strong>#{run.id}</strong>
                  ) : (
                    <a href={run.url} target="_blank" rel="noreferrer">
                      #{run.id}
                    </a>
                  )}{' '}
                  {run.name}{' '}
                  <span className="muted">
                    {run.status}
                    {run.conclusion === undefined ? '' : `/${run.conclusion}`}
                  </span>{' '}
                  <button
                    type="button"
                    className="button"
                    onClick={() => {
                      setRerunTarget(run.id);
                      setFailedOnly(run.conclusion !== undefined && run.conclusion !== 'success');
                      setRerunError(null);
                      setRerunNotice(null);
                    }}
                    data-testid={`ci-rerun-${String(run.id)}`}
                  >
                    {ui('重跑')}
                  </button>
                </li>
              ))}
            </ul>
          )}
          {rerunTarget !== null && (
            <div className="delivery-ci-confirm" data-testid="ci-rerun-confirm" role="alertdialog">
              <p className="muted delivery-note">
                {ui('确认让 GitHub 重跑工作流运行 #{v1}？这会重新执行任务并消耗 Actions 分钟数。', {
                  v1: String(rerunTarget),
                })}
              </p>
              <label className="delivery-draft">
                <input
                  type="checkbox"
                  checked={failedOnly}
                  onChange={(event) => setFailedOnly(event.target.checked)}
                />
                {ui('仅重跑失败作业')}
              </label>
              <div className="delivery-publish-row">
                <button
                  type="button"
                  className="button delivery-publish-submit"
                  onClick={confirmRerun}
                  disabled={rerunBusy}
                  data-testid="ci-rerun-submit"
                >
                  {rerunBusy ? ui('请求中…') : ui('确认重跑')}
                </button>
                <button
                  type="button"
                  className="button"
                  onClick={() => setRerunTarget(null)}
                  disabled={rerunBusy}
                >
                  {ui('取消')}
                </button>
              </div>
              {rerunError === null ? null : (
                <p className="banner banner-error" role="alert">
                  {ui('重跑失败：{v1}', { v1: rerunError })}
                </p>
              )}
            </div>
          )}
        </>
      )}
    </section>
  );
}

export function DeliveryPanel({ report, error, sessionId, publish, credential, ci, defaultOpen = false }: DeliveryPanelProps) {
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
        {ui('verify 仍由命令行运行：')}<code>h-agent verify --session {sessionId}</code>{ui('，刷新后读取报告。创建 PR 可用下方表单，也可运行')}{' '}
        <code>h-agent pr --session {sessionId} --publish</code>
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
      {ci === undefined ? null : (
        <CiSection sessionId={sessionId} ci={ci} report={report} />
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
