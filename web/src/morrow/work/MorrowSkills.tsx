// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 技能面板（只读），结构搬自 Morrow 的 features/skills.tsx。
// 数据来自 GET /api/capabilities 的 skills 一组 —— 那份快照是进程启动时算好的，
// 一个进程生命周期内不会变，所以这里只读一次，不轮询、不重扫。
//
// 五条规矩：
//   1. **H 一个写入动作都没有。** 参考实现有安装 / 删除 / 启用开关，这里的后端
//      三个都没有：crates/cli/src/capabilities.rs 扫描到的技能 active 恒为 true，
//      没有启用列表可以翻转。所以一个都不画 —— 点了没反应的按钮比少一个按钮贵得多。
//   2. **三态不许压成两态。** 读着、读失败、确实一个技能都没有是三件事。失败时
//      绝不画空列表：那会把「没读到」读成「没装技能」。
//   3. **技能根目录读不出来时，服务端给的是 skills 组里的一条 active:false 行**，
//      它的 detail 就是原因。那不是一条技能，要单独说成一次读失败，不能混进列表。
//   4. detail 在技能没写描述时就是目录路径。我们不能凭空知道是哪种，所以用
//      looksLikePath 猜一次，并在详情里把「说明」和「路径」分成两栏说清楚。
//   5. 参考实现有「按更新时间排序」。这份快照不带时间戳，所以那一档用扫描顺序的
//      倒序代替，并在面板上把这件事写出来，而不是假装有 mtime。
import { useEffect, useMemo, useState } from 'react';
import type { JSX } from 'react';
import { captureToken, HaijiaweClient } from '../../api/core/client';
import { parseReport, type CapabilityEntry } from '../../api/control/capabilities';
import { t as ui } from '../../i18n';
import './morrow-skills.css';

/** 过滤：全部 / 已启用 / 已禁用。三档的措辞与参考实现一致。 */
type SkillFilter = 'all' | 'enabled' | 'disabled';

/** 排序：按名称 / 按时间（这里退化成扫描顺序倒序，见文件头的规矩 5）。 */
type SkillSort = 'name' | 'updated';

const FILTER_OPTIONS: ReadonlyArray<{ value: SkillFilter; key: string }> = [
  { value: 'all', key: 'morrow.skills.filter.all' },
  { value: 'enabled', key: 'morrow.skills.filter.enabled' },
  { value: 'disabled', key: 'morrow.skills.filter.disabled' },
];

const SORT_OPTIONS: ReadonlyArray<{ value: SkillSort; key: string }> = [
  { value: 'name', key: 'morrow.skills.sort.name' },
  { value: 'updated', key: 'morrow.skills.sort.updated' },
];

/**
 * 一条 detail 长得像不像路径。
 *
 * 服务端在技能没写描述时把目录路径塞进同一个字段，所以这个判断只影响「这句话该
 * 当成描述读，还是当成路径读」。猜错的代价是排版，不是事实，因此不需要更聪明的办法。
 */
function looksLikePath(value: string): boolean {
  return /[\\/]/.test(value) || /^[A-Za-z]:/.test(value);
}

