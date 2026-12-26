// 右栏浏览器页签（h 自己的实现，不搬 DSH 的 sidebar-browser）。
//
// 载体是一个 iframe：Web 版没有 webview，iframe 是唯一能在右栏里放外部页面的
// 浏览器原语。与 DSH 的取舍一致：历史由应用记（跨源后读不到 iframe 的真实
// URL），沙箱默认开启，站点拒绝嵌入时由「在浏览器打开」兜底。
//
// 不假装知道 iframe 里的跳转：地址栏显示的是最后一次由这里提交的地址，
// 页面内部重定向不会改写它。
import { useEffect, useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import {
  browserHostOf,
  canGoBack,
  canGoForward,
  currentBrowserUrl,
  EMPTY_BROWSER_HISTORY,
  isHostOriginUrl,
  normalizeBrowserUrl,
  pushBrowserUrl,
  readBrowserUrl,
  stepBrowserHistory,
  writeBrowserUrl,
} from '../../state/workspace/browser';
import type { BrowserHistory } from '../../state/workspace/browser';
import '../../styles/panels/browser.css';
import { t as ui } from '../../i18n';


export interface BrowserPanelProps {
  sessionId: string;
}

export function BrowserPanel({ sessionId }: BrowserPanelProps): React.JSX.Element {
  // 读一次本地记忆；刷新后回到同一个页面，和停靠的开合 / 页签记忆一致。
  const initial = useMemo(() => readBrowserUrl(sessionId), [sessionId]);
  const [history, setHistory] = useState<BrowserHistory>(() =>
    initial === null ? EMPTY_BROWSER_HISTORY : pushBrowserUrl(EMPTY_BROWSER_HISTORY, initial),
  );
  const [draft, setDraft] = useState(initial ?? '');
  const [error, setError] = useState<string | null>(null);
  const [sandboxed, setSandboxed] = useState(true);
  const [reloadKey, setReloadKey] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const [blocked, setBlocked] = useState(false);

  const current = currentBrowserUrl(history);
  const back = canGoBack(history);
  const forward = canGoForward(history);
  // `allow-same-origin` is only safe while the frame cannot load the host's
  // own origin. Normalization already refuses that origin; this keeps the
  // sandbox safe even if a same-origin address reaches the panel some other way.
  const frameSandbox = useMemo(() => {
    const tokens = ['allow-scripts', 'allow-forms'];
    if (current === null || !isHostOriginUrl(current)) tokens.push('allow-same-origin');
    tokens.push('allow-popups', 'allow-popups-to-escape-sandbox');
    return tokens.join(' ');
  }, [current]);

  // 当前地址换一次就落一次盘。空历史写成空串，下一页不会继承上一页。
  useEffect(() => {
    writeBrowserUrl(sessionId, current);
    setDraft(current ?? '');
    setLoaded(false);
    setBlocked(false);
  }, [sessionId, current]);

  // An iframe gives no error for X-Frame-Options / frame-ancestors: the load
  // event simply never arrives. After a short grace period, say that out loud
  // and keep the system-browser escape hatch next to the address, rather than
  // leaving a blank rectangle that looks like a slow page.
  useEffect(() => {
    if (current === null || loaded) return;
    const timer = window.setTimeout(() => {
      setBlocked(true);
    }, 5_000);
    return () => {
      window.clearTimeout(timer);
    };
  }, [current, loaded, reloadKey]);

  function reload(): void {
    if (current === null) return;
    setLoaded(false);
    setBlocked(false);
    setReloadKey((key) => key + 1);
  }

  function open(raw: string): void {
    const normalized = normalizeBrowserUrl(raw);
    if (normalized === null) {
      setError(ui("dyn.50ff6e9d06"));
      return;
    }
    setError(null);
    if (normalized === current) {
      reload();
      return;
    }
    setHistory((prev) => pushBrowserUrl(prev, normalized));
  }

  function submit(event: FormEvent<HTMLFormElement>): void {
    event.preventDefault();
    open(draft);
  }

  function step(delta: -1 | 1): void {
    const next = stepBrowserHistory(history, delta);
    if (next === history) return;
    setHistory(next);
  }

  function openExternal(): void {
    if (current === null) return;
    window.open(current, '_blank', 'noopener,noreferrer');
  }

  return (
    <div className="browser-panel" data-testid="browser-panel" data-session-id={sessionId}>
      <div className="browser-toolbar">
        <div className="browser-nav" role="group" aria-label={ui('ui.29f6711704')}>
          <button
            type="button"
            className="browser-icon-button"
            data-testid="browser-back"
            aria-label={ui('ui.4cf4c11a1b')}
            title={ui('ui.4cf4c11a1b')}
            disabled={!back}
            onClick={() => {
              step(-1);
            }}
          >
            <span aria-hidden="true">‹</span>
          </button>
          <button
            type="button"
            className="browser-icon-button"
            data-testid="browser-forward"
            aria-label={ui('ui.320ffeefca')}
            title={ui('ui.320ffeefca')}
            disabled={!forward}
            onClick={() => {
              step(1);
            }}
          >
            <span aria-hidden="true">›</span>
          </button>
          <button
            type="button"
            className="browser-icon-button"
            data-testid="browser-reload"
            aria-label={ui('ui.5982c44c18')}
            title={ui('ui.5982c44c18')}
            disabled={current === null}
            onClick={reload}
          >
            <span aria-hidden="true">↻</span>
          </button>
        </div>

        <form className="browser-address" onSubmit={submit}>
          <input
            className="browser-input"
            data-testid="browser-address"
            aria-label={ui('ui.67d2d7970f')}
            value={draft}
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
            placeholder={ui('ui.e6ea1ae3de')}
            onChange={(event) => {
              setDraft(event.target.value);
              if (error !== null) setError(null);
            }}
            onKeyDown={(event) => {
              if (event.key === 'Escape') {
                setDraft(current ?? '');
                setError(null);
              }
            }}
          />
          <button type="submit" className="browser-go" data-testid="browser-go">{ui('ui.65fc81e161')}</button>
        </form>

        <div className="browser-actions">
          <button
            type="button"
            className="browser-text-button"
            data-testid="browser-external"
            title={ui('ui.fec76eb068')}
            disabled={current === null}
            onClick={openExternal}
          >{ui('ui.5eee313d53')}</button>
          <button
            type="button"
            className="browser-text-button browser-sandbox-toggle"
            data-testid="browser-sandbox"
            aria-pressed={sandboxed}
            title={sandboxed ? ui("dyn.2bce360d3d") : ui("dyn.b3039d82a6")}
            onClick={() => {
              setSandboxed((value) => !value);
            }}
          >
            {sandboxed ? ui("dyn.902baf126a") : ui("dyn.5424c24331")}
          </button>
        </div>
      </div>

      {error !== null && (
        <p className="browser-message browser-error" role="status">
          {error}
        </p>
      )}
      {!sandboxed && (
        <p className="browser-message browser-warning" role="status">{ui('ui.3d789fa348')}</p>
      )}
      {blocked && current !== null && (
        <div className="browser-fallback" data-testid="browser-blocked" role="status">
          <span>{ui('browser.blocked')}</span>
          <button type="button" className="browser-text-button" onClick={openExternal}>
            {ui('browser.openExternal')}
          </button>
        </div>
      )}

      {current === null ? (
        <div className="browser-empty" data-testid="browser-empty">
          <div className="browser-empty-mark" aria-hidden="true">
            ◫
          </div>
          <h3 className="browser-empty-title">{ui('ui.5434082113')}</h3>
          <p className="browser-empty-copy">{ui('ui.e8850440f2')}<code>http://</code>{ui('ui.30f4d7cfe8')}<code>https://</code>{ui('ui.96135faeea')}<code>127.0.0.1:5173</code>{ui('ui.22a631dddc')}<code>http://</code>。
          </p>
          <p className="browser-empty-note">{ui('ui.9f4686fa74')}</p>
        </div>
      ) : (
        <div className="browser-stage">
          <div className="browser-status" role="status">
            <span className="browser-host" title={current}>
              {browserHostOf(current)}
            </span>
            <span className="browser-status-sep" aria-hidden="true">
              ·
            </span>
            <span>{loaded ? ui("dyn.a058dd2512") : ui("dyn.e82601e534")}</span>
          </div>
          <div className="browser-frame-wrap">
            <iframe
              key={`${current}\u0000${reloadKey}`}
              className="browser-frame"
              data-testid="browser-frame"
              title={ui('ui.48bc52623b')}
              src={current}
              referrerPolicy="no-referrer"
              {...(sandboxed ? { sandbox: frameSandbox } : {})}
              onLoad={() => {
                setLoaded(true);
              }}
            />
          </div>
        </div>
      )}
    </div>
  );
}
