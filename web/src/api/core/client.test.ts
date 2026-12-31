// The client's two security-critical behaviours, and its wire headers:
//   * ?token= is read once, kept in sessionStorage (never localStorage) and
//     removed from the URL, so it cannot leak into history or a screenshot.
//   * every request carries X-H-Agent-Protocol, and the Bearer header only when
//     a token exists (the server also accepts an HttpOnly cookie).
import { describe, expect, it, vi } from 'vitest';
import {
  ApiError,
  AgentClient,
  TOKEN_STORAGE_KEY,
  captureToken,
  isTransientFailure,
  streamUrl,
} from './client';
import { HeaderVersion, IdempotencyKeyHeader, Version } from './protocol';

class MemoryStorage {
  private readonly map = new Map<string, string>();
  getItem(key: string): string | null {
    return this.map.get(key) ?? null;
  }
  setItem(key: string, value: string): void {
    this.map.set(key, value);
  }
}

function jsonResponse(body: unknown, init: { status?: number; headers?: Record<string, string> } = {}): Response {
  return new Response(JSON.stringify(body), {
    status: init.status ?? 200,
    headers: { 'Content-Type': 'application/json', ...(init.headers ?? {}) },
  });
}

describe('client events and fork', () => {
  it('adds before to the events query only when given', async () => {
    const page = { sessionId: 's', from: 1, to: 2, lastSeq: 5, events: [], nextAfter: 2 };
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse(page));
    const client = new AgentClient({ token: 'tok', fetchImpl });

    await client.events('s', 0, 3, 6);

    expect(fetchImpl.mock.calls[0]?.[0]).toBe(
      '/api/sessions/s/events?after=0&limit=3&before=6',
    );
  });

  it('fork posts an empty body for the last-turn cut and atSeq for a message cut', async () => {
    const created = {
      session: {
        id: 'child', createdAt: 1, updatedAt: 1, status: 'idle', lastSeq: 4,
        turns: 1, workspace: 'C:/w', model: 'm',
      },
      lastSeq: 4,
    };
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse(created, { status: 201 }));
    const client = new AgentClient({ token: 'tok', fetchImpl });

    await client.forkSession('s');
    expect(fetchImpl.mock.calls[0]?.[0]).toBe('/api/sessions/s/fork');
    expect(fetchImpl.mock.calls[0]?.[1]?.method).toBe('POST');
    expect(fetchImpl.mock.calls[0]?.[1]?.body).toBe('{}');

    await client.forkSession('s', 7);
    expect(fetchImpl.mock.calls[1]?.[1]?.body).toBe('{"atSeq":7}');
  });
});

describe('capability snapshot', () => {
  it('keeps the tool/route/event keys that the typed report does not declare', async () => {
    const snapshot = {
      mode: 'full-access',
      workspace: 'C:/w',
      model: 'm',
      plugins: [],
      experts: [],
      teams: [],
      bundles: [],
      skills: [],
      mcp: [],
      tools: [{ name: 'shell', detail: '', active: true }],
      routes: [{ name: 'GET /api/capabilities', detail: '', active: true }],
      events: ['turn/start'],
    };
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse(snapshot));
    const client = new AgentClient({ token: 'tok', fetchImpl });

    await expect(client.capabilitySnapshot()).resolves.toEqual(snapshot);
    // The typed reader is still allowed to drop them; the panels that need all
    // nine groups must ask for the raw snapshot instead.
    await expect(client.capabilities()).resolves.not.toHaveProperty('tools');
  });
});

