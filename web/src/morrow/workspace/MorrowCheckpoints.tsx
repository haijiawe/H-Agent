// 检查点面板：把一个会话的「完整轮次」列成一列可分支的点，选中一条后说清新会话会得到
// 什么，再要一次确认。
//
// 这不是参考实现的 RewindConfirm。那边的确认框做的是**破坏性回滚**：对话与文件一起回到
// 某一轮开始前，弹窗写明「不能撤销」——因为它是 Electron 应用，可以直接改磁盘。
//
// H 不做那个，也不能做那个：日志只追加（AGENTS.md 法则 1），而且树上没有任何
// 「某个 seq 时的文件内容」快照，所以「把文件改回去」在这里根本无数据可用。这个面板用
// 的是那条已有的路由：
//
//   POST /api/sessions/{id}/fork { atSeq } → 201 { session, lastSeq }
//
// 语义是「从这一轮结束时复制出一个新会话」：旧会话一行不动，文件也一行不动。所以整块
// 面板的措辞是「从这里开新分支」——「回退」「撤销」「恢复」这组词承诺了删掉后面的轮次、
// 把文件改回旧内容两件事，而 H 两件都不做，承诺了就是把读者送去信一个不存在的按钮。
//
// 轮次从哪来：GET /api/sessions/{id}/events 里的 turn/start 与 turn/end。一个能切的
// 分支点就是某条 turn/end 的 seq；折轮次的写法借自 state/transcript/turnChanges.ts（同一套
// 「只认日志里写下的东西」的规矩），文件改动也直接读它的 turnChangesFrom，不另造一份。
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { JSX } from 'react';
import { captureToken, HaijiaweClient } from '../../api/core/client';
import { decodeEvent, eventAs, payloadOf } from '../../api/core/events';
import type { Event, TurnEndPayload, TurnStartPayload } from '../../api/core/events';
import { turnChangesFrom, type TurnChangeFile } from '../../state/transcript/turnChanges';
import type { CreateSessionResponse } from '../../api/core/types';
import type { MorrowShellModel } from '../shared/types';
import { t as ui } from '../../i18n';
import './morrow-checkpoints.css';

/** 时间：与参考实现同一个格式（月/日 时:分，24 小时制）。 */
const TIME_FORMAT = new Intl.DateTimeFormat('zh-CN', {
  month: 'numeric',
  day: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
  hour12: false,
});

/**
 * 一次翻页要多少条。
 *
 * 服务端的缺省是 100、上限是 1000（crates/server/src/server.rs 的 parse_positive）；
 * 折轮次需要整份日志，用上限能把一个几千轮的会话压到几次请求。
 */
const EVENT_PAGE = 1000;

/**
 * 最多翻多少页。
 *
 * 四万条事件之后就不再往后读：一个读不完的循环比「列出前面这些轮次」更糟。到达上限时
 * 面板必须说清楚自己只看了一部分 —— 把「没读完」画成「只有这些轮次」，就是把一个故障
 * 读成一句关于日志的陈述。
 */
const MAX_PAGES = 40;

/** turn/end 的 reason 在本版认识的那几个词；不认识的原样显示，不折叠成「结束」。 */
const TURN_REASON_LABEL: Readonly<Record<string, string>> = {
  completed: 'morrow.checkpoints.reason.completed',
  cancelled: 'morrow.checkpoints.reason.cancelled',
  interrupted: 'morrow.checkpoints.reason.interrupted',
  error: 'morrow.checkpoints.reason.error',
};

function turnReasonText(reason: string): string {
  const key = TURN_REASON_LABEL[reason];
  return key === undefined ? reason : ui(key);
}

/** 一个可以开新分支的轮次。 */
export interface BranchPoint {
  /** 轮次号，1 起。日志里没有号时按到达顺序补。 */
  turn: number;
  /** 切点：这条轮次结束那条 turn/end 的 seq。fork 的 atSeq 就是它。 */
  seq: number;
  /** 轮次开始与结束的时刻，缺一条就只给有的那条。 */
  startedAt: number | null;
  endedAt: number | null;
  /** turn/end 的 reason，日志没写就是空串。 */
  reason: string;
  /** 这一轮改过、并且写明了行范围的文件。空数组是事实，不是「还没读」。 */
  files: readonly TurnChangeFile[];
  added: number;
  removed: number;
}

