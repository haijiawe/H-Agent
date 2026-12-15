// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 搜索面板（搬自 Morrow 的 features/search.tsx）。
// 数据来自 GET /api/sessions/{id}/search?q= —— 在这个会话的工作区里按子串找文本行，
// 契约见 docs/contracts/api.md §4.22。
//
// 五条规矩：
//   1. **空查询不发请求。** 服务端对空或空白的 q 回 400，而不是「返回全部」——
//      空串会匹配每一行，那从来不是往搜索框里打字的人想要的。所以搜索框为空时
//      面板画的是「输入关键词」这句说明，而不是用一次注定失败的请求去证明「你没
//      输入」：那样 400 会长成「搜索失败」，把一件正常的事画成故障。
//   2. **三态不许压成两态。** 读着、读失败、确实没有命中，是三个画面。读失败绝不
//      画成空结果——面板顶部写着「扫描了 N 个文件」，而 N 只有服务端说得准。
//   3. **命中按文件分组**：一行文件名，下面每行是「行号 + 命中的那一行」，命中词
//      高亮。参考实现还有「会话」「成品」两组，H 只提供文件搜索，所以不做那两组
//      的空壳——三个永远空着的分节比一个诚实的分节更难看懂。
//   4. **files 与 truncated 要出现在统计行里。** 它们回答的是「这次扫得有多全」，
//      也就是「没找到」到底是「确实没有」还是「还没扫到」。少这一句，空结果会
//      自己长出它没有的意思。
//   5. **不做导航按钮。** 预览壳没有打开文件的能力，点了没反应的按钮比没有按钮
//      贵得多：文件名下面直接给整条相对路径，读者可以自己去盘上找。
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { JSX } from 'react';
import { captureToken, HaijiaweClient, type WorkspaceHit, type WorkspaceSearch } from '../../api/core/client';
import type { MorrowShellModel } from '../shared/types';
import { SearchIcon } from '../shared/icons';
import { t as ui } from '../../i18n';
import './morrow-search.css';

/**
 * 面板用到的那一个调用。
 *
 * 不直接收 `HaijiaweApi`：它要求二十多个方法，而这里只碰一个。收窄之后 MorrowShell
 * 继续按原样 `<MorrowSearch model={...} onClose={...} />` 调用（数据源缺省由面板
 * 自己拿页面的 token 现建），测试也不用为了一个方法伪造整张接口。
 */
export interface SearchApi {
  /** 在会话 id 的工作区里搜 query。sessionId 决定搜哪儿：工作区来自会话日志。 */
  searchWorkspace(sessionId: string, query: string): Promise<WorkspaceSearch>;
}

export interface MorrowSearchProps {
  /**
   * The two facts this panel reads off the shell: which session's workspace to
   * search, and that workspace's absolute path. The production shell supplies
   * only these two, while the preview shell still passes its full model.
   */
  model: Pick<MorrowShellModel, 'activeSessionId' | 'workspace'>;
  /** 数据源。由外壳注入；不给时面板用页面 token 现建一个客户端，只建一次。 */
  source?: SearchApi;
  onClose: () => void;
}

/**
 * 输入防抖窗口。
 *
 * 参考实现是 160ms；这里取 150ms，理由和它一样：请求应该跟着**停顿**走，不是跟着
 * 按键走。一次搜索要读几千个文件，每敲一个字母发一次，最后回来的多半还是前一个
 * 关键词的答案。
 */
const DEBOUNCE_MS = 150;

/** 缺省数据源：和 MorrowConnectors / MorrowMemory 一样，用页面的 token 现建一个。 */
let sharedClient: HaijiaweClient | null = null;
function defaultSource(): SearchApi {
  sharedClient ??= new HaijiaweClient({ token: captureToken() });
  return sharedClient;
}