function reason(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

/** 缺省数据源：和 MorrowConnectors 一样，用页面的 token 现建一个客户端，只建一次。 */
let sharedClient: HaijiaweClient | null = null;
function defaultSource(): Promise<unknown> {
  sharedClient ??= new HaijiaweClient({ token: captureToken() });
  return sharedClient.capabilities();
}

/**
 * 解码一份快照里的技能组。
 *
 * 借 api/control/capabilities.ts 的 parseReport：它已经按「名字为空的行不是一行」做过防御性
 * 解码，再解一遍是重复实现，而重复实现迟早会和那个模块走散。
 */
function decodeSkills(value: unknown): CapabilityEntry[] {
  return parseReport(value).skills;
}

export interface MorrowSkillsProps {
  /** 读一次能力快照。由外壳注入，测试直接给一个假的：面板不自己找数据源。 */
  source?: () => Promise<unknown>;
  onClose: () => void;
}

export function MorrowSkills({ source, onClose }: MorrowSkillsProps): JSX.Element {
  /** 读到的技能组；null 表示「这一次还没读到」，它和空数组是两件事。 */
  const [entries, setEntries] = useState<CapabilityEntry[] | null>(null);
  /** 整份快照读失败的那句话。非 null 时列表一个都不画。 */
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<SkillFilter>('all');
  const [sort, setSort] = useState<SkillSort>('name');
  /** 展开的那一条。同一时刻只展开一条：右栏很窄，两条详情会把列表挤没。 */
  const [openName, setOpenName] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    const read = source ?? defaultSource;
    read().then(
      (value) => {
        if (!live) return;
        setEntries(decodeSkills(value));
        setError(null);
      },
      (failure: unknown) => {
        if (!live) return;
        // 失败时把列表清掉：错误和空列表同屏，读者会以为技能是空的。
        setEntries(null);
        setError(reason(failure));
      },
    );
    return () => {
      live = false;
    };
  }, [source]);

  // 根目录读不出来时，服务端把原因当成一条 active:false 的行塞进同一组。
  // 它不是技能，所以从列表里摘出来，单独画成一次读失败。
  const skills = useMemo(() => (entries ?? []).filter((entry) => entry.active), [entries]);
  const rootFailures = useMemo(() => (entries ?? []).filter((entry) => !entry.active), [entries]);

  const counts = useMemo(() => {
    const enabled = skills.filter((entry) => entry.active).length;
    return { total: skills.length, enabled, disabled: skills.length - enabled };
  }, [skills]);

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const filtered = skills.filter((entry) => {
      if (filter === 'enabled' && !entry.active) return false;
      if (filter === 'disabled' && entry.active) return false;
      if (needle === '') return true;
      return (entry.name + ' ' + entry.detail).toLowerCase().includes(needle);
    });
    if (sort === 'updated') {
      // 没有时间戳可用：扫描顺序是 name→path，倒过来读就是「最后扫到的在前」。
      // 这一档的语义在面板上写明了，不能让读者以为菜单坏了。
      return filtered.slice().reverse();
    }
    return filtered.slice().sort((left, right) => left.name.localeCompare(right.name, 'zh-CN'));
  }, [filter, query, skills, sort]);

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.skills.title')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.skills.title')}</span>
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
        {error !== null ? (
          <div className="mo-skill-error" role="status">
            <p className="mo-skill-error-title">{ui('morrow.skills.errorTitle')}</p>
            <p className="mo-skill-error-body">{error}</p>
            <p className="mo-skill-note">{ui('morrow.skills.errorNote')}</p>
          </div>
        ) : entries === null ? (
          <p className="mo-skill-loading">{ui('morrow.skills.loading')}</p>
        ) : (
          <>
            {rootFailures.length === 0 ? null : (
              <div className="mo-skill-root-error" role="status">
                <p className="mo-skill-error-title">{ui('morrow.skills.rootErrorTitle')}</p>
                {rootFailures.map((failure) => (
                  <p key={failure.name} className="mo-skill-error-body">
                    {failure.detail}
                  </p>
                ))}
                <p className="mo-skill-note">{ui('morrow.skills.rootErrorNote')}</p>
              </div>
            )}

            {counts.total === 0 ? (
              // 扫描失败时一条技能都没有，但那不是「没有技能」：上面那块锈色的
              // 读失败已经说过了，这里再补一句空态会把两件事说成相反的意思。
              rootFailures.length > 0 ? null : (
                <p className="mo-skill-empty">{ui('morrow.skills.empty')}</p>
              )
            ) : (
              <>
                <div className="mo-skill-toolbar">
                  <input
                    className="mo-skill-search"
                    type="search"
                    value={query}
                    onChange={(event) => setQuery(event.target.value)}
                    placeholder={ui('morrow.skills.searchPlaceholder')}
                    aria-label={ui('morrow.skills.searchAria')}
                    spellCheck={false}
                  />
                  <div className="mo-skill-filters" role="group" aria-label={ui('morrow.skills.filterAria')}>
                    {FILTER_OPTIONS.map((option) => (
                      <button
                        key={option.value}
                        type="button"
                        className={'mo-skill-filter' + (option.value === filter ? ' is-on' : '')}
                        aria-pressed={option.value === filter}
                        onClick={() => setFilter(option.value)}
                      >
                        {ui(option.key)}
                      </button>
                    ))}
                  </div>
                  <label className="mo-skill-sort">
                    <span className="mo-skill-sort-label">{ui('morrow.skills.sortLabel')}</span>
                    <select
                      className="mo-skill-sort-select"
                      value={sort}
                      onChange={(event) => setSort(event.target.value as SkillSort)}
                      aria-label={ui('morrow.skills.sortAria')}
                    >
                      {SORT_OPTIONS.map((option) => (
                        <option key={option.value} value={option.value}>
                          {ui(option.key)}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>

                <p className="mo-skill-summary mo-mono">
                  {ui('morrow.skills.summary', {
                    v1: counts.total,
                    v2: counts.enabled,
                    v3: counts.disabled,
                  })}
                </p>

                {sort === 'updated' ? (
                  <p className="mo-skill-note">{ui('morrow.skills.sortNote')}</p>
                ) : null}

                {visible.length === 0 ? (
                  // 筛完一条不剩时画的是一句话，不是一个空列表：空列表说不出
                  // 「是筛没了还是本来就没有」。
                  <p className="mo-skill-empty">
                    {skills.length === 0
                      ? ui('morrow.skills.emptyNone')
                      : ui('morrow.skills.emptyFiltered')}
                  </p>
                ) : (
                  <ul className="mo-skill-list">
                    {visible.map((entry) => {
                      const open = entry.name === openName;
                      const pathLike = looksLikePath(entry.detail);
                      return (
                        <li key={entry.name} className={'mo-skill-row' + (open ? ' is-open' : '')}>
                          <button
                            type="button"
                            className="mo-skill-head"
                            aria-expanded={open}
                            onClick={() => setOpenName(open ? null : entry.name)}
                          >
                            <span className="mo-skill-icon" aria-hidden="true">
                              <svg viewBox="0 0 16 16" width="13" height="13" focusable="false">
                                <path
                                  d="M3 2.5h4.2c.7 0 1.3.6 1.3 1.3v9.7c0-.6-.5-1.1-1.1-1.1H3zM13 2.5H8.8c-.7 0-1.3.6-1.3 1.3v9.7c0-.6.5-1.1 1.1-1.1H13z"
                                  fill="none"
                                  stroke="currentColor"
                                  strokeWidth="1.1"
                                  strokeLinejoin="round"
                                />
                              </svg>
                            </span>
                            <span className="mo-skill-name mo-truncate">{entry.name}</span>
                            <span className="mo-skill-state mo-mono">
                              {ui(entry.active ? 'morrow.skills.stateEnabled' : 'morrow.skills.stateDisabled')}
                            </span>
                            <span className="mo-skill-detail mo-truncate" title={entry.detail}>
                              {entry.detail}
                            </span>
                          </button>
                          {open ? (
                            <div className="mo-skill-more">
                              <p className="mo-skill-more-label">{ui('morrow.skills.detailLabel')}</p>
                              {entry.detail === '' ? (
                                <p className="mo-skill-more-text">{ui('morrow.skills.detailMissing')}</p>
                              ) : pathLike ? (
                                <p className="mo-skill-more-text">{ui('morrow.skills.detailPath')}</p>
                              ) : (
                                <p className="mo-skill-more-text">{entry.detail}</p>
                              )}
                              <p className="mo-skill-more-label">{ui('morrow.skills.pathLabel')}</p>
                              <p className="mo-skill-path mo-mono">
                                {pathLike ? entry.detail : ui('morrow.skills.pathMissing')}
                              </p>
                              <p className="mo-skill-more-label">{ui('morrow.skills.filesLabel')}</p>
                              <p className="mo-skill-more-text">{ui('morrow.skills.filesMissing')}</p>
                            </div>
                          ) : null}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </>
            )}
            <p className="mo-skill-note">{ui('morrow.skills.note')}</p>
          </>
        )}
      </div>
    </section>
  );
}
