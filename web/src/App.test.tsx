// Smoke test of the whole tree: the app mounts, reads the hash route, and
// renders the sidebar, the new-session page, a session screen and the settings
// page without a runtime error. These tests simulate a host without
// matchMedia, so the transcript renders an empty window and the right dock is
// absent; the point here is wiring, not geometry (geometry lives in
// Transcript/AppFrame tests).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from './App';
import { flush, interact, mount, waitFor } from './test/render';

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

const session = {
  id: 'sess-1',
  createdAt: 1_700_000_000_000,
  updatedAt: 1_700_000_001_000,
  status: 'idle',
  lastSeq: 2,
  turns: 1,
  workspace: 'C:\\work\\repo',
  model: 'deepseek-v4',
};

function pack(slug: string, name: string, dock: string) {
  return {
    slug,
    name,
    description: name + '能力包',
    emoji: '▧',
    dock,
    tabs: dock === 'none' ? ['files', 'terminal'] : [dock],
    tools: ['*'],
    deny: [],
    skills: [],
    experts: [],
    builtin: true,
    path: 'workbenches/' + slug + '/WORKBENCH.md',
  };
}

beforeEach(() => {
  window.location.hash = '';
  // jsdom 31.3+ implements matchMedia; this suite exercises the narrow-host
  // fallback, so opt out explicitly instead of relying on the old absence.
  vi.stubGlobal('matchMedia', undefined);
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/healthz')) {
        return jsonResponse({ status: 'ok', protocol: 1, version: '0.4.0', uptimeMs: 1 });
      }
      if (url.includes('/api/workbenches')) {
        return jsonResponse({
          workbenches: [pack('general', '通用', 'none'), pack('coding', '编程', 'files'), pack('writing', '写作', 'manuscript')],
        });
      }
      if (url.includes('/api/sessions/sess-1/events')) {
        return jsonResponse({
          sessionId: 'sess-1',
          from: 0,
          to: 2,
          lastSeq: 2,
          events: [
            { v: 1, seq: 1, id: 'e1', ts: 1_700_000_000_000, session: 'sess-1', type: 'user/message', payload: { text: 'hello' } },
            { v: 1, seq: 2, id: 'e2', ts: 1_700_000_001_000, session: 'sess-1', type: 'assistant/message', payload: { text: 'hi' } },
          ],
          nextAfter: 2,
        });
      }
      if (url.includes('/api/sessions/sess-1')) return jsonResponse(session);
      return jsonResponse({ sessions: [session] });
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
  window.location.hash = '';
});