function reason(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

/**
 * 一次搜索的四种结局。
 *
 * 写成一个判别联合而不是四个互不相干的 state：这样「读失败」与「零命中」在类型上
 * 就是两个东西，画错的那条路要先改类型才走得通——而它们的区别正是这块面板最容易被
 * 写丢的一件事。
 */
type Outcome =
  | { kind: 'idle' }
  | { kind: 'loading'; query: string }
  | { kind: 'failed'; query: string; message: string }
  | { kind: 'done'; report: WorkspaceSearch };

interface Piece {
  text: string;
  hit: boolean;
}

/**
 * 把一行拆成「命中」与「没命中」的片段，供高亮使用。
 *
 * 服务端大小写不敏感（先把两边 `to_lowercase` 再找子串），这里照同一条规则找，
 * 所以界面高亮的那一段就是服务端匹配的那一段。但**大小写折叠会改变字符串长度**
 * （例如 `İ` 折成两个码位），这时整行按原文渲染、不高亮：在折过的字符串上算出的
 * 下标切原串，会切到字符中间，画出来的是半截乱码而不是高亮。宁可不高亮，也不画错的。
 */
function pieces(text: string, needle: string): Piece[] {
  const lowered = text.toLowerCase();
  const target = needle.toLowerCase();
  if (target === '' || lowered.length !== text.length) return [{ text, hit: false }];
  const out: Piece[] = [];
  let cursor = 0;
  while (cursor < text.length) {
    const at = lowered.indexOf(target, cursor);
    if (at < 0) break;
    if (at > cursor) out.push({ text: text.slice(cursor, at), hit: false });
    out.push({ text: text.slice(at, at + target.length), hit: true });
    cursor = at + target.length;
  }
  if (cursor < text.length) out.push({ text: text.slice(cursor), hit: false });
  return out;
}

function Highlighted({ text, needle }: { text: string; needle: string }): JSX.Element {
  return (
    <>
      {pieces(text, needle).map((piece, index) =>
        piece.hit ? <mark key={index}>{piece.text}</mark> : <span key={index}>{piece.text}</span>,
      )}
    </>
  );
}

interface FileGroup {
  path: string;
  /** 文件名：分组标题那一行只放它，整条路径太长，360px 里会被挤成省略号。 */
  name: string;
  /** 目录部分，单独一行小字给出去——它是「这是哪个文件」的另一半。 */
  dir: string;
  hits: WorkspaceHit[];
}

/**
 * 按文件分组。
 *
 * Map 保留首次插入的顺序，而服务端已经把命中按路径、行号排过序（workspace_route.rs
 * 的 hits.sort_by），所以这里不再排一次：两份排序规则一旦不一致，读者看到的顺序就
 * 和下一次搜索不一样了。
 */
function groupHits(hits: readonly WorkspaceHit[]): FileGroup[] {
  const byPath = new Map<string, FileGroup>();
  for (const hit of hits) {
    let group = byPath.get(hit.path);
    if (group === undefined) {
      // 路径一律是 / 分隔的（与文件树同一种写法），所以只认 / 就够了。
      const cut = hit.path.lastIndexOf('/');
      group = {
        path: hit.path,
        name: cut < 0 ? hit.path : hit.path.slice(cut + 1),
        dir: cut < 0 ? '' : hit.path.slice(0, cut),
        hits: [],
      };
      byPath.set(hit.path, group);
    }
    group.hits.push(hit);
  }
  return [...byPath.values()];
}

export function MorrowSearch({ model, source, onClose }: MorrowSearchProps): JSX.Element {
  const [query, setQuery] = useState('');
  const [outcome, setOutcome] = useState<Outcome>({ kind: 'idle' });
  /** 重搜的计数器：失败之后「再搜一次」走的就是这条路，而不是再抄一份请求代码。 */
  const [nonce, setNonce] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  /** 请求序号：只让最后一次请求的结果上屏，先发的后到不许盖掉后发的。 */
  const seq = useRef(0);

  // 打开面板就聚焦输入框：这个面板存在的唯一理由就是打字。
  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  const sessionId = model.activeSessionId;

  useEffect(() => {
    const needle = query.trim();
    if (needle === '' || sessionId === null) {
      // 两种情况都不发请求：空查询服务端会回 400（那是「你没输入」，不是故障），
      // 而没有会话就没有工作区（那是「没得搜」，也不是故障）。
      seq.current += 1;
      setOutcome({ kind: 'idle' });
      return;
    }
    const mine = ++seq.current;
    const timer = setTimeout(() => {
      setOutcome({ kind: 'loading', query: needle });
      const api = source ?? defaultSource();
      api.searchWorkspace(sessionId, needle).then(
        (report) => {
          if (mine !== seq.current) return;
          setOutcome({ kind: 'done', report });
        },
        (failure: unknown) => {
          if (mine !== seq.current) return;
          // 失败时一个命中都不画：错误和结果同屏，读者会以为搜到的就是这些。
          setOutcome({ kind: 'failed', query: needle, message: reason(failure) });
        },
      );
    }, DEBOUNCE_MS);
    return () => {
      clearTimeout(timer);
    };
  }, [query, sessionId, source, nonce]);

  const retry = useCallback(() => {
    setNonce((n) => n + 1);
  }, []);

  // 高亮用的是**产生这批结果的那个关键词**（服务端原样回声），不是输入框里现在的
  // 那一串：防抖窗口里读者又敲了几个字母时，拿新关键词去切旧结果会高亮错地方。
  const needle = outcome.kind === 'done' ? outcome.report.query || query.trim() : '';

  const groups = useMemo(
    () => (outcome.kind === 'done' ? groupHits(outcome.report.hits) : []),
    [outcome],
  );

  const scope =
    sessionId === null
      ? ui('morrow.search.noSessionScope')
      : model.workspace === ''
        ? ui('morrow.search.noWorkspace')
        : model.workspace;

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.search.aria')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.search.title')}</span>
        <span className="mo-spacer" />
        <button
          type="button"
          className="mo-canvas-close"
          onClick={onClose}
          title={ui('morrow.search.collapse')}
        >
          {ui('morrow.search.collapse')}
        </button>
      </header>
      <div className="mo-canvas-body">
        <div className="mo-srch-bar">
          <SearchIcon size={14} />
          <input
            ref={inputRef}
            type="search"
            className="mo-srch-input"
            value={query}
            placeholder={ui('morrow.search.placeholder')}
            aria-label={ui('morrow.search.inputAria')}
            spellCheck={false}
            autoComplete="off"
            disabled={sessionId === null}
            onChange={(event) => setQuery(event.target.value)}
          />
        </div>
        {/* 搜的是哪个工作区必须写在面板上：同一个路径下没有命中，和这个面板根本没在
            查那个路径，长得一模一样。 */}
        <p className="mo-srch-scope mo-mono" title={model.workspace}>
          {scope}
        </p>

        {outcome.kind === 'idle' ? (
          <div className="mo-srch-idle">
            <p className="mo-srch-idle-title">
              {sessionId === null
                ? ui('morrow.search.idleNoSessionTitle')
                : ui('morrow.search.idleTitle')}
            </p>
            <p className="mo-srch-idle-hint">
              {sessionId === null
                ? ui('morrow.search.idleNoSessionHint')
                : ui('morrow.search.idleHint')}
            </p>
          </div>
        ) : outcome.kind === 'loading' ? (
          <p className="mo-srch-loading" role="status">
            {ui('morrow.search.loading', { v1: outcome.query })}
          </p>
        ) : outcome.kind === 'failed' ? (
          <div className="mo-srch-error" role="status">
            <p className="mo-srch-error-title">{ui('morrow.search.errorTitle')}</p>
            <p className="mo-srch-error-body">{outcome.message}</p>
            <p className="mo-srch-note">{ui('morrow.search.errorNotProof')}</p>
            <button type="button" className="mo-srch-retry" onClick={retry}>
              {ui('morrow.search.retry')}
            </button>
          </div>
        ) : (
          <>
            {outcome.report.hits.length === 0 ? (
              <div className="mo-srch-empty">
                <p className="mo-srch-empty-title">
                  {ui('morrow.search.emptyTitle', { v1: needle })}
                </p>
                <p className="mo-srch-empty-hint">
                  {outcome.report.files === 0
                    ? ui('morrow.search.emptyNoFiles')
                    : ui('morrow.search.emptyNoLines')}
                </p>
              </div>
            ) : (
              groups.map((group) => (
                <section key={group.path} className="mo-srch-file" aria-label={group.path}>
                  <header className="mo-srch-file-head">
                    <span className="mo-srch-file-name mo-truncate" title={group.path}>
                      {group.name}
                    </span>
                    <span className="mo-srch-file-count mo-mono">{group.hits.length}</span>
                  </header>
                  {group.dir === '' ? null : (
                    <p className="mo-srch-file-dir mo-mono mo-truncate" title={group.path}>
                      {group.dir}
                    </p>
                  )}
                  <ol className="mo-srch-hits">
                    {group.hits.map((hit) => (
                      <li
                        key={group.path + ':' + String(hit.line) + ':' + String(hit.column)}
                        className="mo-srch-hit"
                      >
                        <span
                          className="mo-srch-lineno mo-mono"
                          aria-label={ui('morrow.search.lineAria', { v1: String(hit.line) })}
                        >
                          {hit.line}
                        </span>
                        <span className="mo-srch-text">
                          <Highlighted text={hit.text} needle={needle} />
                        </span>
                      </li>
                    ))}
                  </ol>
                </section>
              ))
            )}
            {/* 统计行：这是「没找到」与「还没扫到」唯一的分界线，所以它永远画，
                零命中时也画。 */}
            <p className="mo-srch-stats">
              {ui('morrow.search.stats', {
                v1: String(outcome.report.files),
                v2: String(outcome.report.hits.length),
              })}
              {outcome.report.truncated ? (
                <span className="mo-srch-truncated">
                  {' · '}
                  {ui('morrow.search.truncated')}
                </span>
              ) : null}
            </p>
          </>
        )}
      </div>
    </section>
  );
}