/**
 * 从事件里折出可分支的轮次，最旧在前。
 *
 * 只用两种事件：turn/start 给出这一轮什么时候开始、号码是多少；turn/end 给出切点 seq
 * 与结束时刻。没有 turn/end 的轮次**不列**——它是半轮，atSeq 落在轮次中间服务端会回
 * 400，列出来就是一个点了必然失败的按钮。
 *
 * 文件改动来自 turnChangesFrom：同一份事件、同一条规矩（只认写明了行范围的写入），
 * 不在这里把 tool/result 再解析一遍。
 */
export function branchPointsFrom(events: readonly Event[]): BranchPoint[] {
  const changes = new Map(turnChangesFrom(events).map((row) => [row.turn, row]));
  const out: BranchPoint[] = [];
  /** 打开着的轮次。同一时刻最多一个：turn/start 之后就是它的 turn/end。 */
  let open: { turn: number; startedAt: number } | null = null;
  let seen = 0;
  for (const event of events) {
    const start = eventAs(event, 'turn/start');
    if (start !== null) {
      const payload = payloadOf<TurnStartPayload>(start);
      seen += 1;
      // 号码优先取 payload.number（旧日志可能没有），其次信封上的 turn，最后按到达顺序。
      const number =
        typeof payload.number === 'number' && payload.number > 0
          ? payload.number
          : typeof event.turn === 'number' && event.turn > 0
            ? event.turn
            : seen;
      open = { turn: number, startedAt: event.ts };
      continue;
    }
    const end = eventAs(event, 'turn/end');
    if (end === null) continue;
    const payload = payloadOf<TurnEndPayload>(end);
    const turn =
      open !== null
        ? open.turn
        : typeof end.turn === 'number' && end.turn > 0
          ? end.turn
          : seen + 1;
    const change = changes.get(turn);
    out.push({
      turn,
      seq: end.seq,
      startedAt: open === null ? null : open.startedAt,
      endedAt: end.ts,
      reason: typeof payload.reason === 'string' ? payload.reason : '',
      files: change === undefined ? [] : change.files,
      added: change === undefined ? 0 : change.added,
      removed: change === undefined ? 0 : change.removed,
    });
    open = null;
  }
  return out;
}

/** 一个轮次在这块面板上的时间：优先结束时刻（切点就在那一刻），没有就退回开始时刻。 */
export function branchPointTime(point: BranchPoint): string {
  const ts = point.endedAt ?? point.startedAt;
  return ts === null ? '' : TIME_FORMAT.format(new Date(ts));
}

/** 「第 N 轮」。与对话流的段头同一个说法。 */
export function turnLabel(turn: number): string {
  return ui('morrow.checkpoints.turn', { v1: turn });
}

/**
 * 面板用到的那两个调用。
 *
 * 不收整张 HaijiaweApi：它要求二十多个方法，而这里只碰两个。收窄之后 MorrowShell 继续
 * 按 <MorrowCheckpoints model={model} onClose={...} /> 调用（数据源缺省由面板自己拿
 * 页面的 token 现建），测试也不用为了两个方法伪造整张接口。
 */
/** 一次读日志的答案：事件本身，加上「读到页数上限还没读完」这件事。 */
export interface CheckpointEvents {
  events: Event[];
  /** true = 日志比读到的长。轮次列表因此可能不是全部，面板必须说出口。 */
  truncated: boolean;
}

export interface CheckpointApi {
  /** 读这个会话的事件，按 seq 升序。truncated 是「读到页数上限还没读完」。 */
  events(sessionId: string): Promise<CheckpointEvents>;
  /** 从 atSeq 复制出一个新会话。 */
  fork(sessionId: string, atSeq: number): Promise<CreateSessionResponse>;
}

/** 缺省数据源：和 MorrowGit / MorrowGoal 一样，用页面的 token 现建一个客户端。 */
let sharedClient: HaijiaweClient | null = null;
function http(): HaijiaweClient {
  sharedClient ??= new HaijiaweClient({ token: captureToken() });
  return sharedClient;
}

