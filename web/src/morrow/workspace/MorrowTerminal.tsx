// 终端面板（右栏）。这个文件**不实现终端**。
//
// H 已经有一份成熟的实现，直接用：
//   - `state/workspace/terminal.ts` 的 TerminalStore 管 socket、命令、日志、取消；
//   - `components/ide/TerminalPanel` 管画出来的工具行、五色日志、输入行，以及
//     「读者往上滚之后不再抢回尾部」的 stickRef。抄一遍必定走散，所以这里不抄。
//
// 这里只做它做不了的两件事：
//
// 1. 把会话 id 交给它。右栏手上只有视图模型，会话来自 `model.activeSessionId`；
//    没有会话时不画终端 —— 连不上的输入行比一句话贵得多。
// 2. **不传 store**。TerminalPanel 的 useStore 里 `shared === undefined` 那条分支会
//    自建一个 TerminalStore 并在卸载时 stop()，正好是「右栏打开时建、收起时停」。
//    传共享 store 时它只 start()，stop() 归 App —— 而 App 那一份属于 `#/s/<id>`
//    的全屏终端。右栏若去借同一份，两处就会抢一个 socket，而服务端一次只允许
//    一条命令在跑（`state/workspace/terminal.ts` 文件头写明了这件事）。
import type { JSX } from 'react';
import { TerminalPanel } from '../../components/ide/TerminalPanel';
import type { TerminalConnect } from '../../components/ide/TerminalPanel';
import type { MorrowShellModel } from '../shared/types';
import { t as ui } from '../../i18n';
import './morrow-terminal.css';

export interface MorrowTerminalProps {
  model: MorrowShellModel;
  onClose: () => void;
  /**
   * 只给测试注入一条假链路用；生产不传，TerminalPanel 走 defaultConnect 的 WebSocket。
   * 这和它自己的 `connect` prop 是同一条缝，因此面板里不需要任何 `if (test)`。
   */
  connect?: TerminalConnect;
}

export function MorrowTerminal({ model, onClose, connect }: MorrowTerminalProps): JSX.Element {
  const sessionId = model.activeSessionId;
  return (
    <section className="mo-canvas-track" aria-label={ui('morrow.terminal.title')}>
      <header className="mo-canvas-head">
        <span className="mo-canvas-title mo-truncate">{ui('morrow.terminal.title')}</span>
        <span className="mo-spacer" />
        <button
          type="button"
          className="mo-canvas-close"
          onClick={onClose}
          title={ui('morrow.terminal.collapseTitle')}
        >
          {ui('morrow.canvas.collapse')}
        </button>
      </header>
      <div className="mo-canvas-body mo-term-body">
        {sessionId === null ? (
          // 没有会话就画一句话，不画一个永远空着的框：那会让人以为终端坏了。
          // 「还没有会话」和「终端连不上」是两件事，这里说前者。
          <div className="mo-canvas-empty">
            <p className="mo-canvas-empty-title">{ui('morrow.terminal.emptyTitle')}</p>
            <p className="mo-canvas-empty-hint">{ui('morrow.terminal.emptyHint')}</p>
          </div>
        ) : (
          // key 绑在会话 id 上：换一条会话就该是一个新的 store，而不是把上一条的
          // 日志留在屏幕上冒充这一条的。
          <TerminalPanel key={sessionId} sessionId={sessionId} connect={connect} />
        )}
      </div>
    </section>
  );
}