describe('captureToken', () => {
  it('stores the URL token for this tab and strips it from the address bar', () => {
    const storage = new MemoryStorage();
    const replaced: string[] = [];
    const token = captureToken({
      location: { href: '', search: '?token=secret&x=1', pathname: '/', hash: '#/s/abc' },
      storage,
      replaceState: (url) => replaced.push(url),
    });
    expect(token).toBe('secret');
    expect(storage.getItem(TOKEN_STORAGE_KEY)).toBe('secret');
    expect(replaced).toEqual(['/?x=1#/s/abc']);
  });

  it('drops the query entirely when the token was the only parameter', () => {
    const replaced: string[] = [];
    captureToken({
      location: { href: '', search: '?token=secret', pathname: '/', hash: '' },
      storage: new MemoryStorage(),
      replaceState: (url) => replaced.push(url),
    });
    expect(replaced).toEqual(['/']);
  });

  it('falls back to the stored token on reload', () => {
    const storage = new MemoryStorage();
    storage.setItem(TOKEN_STORAGE_KEY, 'kept');
    const token = captureToken({
      location: { href: '', search: '', pathname: '/', hash: '' },
      storage,
      replaceState: () => undefined,
    });
    expect(token).toBe('kept');
  });

  it('returns an empty string when no token is available', () => {
    expect(
      captureToken({
        location: { href: '', search: '', pathname: '/', hash: '' },
        storage: new MemoryStorage(),
        replaceState: () => undefined,
      }),
    ).toBe('');
  });

  it('never writes to localStorage', () => {
    const localStorageSpy = vi.spyOn(Storage.prototype, 'setItem');
    try {
      captureToken({
        location: { href: '', search: '?token=abc', pathname: '/', hash: '' },
        storage: new MemoryStorage(),
        replaceState: () => undefined,
      });
      expect(localStorageSpy).not.toHaveBeenCalled();
    } finally {
      localStorageSpy.mockRestore();
    }
  });
});

describe('AgentClient', () => {
  it('sends the protocol header and the bearer token', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse({ sessions: [], nextCursor: undefined }));
    const client = new AgentClient({ token: 'tok', fetchImpl });
    await client.listSessions();
    const init = fetchImpl.mock.calls[0]?.[1] ?? {};
    const headers = init.headers as Record<string, string>;
    expect(headers[HeaderVersion]).toBe(String(Version));
    expect(headers['Authorization']).toBe('Bearer tok');
  });

  it('omits the bearer header when there is no token (cookie auth)', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse({ sessions: [] }));
    const client = new AgentClient({ token: '', fetchImpl });
    await client.listSessions();
    const init = fetchImpl.mock.calls[0]?.[1] ?? {};
    expect((init.headers as Record<string, string>)['Authorization']).toBeUndefined();
  });

  it('maps an error envelope onto ApiError', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () =>
      jsonResponse({ error: { code: 'unauthorized', message: 'bad token' } }, { status: 401 }),
    );
    const client = new AgentClient({ token: 'x', fetchImpl });
    await expect(client.getSession('s1')).rejects.toMatchObject({
      name: 'ApiError',
      code: 'unauthorized',
      message: 'bad token',
      status: 401,
    });
    await expect(client.getSession('s1')).rejects.toBeInstanceOf(ApiError);
  });

  it('sends an Idempotency-Key with a posted message', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse({ seq: 4, accepted: true, deduplicated: false }));
    const client = new AgentClient({ token: 'tok', fetchImpl });
    await client.postMessage('s1', 'hello');
    const init = fetchImpl.mock.calls[0]?.[1] ?? {};
    const headers = init.headers as Record<string, string>;
    expect(headers[IdempotencyKeyHeader]).toBeTypeOf('string');
    expect(headers[IdempotencyKeyHeader]?.length).toBeGreaterThan(8);
    expect(init.body).toBe(JSON.stringify({ text: 'hello', mode: 'prompt' }));
  });

  it('retries the last turn with a fresh key and no substituted prompt', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () =>
      jsonResponse({ seq: 6, accepted: true, deduplicated: false }),
    );
    const client = new AgentClient({ token: 'tok', fetchImpl });
    await client.retryLastTurn('s 1');
    const [url, init] = fetchImpl.mock.calls[0] ?? [];
    expect(String(url)).toContain('/api/sessions/s%201/retry');
    expect(init?.method).toBe('POST');
    const headers = init?.headers as Record<string, string>;
    expect(headers[IdempotencyKeyHeader]?.length).toBeGreaterThan(8);
    expect(init?.body).toBeUndefined();
  });

  it('reads the recovery preview for the failed turn', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () =>
      jsonResponse({
        session: 's 1',
        turnEnded: true,
        canContinue: true,
        points: [
          {
            id: 'tool:call_1',
            turn: 2,
            seq: 12,
            stage: 'tool_dispatched',
            state: 'unknown',
            summary: 'tool write_file (call_1) was emitted with no recorded result',
            canContinue: true,
            canRedo: false,
          },
        ],
      }),
    );
    const client = new AgentClient({ token: 'tok', fetchImpl });
    const preview = await client.recovery('s 1');
    expect(String(fetchImpl.mock.calls[0]?.[0])).toContain('/api/sessions/s%201/recovery');
    expect(preview?.points[0]?.id).toBe('tool:call_1');
    expect(preview?.points[0]?.canRedo).toBe(false);
  });

  it('posts a decision with and without a note', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse({ approvalId: 'a1', decision: 'allow', seq: 9 }));
    const client = new AgentClient({ token: 'tok', fetchImpl });
    await client.decide('s1', 'a1', 'allow');
    await client.decide('s1', 'a1', 'deny', '   ');
    const bodies = fetchImpl.mock.calls.map((call) => call[1]?.body);
    expect(bodies).toEqual([JSON.stringify({ decision: 'allow' }), JSON.stringify({ decision: 'deny' })]);
  });

  it('posts a hold to the same approval route without writing a decision', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse({ approvalId: 'a1', held: true }));
    const client = new AgentClient({ token: 'tok', fetchImpl });
    await expect(client.holdApproval('s 1', 'a 1')).resolves.toBe(true);
    const [url, init] = fetchImpl.mock.calls[0] ?? [];
    expect(String(url)).toContain('/api/sessions/s%201/approvals/a%201');
    expect(init?.method).toBe('POST');
    expect(init?.body).toBe(JSON.stringify({ decision: 'hold' }));

    const refused = vi.fn<typeof fetch>(async () => jsonResponse({ approvalId: 'a1', held: false }));
    const second = new AgentClient({ token: 'tok', fetchImpl: refused });
    await expect(second.holdApproval('s 1', 'a 1')).resolves.toBe(false);
  });

  it('builds the stream URL with the last applied seq', () => {
    expect(streamUrl('http://127.0.0.1:8848', 'sess 1', 42)).toBe(
      'ws://127.0.0.1:8848/api/sessions/sess%201/stream?after=42',
    );
    expect(streamUrl('https://h.local', 'a', 0)).toBe('wss://h.local/api/sessions/a/stream?after=0');
  });
});
describe('isTransientFailure', () => {
  it('treats a request that never reached the server as worth retrying', () => {
    // What the browser throws for a reset connection, an offline page, or a
    // document that was navigated away from mid-read.
    expect(isTransientFailure(new TypeError('Failed to fetch'))).toBe(true);
    expect(isTransientFailure(new Error('socket hang up'))).toBe(true);
  });

  it('retries the statuses a server uses to say "later"', () => {
    expect(isTransientFailure(new ApiError('internal', 'boom', 500))).toBe(true);
    expect(isTransientFailure(new ApiError('unavailable', 'restarting', 503))).toBe(true);
    expect(isTransientFailure(new ApiError('rate_limited', 'slow down', 429))).toBe(true);
    expect(isTransientFailure(new ApiError('timeout', 'took too long', 408))).toBe(true);
  });

  it('does not retry an answer that would come back the same', () => {
    // A bad token, a deleted session, a version the server will keep speaking:
    // retrying these only delays the sentence the reader needs.
    expect(isTransientFailure(new ApiError('unauthorized', 'bad token', 401))).toBe(false);
    expect(isTransientFailure(new ApiError('not_found', 'gone', 404))).toBe(false);
    expect(isTransientFailure(new ApiError('protocol_mismatch', 'v', 400))).toBe(false);
  });
});

