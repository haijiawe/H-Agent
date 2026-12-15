// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 改动面板：Morrow 右画布轨道里的版本页（features/git.tsx），观感与信息结构照搬，
// 数据换成本地 HTTP 路由 —— H 没有 Electron IPC，也没有它那份 GitStatus。
//
// 三条路由，都在 crates/server/src/workspace_route.rs：
//   GET  /api/sessions/{id}/diff            → { files: [{ path, status, additions, deletions }] }
//   GET  /api/sessions/{id}/diff?path=<相对路径> → { path, status, text, truncated }
//   POST /api/sessions/{id}/revert { path }  → { path, bytes, sha256 }
//
// 五条规矩：
//   1. **text 是 git 的原始输出，服务端不解析**（api.md §4.19 写了理由）。这里也不解析
//      成 hunk 结构：按行首字符着色就够，而「兼容 git 的每一种写法」这件事 git 自己
//      做得更好，第二份解析器只会在奇怪的文件上先坏。
//   2. **二进制文件是一句说明，不是乱码**：服务端对二进制只发一行 `Binary file …`，
//      这里照抄那一行并在下面说明为什么看不到字节。
//   3. **读失败不是空列表**：读不到改动、工作区没有改动，是两件相反的事，必须画成
//      两种画面；把前者画成空表，读者会以为工作区是干净的。
//   4. **历史这一格没有数据源**：H 没有 git log 路由，所以这一格如实说明，
//      不画一条假时间线。
//   5. **写不了的按钮不画**：untracked 的文件没有已提交版本（服务端 409 拒绝），
//      所以它不出现「恢复」，只出现一句解释。
import { useEffect, useMemo, useState } from 'react';
import type { JSX } from 'react';
import { captureToken, HaijiaweClient } from '../../api/core/client';
import type { GitChange, GitFileDiff, GitRevert } from '../../api/core/client';
import type { MorrowShellModel } from '../shared/types';
import { t as ui } from '../../i18n';
import './morrow-git.css';

/**
 * 界面最多画多少行差异。
 *
 * 与参考实现同一个数。这不是服务端的 1 MiB 上限（那个走 `truncated`），而是渲染上限：
 * 一个 6 万行的 diff 在浏览器里滚动一次要卡三秒，而读者真正会看的永远是最前面几屏。
 */
const MAX_DIFF_LINES = 6000;

/** 一个 git 状态词在这张表里的样子：字母、色调、人话。 */
interface StatusWord {
  letter: string;
  tone: string;
  key: string;
}

/**
 * 状态词。
 *
 * 词表来自 api.md §4.19：status 是 git 的词，不是这个契约发明的词，所以这里只做
 * 「翻译成人话」，不重新定义一个状态。
 */
const STATUS_WORDS: Readonly<Record<string, StatusWord>> = {
  modified: { letter: 'M', tone: 'mod', key: 'morrow.git.status.modified' },
  added: { letter: 'A', tone: 'new', key: 'morrow.git.status.added' },
  deleted: { letter: 'D', tone: 'del', key: 'morrow.git.status.deleted' },
  renamed: { letter: 'R', tone: 'move', key: 'morrow.git.status.renamed' },
  untracked: { letter: '?', tone: 'untracked', key: 'morrow.git.status.untracked' },
  conflicted: { letter: '!', tone: 'conflict', key: 'morrow.git.status.conflicted' },
  unchanged: { letter: '=', tone: 'clean', key: 'morrow.git.status.unchanged' },
};

/**
 * 查一个状态词。
 *
 * 表里没有的词原样显示：一个更新的服务端可以多给一个词，那是数据；把它折叠成
 * 「修改」就是替服务端撒谎，而读者会照着这个谎去恢复文件。
 */
function statusWord(status: string): StatusWord {
  const known = STATUS_WORDS[status];
  if (known !== undefined) return known;
  return { letter: '·', tone: 'mod', key: status === '' ? 'morrow.git.status.unknown' : status };
}