/**
 * 翻页读完整个日志。
 *
 * 停的条件与 SessionStore 读历史一致：nextAfter 不再前进，或者已经追上 lastSeq。
 * 坏帧**不在这里吞掉** —— decodeEvent 抛错就让它抛：读失败与「没有轮次」必须是两个画面。
 */
async function readEvents(sessionId: string): Promise<CheckpointEvents> {
  const client = http();
  const out: Event[] = [];
  let after = 0;
  let truncated = false;
  for (let page = 0; page < MAX_PAGES; page += 1) {
    const answer = await client.events(sessionId, after, EVENT_PAGE);
    for (const raw of answer.events) out.push(decodeEvent(raw));
    if (answer.nextAfter <= after || answer.nextAfter >= answer.lastSeq) return { events: out, truncated };
    after = answer.nextAfter;
    // 最后一圈还能再翻一次却没翻，就是「没读完」：说出口，不假装这就是全部。
    truncated = page + 1 >= MAX_PAGES;
  }
  return { events: out, truncated };
}

const defaultSource: CheckpointApi = {
  events: readEvents,
  fork: (sessionId, atSeq) => http().forkSession(sessionId, atSeq),
};

/** 一次读取的四种结局。判别联合而不是几个互不相干的 state：画错的那条路要先改类型才走得通。 */
type Outcome =
  | { kind: 'loading' }
  | { kind: 'failed'; message: string }
  | { kind: 'none' }
  | { kind: 'points'; points: readonly BranchPoint[]; truncated: boolean };

/** 失败原文。后端的话比这里的兜底句有用，所以只要有就照抄。 */
function failureText(failure: unknown, fallback: string): string {
  if (failure instanceof Error && failure.message !== '') return failure.message;
  return fallback;
}

export interface MorrowCheckpointsProps {
  model: MorrowShellModel;
  onClose: () => void;
  /**
   * 数据源。缺省走 client.events / client.forkSession；测试注入一个假的。
   * 做成注入而不是让面板自己找数据源，是因为渲染路径只认 props（docs/18 §6）。
   */
  source?: CheckpointApi;
}