describe('client route paths', () => {
  // The web tree is organized by feature, but the wire contract is not: every
  // endpoint below is flat under /api. A directory-shaped URL still compiles
  // and still gets mocked by a matching test, so pin the strings here.
  it.each([
    ['capabilities', (client: AgentClient) => client.capabilities(), '/api/capabilities'],
    ['providers', (client: AgentClient) => client.providers(), '/api/providers'],
    ['doctor', (client: AgentClient) => client.doctor(), '/api/doctor'],
    ['index', (client: AgentClient) => client.indexStats(), '/api/index'],
    ['teams', (client: AgentClient) => client.teams(), '/api/teams'],
    ['presents', (client: AgentClient) => client.presents(), '/api/presents'],
    ['schedules', (client: AgentClient) => client.schedules(), '/api/schedules'],
    ['workbenches', (client: AgentClient) => client.workbenches(), '/api/workbenches'],
    ['usage overview', (client: AgentClient) => client.usageOverview(), '/api/usage'],
  ])('reads %s from %s', async (_name, call, path) => {
    const fetchImpl = vi.fn<typeof fetch>(async () => jsonResponse({}));
    const client = new AgentClient({ token: 'tok', fetchImpl });

    await Promise.resolve(call(client)).catch(() => undefined);

    expect(fetchImpl.mock.calls[0]?.[0]).toBe(path);
  });
});