/** 差异里一行的种类。着色只看这一层。 */
type LineKind = 'file' | 'hunk' | 'add' | 'del' | 'meta' | 'ctx';

/**
 * git 的元信息行。
 *
 * 它们既不是增删也不是上下文：染成上下文的颜色会让「index abc..def」看起来像文件
 * 内容，而读者会去搜那一行。
 */
const META_PREFIXES: readonly string[] = [
  'diff --git ',
  'index ',
  'new file mode ',
  'deleted file mode ',
  'old mode ',
  'new mode ',
  'similarity index ',
  'rename from ',
  'rename to ',
  '\\ No newline',
];

/**
 * 一行的种类。
 *
 * 文件头必须**先于**增删判断：`+++` / `---` 也以 + 或 - 开头，顺序反了会把文件头
 * 染成一行新增和一行删除 —— 参考实现也是这个顺序。
 */
function lineKind(line: string): LineKind {
  if (line.startsWith('+++') || line.startsWith('---')) return 'file';
  if (line.startsWith('@@')) return 'hunk';
  for (const prefix of META_PREFIXES) {
    if (line.startsWith(prefix)) return 'meta';
  }
  if (line.startsWith('+')) return 'add';
  if (line.startsWith('-')) return 'del';
  return 'ctx';
}

/**
 * 这份差异是不是二进制的说明。
 *
 * 服务端对未跟踪的二进制文件自己写 `Binary file <path> (<n> bytes)`，对已被跟踪的
 * 二进制文件转述 git 的 `Binary files a/x and b/x differ`。两种都要认：认漏了的
 * 后果是面板把一句英文说明当成文件内容逐行涂色。
 */
function isBinaryText(text: string): boolean {
  return /^Binary files? /m.test(text);
}

/** 失败原文。后端的话比这里的兜底句有用，所以只要有就照抄。 */
function failureText(failure: unknown, fallback: string): string {
  if (failure instanceof Error && failure.message !== '') return failure.message;
  return fallback;
}

/** 缺省数据源：和 haijiaweAdapter 一样，用页面的 token 现建一个客户端。 */
let sharedClient: HaijiaweClient | null = null;
function http(): HaijiaweClient {
  sharedClient ??= new HaijiaweClient({ token: captureToken() });
  return sharedClient;
}

/**
 * 列表与单文件共用一条路由，答案靠形状分辨：数组是列表，对象是单文件。
 *
 * 形状不对时抛错而不是给一个空列表：空列表在这里的意思是「工作区是干净的」，
 * 而那是一句关于工作区的话，本面板没有资格在没读到的时候说。
 */
function defaultListChanges(sessionId: string): Promise<GitChange[]> {
  return http()
    .diff(sessionId)
    .then((answer) => {
      if (Array.isArray(answer)) return answer;
      throw new Error(ui('morrow.git.badListShape'));
    });
}

function defaultReadDiff(sessionId: string, path: string): Promise<GitFileDiff> {
  return http()
    .diff(sessionId, path)
    .then((answer) => {
      if (Array.isArray(answer)) throw new Error(ui('morrow.git.badFileShape'));
      return answer;
    });
}

function defaultRevert(sessionId: string, path: string): Promise<GitRevert> {
  return http().revertFile(sessionId, path);
}

/**
 * 差异正文。
 *
 * 单独一层是因为它要按 6000 行截断并给出说明：截断是这一层的事实，不是列表面板的事。
 */
