import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { JSX } from 'react';
import { captureToken, HaijiaweClient, type SearchReport, type SearchHit } from '../../api/core/client';
import type { MorrowShellModel } from '../shared/types';
import { SearchIcon } from '../shared/icons';
import { t as ui } from '../../i18n';
import './morrow-find.css';

/**
 * 面板只依赖跨会话搜索这一个调用。
 *
 * MorrowShell 继续按 <MorrowFind model={...} onClose={...} /> 调用；缺省数据源由面板
 * 自己用页面 token 现建。测试只注入这一个方法，不用伪造整张 HaijiaweApi。
 */
export interface FindApi {
  searchAll(query: string, limit?: number): Promise<SearchReport>;
}

export interface MorrowFindProps {
  model: MorrowShellModel;
  source?: FindApi;
  onClose: () => void;
}

/** 参考实现是 160ms，这里取 150ms：搜索应跟着停顿走，不跟着每一次按键走。 */
const DEBOUNCE_MS = 150;
const SEARCH_LIMIT = 200;

let sharedClient: HaijiaweClient | null = null;
function defaultSource(): FindApi {
  // 和别的 Morrow 面板一样，仅建一次；token 从页面读取后由客户端自己保存。
  sharedClient ??= new HaijiaweClient({ token: captureToken() });
  return sharedClient;
}