describe('desktop preview client', () => {
  it('decodes the state and asks for the frame as a no-store blob with auth', async () => {
    const state = {
      width: 1920,
      height: 1080,
      monitors: [
        { index: 0, primary: false, x: -1920, y: 0, width: 1920, height: 1080 },
        { index: 1, primary: true, x: 0, y: 0, width: 1920, height: 1080 },
      ],
      pointer: { x: 10, y: 20, action: 'click', atMs: 5 },
      drag: null,
    };
    const fetchImpl = vi.fn<typeof fetch>(async (input) => {
      if (String(input).includes('/frame')) {
        return new Response(new Uint8Array([0x42, 0x4d]), {
          status: 200,
          headers: { 'Content-Type': 'image/bmp', [HeaderVersion]: String(Version) },
        });
      }
      return jsonResponse(state, { headers: { [HeaderVersion]: String(Version) } });
    });
    const client = new AgentClient({ token: 'tok', fetchImpl });

    const decoded = await client.desktopState();
    expect(decoded.width).toBe(1920);
    expect(decoded.monitors.map((monitor) => monitor.index)).toEqual([0, 1]);
    expect(decoded.monitors[0]?.x).toBe(-1920);
    expect(decoded.pointer?.action).toBe('click');
    expect(fetchImpl.mock.calls[0]?.[0]).toBe('/api/desktop/state');

    const blob = await client.desktopFrame();
    expect(blob.size).toBe(2);
    const init = fetchImpl.mock.calls[1]?.[1];
    expect(fetchImpl.mock.calls[1]?.[0]).toBe('/api/desktop/frame');
    expect(init?.cache).toBe('no-store');
    expect((init?.headers as Record<string, string> | undefined)?.['Accept']).toBe('image/bmp');
    expect((init?.headers as Record<string, string> | undefined)?.['Authorization']).toBe(
      'Bearer tok',
    );

    await client.desktopFrame(1);
    expect(fetchImpl.mock.calls[2]?.[0]).toBe('/api/desktop/frame?monitor=1');
  });

  it('surfaces a 501 as an ApiError with the server code', async () => {
    const fetchImpl = vi.fn<typeof fetch>(async () =>
      jsonResponse(
        { error: { code: 'not_implemented', message: 'desktop preview is not available' } },
        { status: 501 },
      ),
    );
    const client = new AgentClient({ token: 'tok', fetchImpl });

    await expect(client.desktopState()).rejects.toMatchObject({
      code: 'not_implemented',
      status: 501,
    });
    await expect(client.desktopFrame()).rejects.toMatchObject({ status: 501 });
  });
});


describe('memoryExplain', () => {
  it('encodes spaces as %20 and decodes ranks, terms and reasons', async () => {
    const seen: string[] = [];
    const fetchImpl = vi.fn<typeof fetch>(async (input) => {
      seen.push(String(input));
      return jsonResponse({
        scope: 'project',
        workspace: 'E:/w',
        query: 'MSVC build',
        order: 'relevance',
        entries: [
          {
            entry: { v: 1, seq: 1, id: 'a', ts: 1, scope: 'project', workspace: 'E:/w', text: 'the build uses MSVC' },
            rank: 1,
            score: 9,
            matchedTerms: ['build', 'msvc'],
            reasons: ['current', 'scope', 'query-match', 'invented'],
          },
        ],
      });
    });
    const client = new AgentClient({ token: 'tok', fetchImpl });
    const explain = await client.memoryExplain('project', 'E:/w', 'MSVC build');
    expect(seen[0]).toContain('/api/memory/explain?');
    expect(seen[0]).toContain('query=MSVC%20build');
    expect(seen[0]).not.toContain('+build');
    expect(explain.order).toBe('relevance');
    expect(explain.entries).toHaveLength(1);
    expect(explain.entries[0]?.rank).toBe(1);
    expect(explain.entries[0]?.matchedTerms).toEqual(['build', 'msvc']);
    // Unknown reason codes are dropped instead of leaking into the panel's lookup table.
    expect(explain.entries[0]?.reasons).toEqual(['current', 'scope', 'query-match']);
  });
});