function DiffLines({ text }: { text: string }): JSX.Element {
  const lines = useMemo(() => {
    const split = text.replace(/\r\n/g, '\n').split('\n');
    // 末尾换行不是一行：留着它会画出最后一条空行，像是文件末尾多了一行空内容。
    if (split.length > 0 && split[split.length - 1] === '') split.pop();
    return split;
  }, [text]);
  return (
    <>
      <div className="mo-git-diff" aria-label={ui('morrow.git.diffAria')}>
        {lines.slice(0, MAX_DIFF_LINES).map((line, index) => (
          <div key={index} className={'mo-git-line is-' + lineKind(line)}>
            {/* 空行也要占一行的高度：跳过它会让差异的上下对不齐。 */}
            {line === '' ? '\u00a0' : line}
          </div>
        ))}
      </div>
      {lines.length > MAX_DIFF_LINES ? (
        <p className="mo-git-note">
          {ui('morrow.git.renderedCap', { v1: MAX_DIFF_LINES, v2: lines.length })}
        </p>
      ) : null}
    </>
  );
}

export interface MorrowGitProps {
  model: MorrowShellModel;
  onClose: () => void;
  /**
   * 改动列表。缺省走 client.diff(id)；测试注入一个假的。
   * 做成注入而不是让面板自己找数据源，是因为渲染路径只认 props（docs/18 §6）。
   */
  listChanges?: (sessionId: string) => Promise<GitChange[]>;
  /** 一个文件的 unified diff。缺省走 client.diff(id, path)。 */
  readDiff?: (sessionId: string, path: string) => Promise<GitFileDiff>;
  /** 把文件恢复成已提交的字节。缺省走 client.revertFile(id, path)。 */
  revert?: (sessionId: string, path: string) => Promise<GitRevert>;
}