function reason(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

/**
 * 四态写成一个判别联合：读失败与零命中在类型上就不是同一个东西。
 * 想把它们画成同一种画面，得先改这个类型——这正是这块面板最容易写错的边界。
 */
type Outcome =
  | { kind: 'idle' }
  | { kind: 'loading'; query: string }
  | { kind: 'failed'; query: string; message: string }
  | { kind: 'done'; report: SearchReport };

interface Piece {
  text: string;
  hit: boolean;
}

/**
 * 大小写不敏感地切开 snippet，供高亮使用。
 * 折叠大小写可能改变字符串长度；长度一旦变化就不高亮，宁可少一抹金色，也不要拿
 * 折过的下标去切原文，切出半截字符比不高亮更糟。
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

interface SessionGroup {
  sessionId: string;
  title: string;
  hits: SearchHit[];
}

/**
 * 按会话分组。
 *
 * Map 保留服务端给出的首次出现顺序；服务端已经排过序，这里再排一次只会让两份规则
 * 有分歧时画面跟着变。标题读不到时显示 sessionId：这是后端契约明确要求的退回，
 * 不显示的话读者看到的是一个没有身份的会话。
 */
function groupHits(hits: readonly SearchHit[]): SessionGroup[] {
  const bySession = new Map<string, SessionGroup>();
  for (const hit of hits) {
    let group = bySession.get(hit.sessionId);
    if (group === undefined) {
      group = { sessionId: hit.sessionId, title: hit.title || hit.sessionId, hits: [] };
      bySession.set(hit.sessionId, group);
    }
    group.hits.push(hit);
  }
  return [...bySession.values()];
}

export function MorrowFind({ source, onClose }: MorrowFindProps): JSX.Element {
  const [query, setQuery] = useState('');
  const [outcome, setOutcome] = useState<Outcome>({ kind: 'idle' });
  /** 失败后的重试只增加计数器，不复制一份请求代码。 */
  const [nonce, setNonce] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  /** 只让最后一次请求的结果上屏；先发后到的响应不能盖住后发的结果。 */
  const seq = useRef(0);

  // 面板一出现就聚焦输入框：这块面板存在的理由就是打字。
  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    const needle = query.trim();
    if (needle === '') {
      // 服务端对空/纯空白的 q 回 400，那从来不是读者的意思。直接回 idle，
      // 一次请求也不发；否则 400 会长成「搜索失败」，把正常操作画成故障。
      seq.current += 1;
      setOutcome({ kind: 'idle' });
      return;
    }
    const mine = ++seq.current;
    const timer = setTimeout(() => {
      setOutcome({ kind: 'loading', query: needle });
      const api = source ?? defaultSource();
      api.searchAll(needle, SEARCH_LIMIT).then(
        (report) => {
          if (mine !== seq.current) return;
          setOutcome({ kind: 'done', report });
        },
        (failure: unknown) => {
          if (mine !== seq.current) return;
          // 失败时不画任何命中：错误和结果同屏，读者会以为搜到的就是这些。
          setOutcome({ kind: 'failed', query: needle, message: reason(failure) });
        },
      );
    }, DEBOUNCE_MS);
    return () => {
      clearTimeout(timer);
    };
  }, [query, source, nonce]);

  const retry = useCallback(() => {
    setNonce((n) => n + 1);
  }, []);

  // 用服务端回声的 query 高亮，而不是输入框当前值：防抖窗口里又敲了几个字时，
  // 拿新词去切旧结果会高亮错地方。回声为空时退回请求词，避免整块结果没有高亮。
  const needle = outcome.kind === 'done' ? outcome.report.query || query.trim() : '';
  const groups = useMemo(
    () => (outcome.kind === 'done' ? groupHits(outcome.report.hits) : []),
    [outcome],
  );

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.find.title')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.find.title')}</span>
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
      <div className="mo-canvas-body">
        <div className="mo-find-bar">
          <SearchIcon size={14} />
          <input
            ref={inputRef}
            type="search"
            className="mo-find-input"
            value={query}
            placeholder={ui('morrow.find.placeholder')}
            aria-label={ui('morrow.find.searchAria')}
            spellCheck={false}
            autoComplete="off"
            onChange={(event) => setQuery(event.target.value)}
          />
        </div>

        {outcome.kind === 'idle' ? (
          <div className="mo-find-idle">
            <p className="mo-find-idle-title">{ui('morrow.find.idleTitle')}</p>
            <p className="mo-find-idle-hint">{ui('morrow.find.idleHint')}</p>
          </div>
        ) : outcome.kind === 'loading' ? (
          <p className="mo-find-loading" role="status">
            {ui('morrow.find.loading', { v1: outcome.query })}
          </p>
        ) : outcome.kind === 'failed' ? (
          <div className="mo-find-error" role="status">
            <p className="mo-find-error-title">{ui('morrow.find.errorTitle')}</p>
            <p className="mo-find-error-body">{outcome.message}</p>
            <p className="mo-find-note">{ui('morrow.find.errorNote')}</p>
            <button type="button" className="mo-find-retry" onClick={retry}>
              {ui('morrow.find.retry')}
            </button>
          </div>
        ) : (
          <>
            {outcome.report.hits.length === 0 ? (
              <div className="mo-find-empty">
                <p className="mo-find-empty-title">
                  {ui('morrow.find.emptyTitle', { v1: needle })}
                </p>
                <p className="mo-find-empty-hint">
                  {outcome.report.sessions === 0
                    ? ui('morrow.find.emptyNoSessions')
                    : ui('morrow.find.emptyNoMatch')}
                </p>
              </div>
            ) : (
              groups.map((group) => (
                <section key={group.sessionId} className="mo-find-session" aria-label={group.title}>
                  <header className="mo-find-session-head">
                    <span className="mo-find-session-title mo-truncate" title={group.title}>
                      {group.title}
                    </span>
                    <span className="mo-find-session-count mo-mono">{group.hits.length}</span>
                  </header>
                  <ol className="mo-find-hits">
                    {group.hits.map((hit) => (
                      <li
                        key={group.sessionId + ':' + String(hit.seq) + ':' + hit.type}
                        className="mo-find-hit"
                      >
                        <span className="mo-find-hit-meta mo-mono">
                          {String(hit.seq)} · {hit.type}
                        </span>
                        <span className="mo-find-snippet">
                          <Highlighted text={hit.snippet} needle={needle} />
                        </span>
                      </li>
                    ))}
                  </ol>
                </section>
              ))
            )}
            {/* 统计行常驻，零命中时也画：它回答「没找到」是扫过后的事实还是没扫到。 */}
            <p className="mo-find-stats">
              {ui('morrow.find.stats', {
                v1: outcome.report.sessions,
                v2: outcome.report.hits.length,
              })}
              {outcome.report.truncated ? (
                <span className="mo-find-truncated">{ui('morrow.find.truncated')}</span>
              ) : null}
            </p>
            {/* diagnostics 单独一块。读不了的会话不是命中，更不是「没有命中」：
                一个 32 MiB 的文件被跳过时，不写这句就是在骗读者说那条会话不存在。 */}
            {(outcome.report.diagnostics ?? []).length > 0 ? (
              <section
                className="mo-find-diagnostics"
                aria-label={ui('morrow.find.diagnosticsAria')}
              >
                <p className="mo-find-diagnostics-title">{ui('morrow.find.diagnosticsTitle')}</p>
                <ul className="mo-find-diagnostics-list">
                  {(outcome.report.diagnostics ?? []).map((line, index) => (
                    <li key={index}>{line}</li>
                  ))}
                </ul>
              </section>
            ) : null}
          </>
        )}
      </div>
    </section>
  );
}
