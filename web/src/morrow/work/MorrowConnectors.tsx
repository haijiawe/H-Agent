// Derived from youyuwangzi0001/Morrow@1cc508d (MIT). See ../LICENSE.
//
// 连接器面板（只读），搬自 Morrow 的右画布轨道。
// 数据来自 GET /api/capabilities —— 那份快照是进程启动时算好的，一个进程生命周期
// 内不会变（插件在服务器绑定端口之前就加载完了），所以这里只读一次，不轮询。
//
// 四条规矩，前三条直接来自 crates/server/src/capabilities.rs 的模块注释：
//   1. **八组永远画出来，空也画。** 缺一个键和空一个列表对界面是两件事，
//      而后者才是真的：空组的意思是「一个都没有配置」，不是「不支持」。
//      所以每一组空着的时候都说一句话，而不是留一个空 <ul>。
//   2. **active: false 的行是这张表里最有用的一行** —— 那是操作者忘了打开的那个
//      开关。它必须看起来像「装好了但没启用」，不能看起来像一条禁用的残骸。
//   3. 读失败要说出来，而不是画八张空表：那样读者会把「没读到」读成「没配置」。
//   4. 不提供任何开关。这个面板只读；能改变配置的是 h 的配置文件和重启。
import { useEffect, useState } from 'react';
import type { JSX } from 'react';
import { captureToken, HaijiaweClient } from '../../api/core/client';
import { parseReport, type CapabilityEntry } from '../../api/control/capabilities';
import { t as ui } from '../../i18n';
import './morrow-connectors.css';

/** 八组里的一组。标题、说明和空态文案都由 key 从 i18n 取。 */
interface ConnectorGroup {
  key: string;
  entries: CapabilityEntry[];
}

interface ConnectorReport {
  mode: string;
  workspace: string;
  model: string;
  groups: ConnectorGroup[];
}

/**
 * 组的顺序与措辞。
 *
 * 顺序固定，不按条目数排序：一个每分钟都在重排的表，读者没法用它对照上一次看到的。
 */
const GROUPS: ReadonlyArray<Pick<ConnectorGroup, 'key'>> = [
  { key: 'plugins' },
  { key: 'experts' },
  { key: 'teams' },
  { key: 'skills' },
  { key: 'mcp' },
  { key: 'tools' },
  { key: 'routes' },
  { key: 'events' },
];

/** 一组的三段文案：标题、一句「这组是什么」、空着时的一句人话。 */
function groupText(group: string, part: 'title' | 'detail' | 'empty'): string {
  return ui(`morrow.connectors.group.${group}.${part}`);
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : '';
}

/** 与 api/control/capabilities.ts 的 entries() 同规矩：名字为空的行不是一行。 */
function rows(value: unknown): CapabilityEntry[] {
  if (!Array.isArray(value)) return [];
  const out: CapabilityEntry[] = [];
  for (const raw of value) {
    if (typeof raw !== 'object' || raw === null) continue;
    const row = raw as { name?: unknown; detail?: unknown; active?: unknown };
    const name = text(row.name);
    if (name === '') continue;
    out.push({ name, detail: text(row.detail), active: row.active === true });
  }
  return out;
}

/** events 是字符串数组，不是 Entry：它同样是「这一组有什么」，只是没有 active 这一维。 */
function eventRows(value: unknown): CapabilityEntry[] {
  if (!Array.isArray(value)) return [];
  const out: CapabilityEntry[] = [];
  for (const raw of value) {
    const name = text(raw);
    if (name === '') continue;
    out.push({ name, detail: '', active: true });
  }
  return out;
}

/**
 * 解码一份快照。
 *
 * 五组借 api/control/capabilities.ts 的 parseReport（它已经按同样的规矩做过防御性解码），
 * 另外三组——tools / routes / events——它的类型里没有，所以在这里补。补在这里而不是
 * 改那个模块，是因为「界面读得到什么」不该由界面的数据层决定少画一组。
 */