export function MorrowGit({ model, onClose, listChanges, readDiff, revert }: MorrowGitProps): JSX.Element {
  const sessionId = model.activeSessionId;
  const [tab, setTab] = useState<'changes' | 'history'>('changes');
  // null 表示「还在读」，空数组表示「读到了，并且没有改动」。两者不能合并。
  const [changes, setChanges] = useState<GitChange[] | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [listReload, setListReload] = useState(0);
  const [selected, setSelected] = useState<string | null>(null);
  const [diff, setDiff] = useState<GitFileDiff | null>(null);
  const [diffError, setDiffError] = useState<string | null>(null);
  const [diffReload, setDiffReload] = useState(0);
  const [confirming, setConfirming] = useState(false);
  const [revertError, setRevertError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  // 换会话就清掉选中与提示：它们描述的是另一个工作区，留着就是张冠李戴。
  useEffect(() => {
    setSelected(null);
    setDiff(null);
    setDiffError(null);
    setConfirming(false);
    setRevertError(null);
    setNotice(null);
  }, [sessionId]);

  useEffect(() => {
    if (sessionId === null) {
      setChanges([]);
      setListError(null);
      return;
    }
    let live = true;
    setChanges(null);
    setListError(null);
    const read = listChanges ?? defaultListChanges;
    read(sessionId).then(
      (next) => {
        if (!live) return;
        setChanges(next);
        setListError(null);
      },
      (failure: unknown) => {
        if (!live) return;
        // 失败时**不画空列表**：那会把「没读到」读成「工作区是干净的」。
        setChanges(null);
        setListError(failureText(failure, ui('morrow.git.listFailed')));
      },
    );
    return () => {
      live = false;
    };
  }, [sessionId, listReload, listChanges]);

  useEffect(() => {
    if (sessionId === null || selected === null) {
      setDiff(null);
      setDiffError(null);
      return;
    }
    let live = true;
    setDiff(null);
    setDiffError(null);
    const read = readDiff ?? defaultReadDiff;
    read(sessionId, selected).then(
      (next) => {
        if (!live) return;
        setDiff(next);
      },
      (failure: unknown) => {
        if (!live) return;
        setDiff(null);
        setDiffError(failureText(failure, ui('morrow.git.diffFailed')));
      },
    );
    return () => {
      live = false;
    };
  }, [sessionId, selected, diffReload, readDiff]);

  const active = useMemo(
    () => (changes ?? []).find((row) => row.path === selected) ?? null,
    [changes, selected],
  );

  /**
   * 恢复。
   *
   * 先问一句再动手：这是这个面板上唯一会丢东西的按钮，而「恢复到已提交的版本」丢掉
   * 的正是操作者刚才写下的那些行。参考实现在同一位置也是先弹一条确认。
   */
  const requestRevert = (path: string): void => {
    if (sessionId === null) return;
    const call = revert ?? defaultRevert;
    setConfirming(false);
    setRevertError(null);
    setNotice(null);
    call(sessionId, path).then(
      (done) => {
        setNotice(ui('morrow.git.revertNotice', { v1: done.path, v2: done.bytes }));
        // 列表与这一格都要重读：恢复之后两者都不再是刚才的样子。
        setListReload((n) => n + 1);
        setDiffReload((n) => n + 1);
      },
      (failure: unknown) => {
        setRevertError(failureText(failure, ui('morrow.git.revertFailed')));
      },
    );
  };

  const changesView = (): JSX.Element => {
    if (sessionId === null) {
      return (
        <div className="mo-canvas-empty">
          <p className="mo-canvas-empty-title">{ui('morrow.git.emptyNoSession.title')}</p>
          <p className="mo-canvas-empty-hint">{ui('morrow.git.emptyNoSession.hint')}</p>
        </div>
      );
    }
    if (listError !== null) {
      return (
        <div className="mo-git-error" role="status">
          <p className="mo-git-error-title">{ui('morrow.git.listError.title')}</p>
          <p className="mo-git-error-body">{listError}</p>
          <p className="mo-git-note">{ui('morrow.git.listError.note')}</p>
          <button type="button" className="mo-git-action" onClick={() => setListReload((n) => n + 1)}>
            {ui('morrow.git.retry')}
          </button>
        </div>
      );
    }
    if (changes === null) {
      return <p className="mo-git-loading">{ui('morrow.git.loadingList')}</p>;
    }
    if (changes.length === 0) {
      return (
        <div className="mo-canvas-empty">
          <p className="mo-canvas-empty-title">{ui('morrow.git.empty.title')}</p>
          <p className="mo-canvas-empty-hint">{ui('morrow.git.empty.hint')}</p>
        </div>
      );
    }
    return (
      <>
        <ul className="mo-git-list">
          {changes.map((row) => {
            const word = statusWord(row.status);
            const isActive = row.path === selected;
            return (
              <li key={row.path} className={'mo-git-row' + (isActive ? ' is-active' : '')}>
                <button
                  type="button"
                  className="mo-git-file"
                  aria-pressed={isActive}
                  onClick={() => {
                    setSelected(row.path);
                    setConfirming(false);
                    setRevertError(null);
                    setNotice(null);
                  }}
                >
                  <span className={'mo-git-chip is-' + word.tone} title={ui(word.key)} aria-hidden="true">
                    {word.letter}
                  </span>
                  <span className="mo-git-label">
                    <span className="mo-git-path mo-mono mo-truncate" title={row.path}>
                      {row.path}
                    </span>
                    <span className="mo-git-state">{ui(word.key)}</span>
                  </span>
                  <span className="mo-git-stat mo-mono">
                    <span className="mo-git-plus">+{row.additions}</span>
                    <span className="mo-git-minus">−{row.deletions}</span>
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
        <section className="mo-git-detail" aria-label={ui('morrow.git.diffAria')}>
          {selected === null ? (
            <p className="mo-git-hint">{ui('morrow.git.selectFile')}</p>
          ) : (
            <>
              <div className="mo-git-diff-head">
                <span className="mo-git-diff-path mo-mono mo-truncate" title={selected}>
                  {selected}
                </span>
                {/* untracked 没有已提交的版本：服务端会 409，所以这里给一句解释，不给按钮。 */}
                {active !== null && active.status === 'untracked' ? null : (
                  <button
                    type="button"
                    className="mo-git-action"
                    onClick={() => setConfirming(true)}
                    disabled={active === null}
                  >
                    {ui('morrow.git.revert')}
                  </button>
                )}
              </div>
              {active !== null && active.status === 'untracked' ? (
                <p className="mo-git-note">{ui('morrow.git.untrackedNote')}</p>
              ) : null}
              {confirming ? (
                <div className="mo-git-confirm" role="alertdialog" aria-label={ui('morrow.git.confirm.aria')}>
                  <span className="mo-git-confirm-text">
                    {ui('morrow.git.confirm.text', { v1: selected })}
                  </span>
                  <button type="button" className="mo-git-mini" onClick={() => setConfirming(false)}>
                    {ui('morrow.git.confirm.cancel')}
                  </button>
                  <button
                    type="button"
                    className="mo-git-mini is-danger"
                    onClick={() => requestRevert(selected)}
                  >
                    {ui('morrow.git.confirm.confirm')}
                  </button>
                </div>
              ) : null}
              {revertError !== null ? (
                <div className="mo-git-error" role="status">
                  <p className="mo-git-error-title">{ui('morrow.git.revertError.title')}</p>
                  <p className="mo-git-error-body">{revertError}</p>
                </div>
              ) : null}
              {notice !== null ? (
                <p className="mo-git-notice" role="status">
                  {notice}
                </p>
              ) : null}
              {diffError !== null ? (
                <div className="mo-git-error" role="status">
                  <p className="mo-git-error-title">{ui('morrow.git.diffError.title')}</p>
                  <p className="mo-git-error-body">{diffError}</p>
                  <button
                    type="button"
                    className="mo-git-action"
                    onClick={() => setDiffReload((n) => n + 1)}
                  >
                    {ui('morrow.git.retry')}
                  </button>
                </div>
              ) : diff === null ? (
                <p className="mo-git-loading">{ui('morrow.git.loadingDiff')}</p>
              ) : diff.text.trim() === '' ? (
                <p className="mo-git-hint">{ui('morrow.git.noTextDiff')}</p>
              ) : (
                <div className="mo-git-diff-wrap">
                  {isBinaryText(diff.text) ? (
                    <p className="mo-git-note">{ui('morrow.git.binaryNote')}</p>
                  ) : null}
                  {diff.truncated ? (
                    <p className="mo-git-note">{ui('morrow.git.truncatedNote')}</p>
                  ) : null}
                  <DiffLines text={diff.text} />
                </div>
              )}
            </>
          )}
        </section>
      </>
    );
  };

  const historyView = (): JSX.Element => (
    <div className="mo-canvas-empty">
      <p className="mo-canvas-empty-title">{ui('morrow.git.history.title')}</p>
      <p className="mo-canvas-empty-hint">{ui('morrow.git.history.hint')}</p>
      <p className="mo-canvas-empty-hint">{ui('morrow.git.history.why')}</p>
      <p className="mo-git-note">{ui('morrow.git.history.note')}</p>
    </div>
  );

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.git.title')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.git.title')}</span>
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
      {/* 两个 tab 的措辞与顺序照搬参考实现：改动在前，历史在后。 */}
      <div className="mo-git-tabs" role="tablist" aria-label={ui('morrow.git.tabsAria')}>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'changes'}
          className={'mo-git-tab' + (tab === 'changes' ? ' is-active' : '')}
          onClick={() => setTab('changes')}
        >
          {ui('morrow.git.tabs.changes')}
          {changes !== null && changes.length > 0 ? (
            <span className="mo-git-count mo-mono">{changes.length}</span>
          ) : null}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'history'}
          className={'mo-git-tab' + (tab === 'history' ? ' is-active' : '')}
          onClick={() => setTab('history')}
        >
          {ui('morrow.git.tabs.history')}
        </button>
      </div>
      <div className="mo-canvas-body mo-git-body">
        {tab === 'changes' ? changesView() : historyView()}
      </div>
    </section>
  );
}