export function MorrowCheckpoints({ model, onClose, source }: MorrowCheckpointsProps): JSX.Element {
  const sessionId = model.activeSessionId;
  const [outcome, setOutcome] = useState<Outcome>({ kind: 'loading' });
  /** 重读计数器：失败之后「再读一次」走这条路，而不是再抄一份请求代码。 */
  const [reload, setReload] = useState(0);
  /** 选中的切点 seq。null = 还没挑。 */
  const [selected, setSelected] = useState<number | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [forking, setForking] = useState(false);
  const [forkError, setForkError] = useState<string | null>(null);
  /** 已经建出来的会话 id。分支成功必须看得见结果，不然就是点了没反应。 */
  const [created, setCreated] = useState<string | null>(null);

  // 换会话就清掉选中与提示：它们说的是另一个日志里的另一轮。
  useEffect(() => {
    setSelected(null);
    setConfirming(false);
    setForkError(null);
    setCreated(null);
  }, [sessionId]);

  useEffect(() => {
    if (sessionId === null) {
      setOutcome({ kind: 'none' });
      return undefined;
    }
    let live = true;
    setOutcome({ kind: 'loading' });
    const api = source ?? defaultSource;
    api.events(sessionId).then(
      (page) => {
        if (!live) return;
        const points = branchPointsFrom(page.events);
        // 空列表是一句陈述（这个会话还没有完整的轮次），不是读失败。
        setOutcome(
          points.length === 0
            ? { kind: 'none' }
            : { kind: 'points', points, truncated: page.truncated },
        );
      },
      (failure: unknown) => {
        if (!live) return;
        setOutcome({ kind: 'failed', message: failureText(failure, ui('morrow.checkpoints.readFailed')) });
      },
    );
    return () => {
      live = false;
    };
  }, [sessionId, source, reload]);

  const retry = useCallback(() => {
    setReload((n) => n + 1);
  }, []);

  const points = outcome.kind === 'points' ? outcome.points : [];
  const active = useMemo(
    () => points.find((point) => point.seq === selected) ?? null,
    [points, selected],
  );

  /**
   * 开新分支。
   *
   * 这是这块面板上唯一会写日志的按钮，所以它只在确认条之后才被调。参数是选中那一轮的
   * 切点 seq —— 服务端把「切点落在轮次中间」与「切点不是日志里的 seq」都拒成 400，所以
   * 这个数必须来自日志本身，不能自己算一个。
   */
  const createBranch = (atSeq: number): void => {
    if (sessionId === null) return;
    const api = source ?? defaultSource;
    setConfirming(false);
    setForking(true);
    setForkError(null);
    setCreated(null);
    api.fork(sessionId, atSeq).then(
      (answer) => {
        setForking(false);
        setCreated(answer.session.id);
      },
      (failure: unknown) => {
        setForking(false);
        setForkError(failureText(failure, ui('morrow.checkpoints.forkFailed')));
      },
    );
  };

  const body = (): JSX.Element => {
    if (sessionId === null) {
      return (
        <div className="mo-canvas-empty">
          <p className="mo-canvas-empty-title">{ui('morrow.checkpoints.emptyNoSession.title')}</p>
          <p className="mo-canvas-empty-hint">{ui('morrow.checkpoints.emptyNoSession.hint')}</p>
        </div>
      );
    }
    if (outcome.kind === 'loading') {
      return (
        <p className="mo-ckpt-loading" role="status">
          {ui('morrow.checkpoints.loading')}
        </p>
      );
    }
    if (outcome.kind === 'failed') {
      return (
        <div className="mo-ckpt-error" role="status">
          <p className="mo-ckpt-error-title">{ui('morrow.checkpoints.errorTitle')}</p>
          {/* 后端原文照抄：日志读坏了与日志不存在说的是两件事，概括掉就分辨不出来了。 */}
          <p className="mo-ckpt-error-body">{outcome.message}</p>
          <p className="mo-ckpt-note">{ui('morrow.checkpoints.errorNote')}</p>
          <button type="button" className="mo-ckpt-action" onClick={retry}>
            {ui('morrow.checkpoints.retry')}
          </button>
        </div>
      );
    }
    if (outcome.kind === 'none') {
      return (
        <div className="mo-ckpt-none">
          <p className="mo-ckpt-none-title">{ui('morrow.checkpoints.noneTitle')}</p>
          <p className="mo-ckpt-none-hint">{ui('morrow.checkpoints.noneHint')}</p>
        </div>
      );
    }
    return (
      <>
        {outcome.truncated ? (
          // 没读完就说没读完：把「只看到前面这些」画成「只有这些轮次」是在替日志撒谎，
          // 而读者会据此以为后面的轮次不存在、没法开分支。
          <p className="mo-ckpt-truncated" role="status">
            {ui('morrow.checkpoints.truncated', { v1: MAX_PAGES * EVENT_PAGE })}
          </p>
        ) : null}
        <ul className="mo-ckpt-list" aria-label={ui('morrow.checkpoints.listAria')}>
          {outcome.points.map((point, index) => {
            const isActive = point.seq === selected;
            const time = branchPointTime(point);
            return (
              <li key={point.seq} className={'mo-ckpt-row' + (isActive ? ' is-active' : '')}>
                <button
                  type="button"
                  className="mo-ckpt-point"
                  aria-pressed={isActive}
                  onClick={() => {
                    setSelected(isActive ? null : point.seq);
                    setConfirming(false);
                    setForkError(null);
                    setCreated(null);
                  }}
                >
                  <span className="mo-ckpt-turn">{turnLabel(point.turn)}</span>
                  <span className="mo-ckpt-time mo-mono">{time}</span>
                  <span className="mo-ckpt-summary">
                    {point.files.length === 0
                      ? ui('morrow.checkpoints.noFiles')
                      : ui(
                          point.files.length === 1
                            ? 'morrow.checkpoints.files.one'
                            : 'morrow.checkpoints.files.many',
                          {
                            v1: point.files.length,
                            v2: point.added,
                            v3: point.removed,
                          },
                        )}
                  </span>
                  <span
                    className="mo-ckpt-seq mo-mono"
                    title={ui('morrow.checkpoints.seqTitle', { v1: point.seq })}
                  >
                    #{point.seq}
                  </span>
                  {/* 只有最后一个切点是「最新」：它在日志末尾，之后的轮次不存在。 */}
                  {index === outcome.points.length - 1 ? (
                    <span className="mo-ckpt-latest">{ui('morrow.checkpoints.latest')}</span>
                  ) : null}
                </button>
              </li>
            );
          })}
        </ul>

        <section className="mo-ckpt-detail" aria-label={ui('morrow.checkpoints.detailAria')}>
          {active === null ? (
            <p className="mo-ckpt-hint">{ui('morrow.checkpoints.detailHint')}</p>
          ) : (
            <>
              <header className="mo-ckpt-detail-head">
                <span className="mo-ckpt-detail-title">
                  {ui('morrow.checkpoints.detailTitle', { v1: turnLabel(active.turn) })}
                </span>
                <span className="mo-ckpt-detail-seq mo-mono">atSeq {active.seq}</span>
              </header>
              <p className="mo-ckpt-detail-summary">
                {ui('morrow.checkpoints.copySummary', {
                  v1: active.seq,
                  v2: turnLabel(active.turn),
                })}
              </p>
              {active.files.length === 0 ? (
                <p className="mo-ckpt-note">{ui('morrow.checkpoints.noFileDetail')}</p>
              ) : (
                <ul className="mo-ckpt-files" aria-label={ui('morrow.checkpoints.filesAria')}>
                  {active.files.map((file) => (
                    <li key={file.path} className="mo-ckpt-file">
                      <span className="mo-ckpt-path mo-mono mo-truncate" title={file.path}>
                        {file.path}
                      </span>
                      <span className="mo-ckpt-stat mo-mono">
                        +{file.added} −{file.removed}
                      </span>
                    </li>
                  ))}
                </ul>
              )}
              {/* 这一条是这块面板最重要的一句：新会话复制的是日志，不是文件。 */}
              <p className="mo-ckpt-note">{ui('morrow.checkpoints.fileNote')}</p>
              {active.reason === '' ? null : (
                <p className="mo-ckpt-note">
                  {ui('morrow.checkpoints.reasonNote', { v1: turnReasonText(active.reason) })}
                </p>
              )}
              <div className="mo-ckpt-actions">
                <button
                  type="button"
                  className="mo-ckpt-action is-primary"
                  onClick={() => {
                    setConfirming(true);
                    setForkError(null);
                    setCreated(null);
                  }}
                  disabled={forking}
                >
                  {ui('morrow.checkpoints.branchAction')}
                </button>
              </div>
              {confirming ? (
                <div
                  className="mo-ckpt-confirm"
                  role="alertdialog"
                  aria-label={ui('morrow.checkpoints.confirmAria')}
                >
                  <p className="mo-ckpt-confirm-text">
                    {ui('morrow.checkpoints.confirmText', {
                      v1: turnLabel(active.turn),
                      v2: active.seq,
                    })}
                  </p>
                  <div className="mo-ckpt-actions">
                    <button
                      type="button"
                      className="mo-ckpt-action"
                      onClick={() => setConfirming(false)}
                    >
                      {ui('morrow.checkpoints.cancel')}
                    </button>
                    <button
                      type="button"
                      className="mo-ckpt-action is-primary"
                      onClick={() => createBranch(active.seq)}
                    >
                      {ui('morrow.checkpoints.confirm')}
                    </button>
                  </div>
                </div>
              ) : null}
              {forking ? (
                <p className="mo-ckpt-loading" role="status">
                  {ui('morrow.checkpoints.forking')}
                </p>
              ) : null}
              {forkError !== null ? (
                <div className="mo-ckpt-error" role="status">
                  <p className="mo-ckpt-error-title">{ui('morrow.checkpoints.forkErrorTitle')}</p>
                  <p className="mo-ckpt-error-body">{forkError}</p>
                </div>
              ) : null}
              {created !== null ? (
                <p className="mo-ckpt-notice" role="status">
                  {ui('morrow.checkpoints.created', { v1: created })}
                </p>
              ) : null}
            </>
          )}
        </section>
      </>
    );
  };

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.checkpoints.title')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.checkpoints.title')}</span>
        <span className="mo-spacer" />
        <button
          type="button"
          className="mo-canvas-close"
          onClick={onClose}
          title={ui('morrow.canvas.collapseTitle')}
        >
          {ui('morrow.canvas.collapse')}
        </button>
      </header>
      <div className="mo-canvas-body mo-ckpt-body">{body()}</div>
    </section>
  );
}