function decode(value: unknown): ConnectorReport {
  const base = parseReport(value);
  const raw = (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;
  const byKey: Record<string, CapabilityEntry[]> = {
    plugins: base.plugins,
    experts: base.experts,
    teams: base.teams,
    skills: base.skills,
    mcp: base.mcp,
    tools: rows(raw.tools),
    routes: rows(raw.routes),
    events: eventRows(raw.events),
  };
  return {
    mode: base.mode,
    workspace: base.workspace,
    model: base.model,
    groups: GROUPS.map((group) => ({ ...group, entries: byKey[group.key] ?? [] })),
  };
}

/** 缺省数据源：和 haijiaweAdapter 一样，用页面的 token 现建一个客户端。 */
let sharedClient: HaijiaweClient | null = null;
function defaultSource(): Promise<unknown> {
  sharedClient ??= new HaijiaweClient({ token: captureToken() });
  // 不能走 capabilities()：它按 CapabilityReport 解码，只留下六组，tools /
  // routes / events 会在到达 decode 之前就被丢掉，面板于是永远显示三个 0。
  return sharedClient.capabilitySnapshot();
}

export interface MorrowConnectorsProps {
  /** 读一次快照。由外壳注入，测试直接给一个假的：面板不自己找数据源。 */
  source?: () => Promise<unknown>;
  onClose: () => void;
}

export function MorrowConnectors({ source, onClose }: MorrowConnectorsProps): JSX.Element {
  const [report, setReport] = useState<ConnectorReport | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    const read = source ?? defaultSource;
    read().then(
      (value) => {
        if (!live) return;
        setReport(decode(value));
        setError(null);
      },
      (failure: unknown) => {
        if (!live) return;
        // 失败时**不画八张空表**：空组的意思是「一个都没有配置」，而这里的事实是
        // 「没读到」。两件事在能力面板里正好相反，压成一种画面就是撒谎。
        setReport(null);
        setError(failure instanceof Error ? failure.message : ui('morrow.connectors.readFailed'));
      },
    );
    return () => {
      live = false;
    };
  }, [source]);

  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.connectors.title')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.connectors.title')}</span>
        <span className="mo-spacer" />
        <button type="button" className="mo-canvas-close" onClick={onClose} title={ui('morrow.canvas.collapseTitle')}>
          {ui('morrow.canvas.collapse')}
        </button>
      </header>
      <div className="mo-canvas-body">
        {error !== null ? (
          <div className="mo-conn-error" role="status">
            <p className="mo-conn-error-title">{ui('morrow.connectors.errorTitle')}</p>
            <p className="mo-conn-error-body">{error}</p>
            <p className="mo-conn-note">{ui('morrow.connectors.errorNote')}</p>
          </div>
        ) : report === null ? (
          <p className="mo-conn-note">{ui('morrow.connectors.loading')}</p>
        ) : (
          <>
            <p className="mo-conn-meta mo-mono">
              {report.mode === '' ? ui('morrow.connectors.modeUnknown') : report.mode}
              {report.workspace === '' ? '' : ' · ' + report.workspace}
              {report.model === '' ? '' : ' · ' + report.model}
            </p>
            {report.groups.map((group) => (
              <section key={group.key} className="mo-conn-group" aria-label={groupText(group.key, 'title')}>
                <h3 className="mo-conn-group-title">
                  {groupText(group.key, 'title')}
                  <span className="mo-conn-count mo-mono">{group.entries.length}</span>
                </h3>
                <p className="mo-conn-group-detail">{groupText(group.key, 'detail')}</p>
                {group.entries.length === 0 ? (
                  <p className="mo-conn-empty">{groupText(group.key, 'empty')}</p>
                ) : (
                  <ul className="mo-conn-list">
                    {group.entries.map((entry) => (
                      <li
                        key={group.key + '/' + entry.name}
                        className={'mo-conn-row ' + (entry.active ? 'is-active' : 'is-inactive')}
                      >
                        <span className="mo-conn-dot" aria-hidden="true" />
                        <span className="mo-conn-name mo-truncate">{entry.name}</span>
                        <span className="mo-conn-state mo-mono">
                          {entry.active ? ui('morrow.connectors.enabled') : ui('morrow.connectors.disabled')}
                        </span>
                        {entry.detail === '' ? null : (
                          <span className="mo-conn-detail mo-truncate" title={entry.detail}>
                            {entry.detail}
                          </span>
                        )}
                      </li>
                    ))}
                  </ul>
                )}
              </section>
            ))}
            <p className="mo-conn-note">{ui('morrow.connectors.note')}</p>
          </>
        )}
      </div>
    </section>
  );
}
