// 失败回合的收尾条：标题、三个可执行动作、解释各占一层。
//
// SessionView 与 Morrow 宿主共用这一份标记。之前宿主要显示同一条能力时
// 只能再抄一遍 JSX，于是两个界面对「继续 / 重试 / 放弃」的解释会慢慢分叉。
// 本组件只画，不读 store；状态由调用方持有。
import type { JSX } from 'react';
import type { FailedTurn } from '../../state/session/retryTurn';
import {
  guardedRecoveryPoints,
  pendingRecoveryPoints,
  type RecoveryPreview,
  type RecoveryState,
} from '../../api/control/recovery';
import { t as ui } from '../../i18n';

/** 「继续」不是重试：它发一条新指令，要求从当前状态接着做。 */
export const CONTINUE_TURN_PROMPT_KEY = '继续上一轮：从上次停止的地方接着做。先检查当前状态，不要重复已经成功的工作。';

export interface RetryTurnBannerProps {
  target: FailedTurn;
  busy: 'continue' | 'retry' | null;
  onContinue: () => void;
  onRetry: () => void;
  onAbandon: () => void;
  /**
   * What the server's recovery preview says the last turn left behind. Only
   * shown when there are unfinished points; `null`/absent leaves the banner
   * exactly as it was before the preview existed.
   */
  recovery?: RecoveryPreview | null;
  /** 宿主用它在对话列里对齐宽度；SessionView 不传。 */
  className?: string;
}

function stateLabel(state: RecoveryState): string {
  switch (state) {
    case 'in_flight':
      return ui('进行中');
    case 'unknown':
      return ui('结果未知');
    case 'allowed':
      return ui('可重试');
    case 'completed':
      return ui('已完成');
  }
}

export function RetryTurnBanner({
  target,
  busy,
  onContinue,
  onRetry,
  onAbandon,
  recovery = null,
  className,
}: RetryTurnBannerProps): JSX.Element {
  const pending = recovery === null ? [] : pendingRecoveryPoints(recovery);
  const guarded = recovery === null ? [] : guardedRecoveryPoints(recovery);
  return (
    <div className={'banner banner-warn retry-turn' + (className === undefined ? '' : ' ' + className)} role="status">
      <span className="retry-turn-mark" aria-hidden="true">!</span>
      <div className="retry-turn-main">
        <div className="retry-turn-head">
          <p className="retry-turn-title">
            {ui('第 {turn} 轮没有完成', { turn: String(target.turn) })}
          </p>
          <div className="banner-actions retry-turn-actions">
            <button
              type="button"
              className="button button-primary"
              disabled={busy !== null}
              onClick={onContinue}
            >
              {busy === 'continue' ? ui('继续中…') : ui('继续这一轮')}
            </button>
            <button
              type="button"
              className="button"
              disabled={busy !== null}
              onClick={onRetry}
            >
              {busy === 'retry' ? ui('重试中…') : ui('重试上一轮')}
            </button>
            <button
              type="button"
              className="button button-ghost"
              disabled={busy !== null}
              title={ui('只是不再提示这一轮，不改会话日志。')}
              onClick={onAbandon}
            >
              {ui('放弃这一轮')}
            </button>
          </div>
        </div>
        <p className="retry-turn-note">
          {ui('继续会从当前进度往下做；重试会重跑这一轮；放弃只收起提示，不改日志。')}
        </p>
        {pending.length > 0 && (
          <div className="retry-turn-recovery">
            <p className="retry-turn-recovery-title">
              {ui('上次停在这里，重做前先核对：')}
            </p>
            <ul className="retry-turn-recovery-list">
              {pending.map((point) => (
                <li
                  key={point.id}
                  className={
                    point.canRedo
                      ? 'retry-turn-point'
                      : 'retry-turn-point retry-turn-point-risk'
                  }
                >
                  <span className="retry-turn-point-state">{stateLabel(point.state)}</span>
                  <span className="retry-turn-point-summary">{point.summary}</span>
                </li>
              ))}
            </ul>
            {guarded.length > 0 && (
              <p className="retry-turn-recovery-warn">
                {ui('标出的动作已派发或结果未知，不能安全重做；点“重试上一轮”前先核对它们的实际结果。')}
              </p>
            )}
          </div>
        )}
      </div>
    </div>
  );
}