describe('App', () => {
  it('renders the sidebar and the new-session page from the API', async () => {
    const view = mount(<App baseUrl="" />);
    const rendered = () => view.container.textContent ?? '';
    await waitFor(() => rendered().includes('未命名会话') && rendered().includes('编程'));
    const text = rendered();
    // The sidebar replaced the old list screen: same rows, new column. A row
    // without a title says so in words; the log id stays in the data attribute
    // and the tooltip instead of becoming the visible headline.
    expect(text).toContain('新会话');
    expect(text).toContain('未命名会话');
    expect(view.container.querySelector('[data-session-id="sess-1"]')).not.toBeNull();
    // 分组标题现在只写项目名（最后一段）；完整路径退到 title 属性里，因为
    // 一列会话要回答的是「哪个项目」，不是「哪条盘符路径」。
    expect(text).toContain('repo');
    expect(view.container.querySelector('.nav-group-title')?.getAttribute('title')).toBe('C:\\work\\repo');
    // The cards come from GET /api/workbenches, not from a hardcoded list.
    expect(text).toContain('通用');
    expect(text).toContain('编程');
    expect(text).not.toContain('写作');
    expect(view.container.querySelector('[data-testid="frame-sidebar"]')).not.toBeNull();
    expect(view.container.querySelector('[data-testid="frame-centre"]')).not.toBeNull();
    view.unmount();
  });

  it('shows the version /healthz reported in the sidebar', async () => {
    const view = mount(<App baseUrl="" />);
    await waitFor(
      () => view.container.querySelector('.nav-version')?.textContent === 'v0.4.0',
    );
    expect(view.container.querySelector('.nav-version')?.getAttribute('title')).toBe('版本 0.4.0');
    view.unmount();
  });

  it('routes #/classic/<id> to the session screen', async () => {
    window.location.hash = '#/classic/sess-1';
    const view = mount(<App baseUrl="" />);
    const rendered = () => view.container.textContent ?? '';
    await waitFor(() => rendered().includes('hello') && rendered().includes('序号'));
    const text = rendered();
    expect(text).toContain('hello');
    expect(text).toContain('hi');
    expect(text).toContain('序号');
    // This log records no workbench, so the picker says so. Guessing general
    // here would put a pack name on a session that never ran under one.
    expect(text).toContain('未记录');
    // Without matchMedia, useWideLayout answers false: the dock is a
    // slide-over and is not mounted until the reader opens it.
    expect(view.container.querySelector('[data-testid="session-header-title"]')?.textContent).toBe('未命名会话');
    expect(view.container.querySelectorAll('[data-testid="session-right-toggle"]')).toHaveLength(1);
    expect(view.container.querySelector('.task-bar-action')).toBeNull();
    expect(view.container.querySelector('[data-testid="dock-panel"]')).toBeNull();
    view.unmount();
  });

  it('opens the dock as a slide-over when the three columns do not fit', async () => {
    window.location.hash = '#/classic/sess-1';
    const view = mount(<App baseUrl="" />);
    const rendered = () => view.container.textContent ?? '';
    await waitFor(() => rendered().includes('hello') && rendered().includes('序号'));

    const toggle = view.container.querySelector<HTMLButtonElement>(
      '[data-testid="session-right-toggle"]',
    );
    expect(toggle).not.toBeNull();
    expect(toggle?.getAttribute('aria-pressed')).toBe('false');
    interact(() => toggle?.click());

    await waitFor(() => view.container.querySelector('[data-testid="dock-panel"]') !== null);
    const right = view.container.querySelector('[data-testid="frame-right"]') as HTMLElement;
    expect(right.className).toContain('frame-right-overlay');
    expect(right.getAttribute('data-right-open')).toBe('true');
    expect(view.container.querySelector('[data-testid="frame-right-mask"]')).not.toBeNull();

    const mask = view.container.querySelector<HTMLElement>('[data-testid="frame-right-mask"]');
    interact(() => mask?.click());
    await waitFor(() => {
      const current = view.container.querySelector('[data-testid="frame-right"]') as HTMLElement;
      return current.getAttribute('data-right-open') === 'false';
    });
    view.unmount();
  });

  it('retires #/morrow to the host instead of mounting the old preview shell', async () => {
    window.location.hash = '#/morrow';
    const view = mount(<App baseUrl="" />);
    await waitFor(() => view.container.querySelector('[data-testid="host-shell"]') !== null, 10_000);
    expect(view.container.querySelector('.mo-preview-bar')).toBeNull();
    expect(view.container.querySelector('[data-testid="frame-sidebar"]')).toBeNull();
    view.unmount();
  });

  it('routes #/settings to the settings page', async () => {
    window.location.hash = '#/settings';
    const view = mount(<App baseUrl="" />);
    await waitFor(() => view.container.querySelector('[data-testid="settings-page"]') !== null);
    const page = view.container.querySelector('[data-testid="settings-page"]');
    expect(page?.parentElement?.classList.contains('morrow-root')).toBe(true);
    expect(page?.parentElement?.classList.contains('mo-settings-theme')).toBe(true);
    const text = view.container.textContent ?? '';
    expect(text).toContain('外观');
    expect(text).toContain('跟随系统');
    view.unmount();
  });

  it('opens settings over the current session and returns to that session', async () => {
    window.location.hash = '#/classic/sess-1';
    const view = mount(<App baseUrl="" />);
    const rendered = () => view.container.textContent ?? '';
    await waitFor(() => rendered().includes('hello'));

    const settingsButton = view.container.querySelector<HTMLButtonElement>('button.nav-action[title="设置"]');
    if (settingsButton === null) throw new Error('missing settings button');
    interact(() => {
      settingsButton.click();
    });
    await waitFor(() => window.location.hash === '#/settings' && view.container.querySelector('[data-testid="settings-page"]') !== null);
    // The dialog is an overlay: the session behind it is still mounted, not
    // replaced by a blank settings route.
    expect(rendered()).toContain('hello');

    interact(() => {
      const done = view.container.querySelector<HTMLButtonElement>('[data-testid="settings-done"]');
      if (done === null) throw new Error('missing done button');
      done.click();
    });
    await waitFor(() => window.location.hash === '#/classic/sess-1');
    expect(view.container.querySelector('[data-testid="settings-page"]')).toBeNull();
    expect(rendered()).toContain('hello');
    view.unmount();
  });

  it('Alt+N leaves a session for the new-session page', async () => {
    window.location.hash = '#/classic/sess-1';
    const view = mount(<App baseUrl="" />);
    await waitFor(() => (view.container.textContent ?? '').includes('hello'));
    interact(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'n', altKey: true, bubbles: true, cancelable: true }));
    });
    await waitFor(() => window.location.hash === '#/');
    // The landing page is a composer now: it is ready when the box is there.
    await waitFor(
      () => view.container.querySelector('[data-testid="settings-page"]') === null
        && view.container.querySelector('[data-testid="new-prompt"]') !== null,
    );
    view.unmount();
  });

  it('does not warn about a missing token while the cookie is authenticating', async () => {
    // No `?token=` in the address and every call succeeds: this is the normal
    // case after one visit with the printed URL left the HttpOnly cookie, and a
    // banner there would be noise on a page that is working.
    const view = mount(<App baseUrl="" />);
    const rendered = () => view.container.textContent ?? '';
    await waitFor(() => rendered().includes('未命名会话'));
    expect(rendered()).not.toContain('没有令牌');
    expect(view.container.querySelector('.banner-warn')).toBeNull();
    view.unmount();
  });

  it('warns with the printed URL only after the server actually refuses', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () =>
        jsonResponse({ error: { code: 'unauthorized', message: 'missing or invalid token' } }, 401),
      ),
    );
    const view = mount(<App baseUrl="" />);
    await waitFor(() => view.container.querySelector('.banner-warn') !== null);
    const banner = view.container.querySelector('.banner-warn');
    expect(banner?.textContent).toContain('?token=');
    expect(banner?.getAttribute('role')).toBe('status');
    view.unmount();
  });

  it('asks the server for a folder from the sidebar chip and shows what it answered', async () => {
    // Two answers in a row: a cancel must leave the chip exactly as it was, and
    // the next attempt must land. Both are the same loop the operator sees.
    const answers: Array<{ method: string; body: string; url: string }> = [];
    const baseFetch = vi.mocked(globalThis.fetch);
    let polls = 0;
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        if (url.includes('/api/workspaces/pick')) {
          answers.push({ method: init?.method ?? 'GET', body: String(init?.body ?? ''), url });
          if (url.includes('/pick/job-1')) {
            polls += 1;
            return polls === 1
              ? jsonResponse({ id: 'job-1', state: 'cancelled' })
              : jsonResponse({ id: 'job-1', state: 'done', path: 'C:\\work\\picked' });
          }
          return jsonResponse({ id: 'job-1', state: 'waiting' }, 202);
        }
        return baseFetch(input as RequestInfo, init);
      }),
    );
    const view = mount(<App baseUrl="" />);
    const chip = () => view.container.querySelector<HTMLButtonElement>('[data-testid="nav-workspace-pick"]');
    await waitFor(() => chip()?.textContent?.includes('repo') === true);

    interact(() => chip()?.click());
    await waitFor(() => polls === 1 && chip()?.disabled === false);
    // A cancel is not a failure: the chip keeps the folder it had, no error line.
    expect(chip()?.textContent).toContain('repo');
    expect(view.container.querySelector('.nav-workspace-error')).toBeNull();

    interact(() => chip()?.click());
    await waitFor(() => chip()?.textContent?.includes('picked') === true);
    expect(view.container.querySelector('.nav-workspace-error')).toBeNull();

    const posts = answers.filter((call) => call.method === 'POST');
    expect(posts.length).toBe(2);
    // The dialog opens where the operator already was, so the start travels with
    // the request instead of resetting to the platform default.
    expect(JSON.parse(posts[0]?.body ?? '{}')).toEqual({ start: 'C:\\work\\repo' });
    // Choosing a folder is also a workspace registration: it must survive a
    // reload even before the first session exists in it.
    const stored = JSON.parse(localStorage.getItem('h-agent.ui-preferences') ?? '{}');
    expect(stored.workspaceFolders).toContain('C:\\work\\picked');
    view.unmount();
  });

  it('keeps load-more usable when a poll or navigation supersedes an in-flight page', async () => {
    const deferred = <T,>() => {
      let resolve!: (value: T) => void;
      let reject!: (error: unknown) => void;
      const promise = new Promise<T>((done, fail) => {
        resolve = done;
        reject = fail;
      });
      return { promise, resolve, reject };
    };
    const row = (id: string) => ({ ...session, id });
    const page = (ids: string[], nextCursor?: string) =>
      jsonResponse({
        sessions: ids.map(row),
        ...(nextCursor === undefined ? {} : { nextCursor }),
      });
    const baseFetch = vi.mocked(globalThis.fetch);
    const oldC1 = deferred<Response>();
    const oldC2 = deferred<Response>();
    const newC1 = deferred<Response>();
    let firstPages = 0;
    let c1Calls = 0;
    let c2Calls = 0;
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        if (url.startsWith('/api/sessions?') || url.includes('/api/sessions?')) {
          const parsed = new URL(url, 'http://test.local');
          if (!parsed.pathname.endsWith('/api/sessions')) {
            return baseFetch(input as RequestInfo, init);
          }
          const cursor = parsed.searchParams.get('cursor');
          if (cursor === null) {
            firstPages += 1;
            return page(['s-base'], 'c1');
          }
          if (cursor === 'c1') {
            c1Calls += 1;
            if (c1Calls === 1) return oldC1.promise;
            if (c1Calls === 2) return page(['s-page2'], 'c2');
            return newC1.promise;
          }
          if (cursor === 'c2') {
            c2Calls += 1;
            return oldC2.promise;
          }
        }
        return baseFetch(input as RequestInfo, init);
      }),
    );

    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    try {
      const view = mount(<App baseUrl="" />);
      const more = () => view.container.querySelector<HTMLButtonElement>('.nav-more');
      await waitFor(() => more() !== null && more()?.disabled === false);
      expect(view.container.querySelector('[data-session-id="s-base"]')).not.toBeNull();

      // First generation: a slow second page starts, then the 20 s poll
      // refreshes the first page before that request answers.
      interact(() => more()?.click());
      await waitFor(() => c1Calls === 1 && more()?.disabled === true);
      interact(() => {
        vi.advanceTimersByTime(20_000);
      });
      await waitFor(() => firstPages >= 2 && more()?.disabled === false);

      // Its late success must neither append stale rows nor leave the button busy.
      interact(() => oldC1.resolve(page(['s-old'], 'c2')));
      await flush();
      expect(view.container.querySelector('[data-session-id="s-old"]')).toBeNull();
      expect(more()?.disabled).toBe(false);

      // The new generation can page normally.
      interact(() => more()?.click());
      await waitFor(
        () =>
          c1Calls === 2 &&
          view.container.querySelector('[data-session-id="s-page2"]') !== null &&
          more()?.disabled === false,
      );

      // Second generation: another page is in flight, then navigation refreshes
      // the list and a new page starts before the older one fails.
      interact(() => more()?.click());
      await waitFor(() => c2Calls === 1 && more()?.disabled === true);
      const pagesBeforeNavigation = firstPages;
      window.location.hash = '#/classic/sess-1';
      interact(() => window.dispatchEvent(new HashChangeEvent('hashchange')));
      await waitFor(
        () => firstPages > pagesBeforeNavigation && more()?.disabled === false,
      );

      interact(() => more()?.click());
      await waitFor(() => c1Calls === 3 && more()?.disabled === true);
      interact(() => oldC2.reject(new Error('old page failed')));
      await flush();
      // The old failure cannot clear the new request's loading flag or paint
      // its error into the refreshed list.
      expect(more()?.disabled).toBe(true);
      expect(view.container.textContent).not.toContain('old page failed');

      interact(() => newC1.resolve(page(['s-new'])));
      await waitFor(() => view.container.querySelector('[data-session-id="s-new"]') !== null);
      expect(more()).toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });
});
