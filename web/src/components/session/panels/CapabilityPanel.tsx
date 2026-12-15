// The capability panel: what the last request could call, and what this process
// was configured with.
//
// 默认收起成一行摘要（工具 · N 个），点开才看清单与解释：面板是参考不是对话，
// 不该在会话底部常驻一大段文字。解释一句不删，只是折起来。
//
// Two sources, on purpose, because they answer different questions:
//
//   * `names` comes from the session's own event log (state/session/capabilities.ts) and
//     answers "what reached the model in the last request".
//   * `report` comes from `GET /api/capabilities` and answers the question the
//     log cannot: "what is installed but was not offered" — the plugin the
//     operator forgot to enable, the expert the roster marks disabled.
//
// It stayed a view when the endpoint arrived: nothing here starts, stops or
// installs anything, because no route could. The one thing it still cannot see
// is whether an MCP server actually answered, and it says so instead of showing
// a configured server as healthy.
import { useState } from 'react';
import { configuredGroups, inactiveCount, type CapabilityReport } from '../../../api/control/capabilities';
import { sectionsFor, type CapabilitySection } from '../../../state/session/capabilities';
import { t as ui } from '../../../i18n';


export interface CapabilityPanelProps {
  /** Names from the newest `llm/call` event; empty before the first request. */
  names: readonly string[];
  /** Configured set from `GET /api/capabilities`; null until it answers. */
  report?: CapabilityReport | null;
  /** Why the configured set is missing, when it is. */
  reportError?: string | null;
  /** 右栏详情页里这是当前分面，默认展开；对话底部那条旧卡片保持收起。 */
  defaultOpen?: boolean;
}

function PlatformNote({ sections }: { sections: readonly CapabilitySection[] }) {
  const platform = sections.find((section) => section.group === 'platform');
  if (platform === undefined) {
    // Not an error and not unknown: the names went out in the request, and the
    // two P3 tools simply were not among them.
    return (
      <p className="muted capability-note">
        <code>expert</code>{ui('ui.9a3eb34097')}<code>team</code>{ui('ui.d5476169b2')}</p>
    );
  }
  return (
    <p className="muted capability-note">
      <code>expert</code>{ui('ui.37764cc522')}<code>team</code>{ui('ui.076bbd7e4b')}</p>
  );
}

function Configured({ report, error }: { report: CapabilityReport | null; error: string | null }) {
  if (error !== null) {
    return (
      <p className="muted capability-note">{ui('ui.805366a673')}<code>{error}</code>{ui('ui.fe96442643')}<code>haijiawe plugin list</code>、<code>haijiawe expert list</code>{ui('ui.9a3eb34097')}{' '}
        <code>haijiawe team list</code>{ui('ui.1074b9d712')}</p>
    );
  }
  if (report === null) {
    return <p className="muted capability-note">{ui('ui.139eb33c64')}</p>;
  }
  const groups = configuredGroups(report);
  if (groups.length === 0) {
    return (
      <p className="muted capability-note">{ui('ui.467b51f61c')}</p>
    );
  }
  const off = inactiveCount(report);
  return (
    <div className="capability-configured">
      <h3 className="capability-title">{ui('ui.dc7cd22f34')}{' '}
        <span className="muted">
          {off === 0 ? ui("dyn.9e8efda4a6") : ui("dyn.73018dba12", { v1: String(off) })}
        </span>
      </h3>
      {groups.map((group) => (
        <div className="capability-section" key={group.group}>
          <h3 className="capability-title">
            {ui(group.title)} <span className="muted">{String(group.entries.length)}</span>
          </h3>
          <p className="muted capability-detail">{ui(group.detail)}</p>
          <ul className="capability-tools">
            {group.entries.map((entry) => (
              <li
                className={
                  entry.active
                    ? 'mono capability-tool'
                    : 'mono capability-tool capability-tool-off'
                }
                key={`${group.group}:${entry.name}`}
                title={entry.detail}
              >
                {entry.name}
                {entry.active ? null : <span className="capability-off">{ui('ui.cd427acfab')}</span>}
              </li>
            ))}
          </ul>
        </div>
      ))}
    </div>
  );
}

export function CapabilityPanel({ names, report = null, reportError = null, defaultOpen = false }: CapabilityPanelProps) {
  // 默认收起成一行摘要：读者扫一眼「工具 · N 个」就够了，清单与长解释点开
  // 才看。解释本身一句不删——它说的是真的，只是不该常驻在会话底部。
  //
  // open 用 React 状态受控，而不是交给 summary 的原生 toggle：jsdom 不实现
  // summary 的点击激活行为，受控写法让测试和浏览器走同一条路径；浏览器里
  // preventDefault 取消原生 toggle，状态说了算，键盘 Enter/Space 触发的
  // click 走的是同一个处理器。
  const [open, setOpen] = useState(defaultOpen);
  const sections: CapabilitySection[] = sectionsFor(names);
  const total = sections.reduce((count, section) => count + section.tools.length, 0);

  return (
    <section className="capabilities" aria-label={ui('ui.eb9d53ce7f')}>
      <details className="capability-disclosure" open={open}>
        <summary
          className="capability-summary"
          onClick={(event) => {
            event.preventDefault();
            setOpen((value) => !value);
          }}
        >{ui('ui.a72ef18d9a')}{' '}
          <span className="muted capability-summary-count">
            · {total === 0 ? ui("dyn.0347ab43a6") : ui("dyn.20265b0458", { v1: String(total) })}
          </span>
        </summary>
        {total === 0 ? (
          <p className="muted capabilities-empty">{ui('ui.cd5b518091')}<code>llm/call</code>{ui('ui.f83aaba675')}</p>
        ) : (
          <>
            <h2 className="capabilities-head">{ui('ui.df1662073a')}{String(total)}{ui('ui.f7b2a6ee68')}</h2>
            {sections.map((section) => (
              <div className="capability-section" key={section.group}>
                <h3 className="capability-title">
                  {ui(section.title)} <span className="muted">{String(section.tools.length)}</span>
                </h3>
                <p className="muted capability-detail">{ui(section.detail)}</p>
                <ul className="capability-tools">
                  {section.tools.map((tool) => (
                    <li className="mono capability-tool" key={tool.name} title={tool.group}>
                      {tool.name}
                    </li>
                  ))}
                </ul>
              </div>
            ))}
            <PlatformNote sections={sections} />
          </>
        )}
        <Configured report={report} error={reportError} />
      </details>
    </section>
  );
}