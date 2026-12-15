// The workbench routes as the browser sees them: what gets parsed, what gets
// dropped, and which headers each write carries. The two headers are the point
// of several of these tests — a create must NOT carry an Idempotency-Key (the
// route does not deduplicate, so sending one would promise something the server
// never implemented), and a switch MUST carry one (without it the server 428s).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError, HaijiaweClient } from '../core/client';
import { HeaderVersion, IdempotencyKeyHeader, Version } from '../core/protocol';
import { catalog, catalogOptions, createSession, parseInfo, setWorkbenchesClient, switchWorkbench } from './workbenches';

interface Call {
  url: string;
  method: string;
  headers: Record<string, string>;
  body: string | null;
}

function pack(slug: string, extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    slug,
    name: slug,
    description: '',
    emoji: '',
    dock: 'none',
    tabs: ['files'],
    tools: ['*'],
    deny: [],
    skills: [],
    experts: [],
    builtin: true,
    path: 'workbenches/' + slug + '/WORKBENCH.md',
    ...extra,
  };
}

/** A client whose every request answers with the same body, recording calls. */
function wired(answer: unknown, status = 200): { calls: Call[] } {
  const calls: Call[] = [];
  const fetchImpl = vi.fn(async (url: unknown, options?: RequestInit) => {
    const headers: Record<string, string> = {};
    const raw = (options?.headers ?? {}) as Record<string, string>;
    for (const key of Object.keys(raw)) headers[key.toLowerCase()] = String(raw[key]);
    calls.push({
      url: String(url),
      method: String(options?.method ?? 'GET'),
      headers,
      body: typeof options?.body === 'string' ? options.body : null,
    });
    return new Response(JSON.stringify(answer), {
      status,
      headers: { 'Content-Type': 'application/json', [HeaderVersion]: String(Version) },
    });
  });
  setWorkbenchesClient(new HaijiaweClient({ token: 't', fetchImpl: fetchImpl as unknown as typeof fetch }));
  return { calls };
}

afterEach(() => {
  setWorkbenchesClient(null);
});

describe('catalog', () => {
  it('keeps the order the server listed and every field the cards draw', async () => {
    wired({ workbenches: [pack('general'), pack('writing', { dock: 'manuscript', deny: ['shell'] })] });
    const packs = await catalog();
    expect(packs.map((entry) => entry.slug)).toEqual(['general', 'writing']);
    expect(packs[1]?.dock).toBe('manuscript');
    expect(packs[1]?.deny).toEqual(['shell']);
    expect(packs[0]?.builtin).toBe(true);
  });

  it('drops an entry nobody could select, because every route names a pack by slug', async () => {
    wired({ workbenches: [pack('general'), { name: '没有 slug' }, pack('coding')] });
    expect((await catalog()).map((entry) => entry.slug)).toEqual(['general', 'coding']);
  });

  it('reads an answer that is not a catalog as an empty list, not as a crash', async () => {
    wired({ workbenches: 'nope' });
    expect(await catalog()).toEqual([]);
  });

  it('carries the approval choices the server exposed, and treats a missing list as no choice', async () => {
    wired({
      workbenches: [pack('general')],
      approvals: ['never', 'web'],
      defaultApprove: 'web',
    });
    expect(await catalogOptions()).toEqual({
      packs: [expect.objectContaining({ slug: 'general' })],
      approvals: ['never', 'web'],
      defaultApprove: 'web',
    });

    wired({ workbenches: [pack('general')] });
    expect(await catalogOptions()).toEqual({
      packs: [expect.objectContaining({ slug: 'general' })],
      approvals: [],
      defaultApprove: '',
    });
  });
});

describe('parseInfo', () => {
  it('falls back to values a card can still draw', () => {
    const info = parseInfo({ slug: 'coding' });
    expect(info).not.toBeNull();
    expect(info?.name).toBe('coding');
    expect(info?.dock).toBe('none');
    expect(info?.tabs).toEqual([]);
    expect(info?.builtin).toBe(false);
    expect(info && 'model' in info).toBe(false);
  });

  it('keeps a model only when the pack named one', () => {
    expect(parseInfo({ slug: 'coding', model: 'm1' })?.model).toBe('m1');
    expect(parseInfo({ slug: 'coding', model: '' })?.model).toBeUndefined();
  });

  it('refuses an entry with no slug at all', () => {
    expect(parseInfo({ name: 'x' })).toBeNull();
    expect(parseInfo(null)).toBeNull();
    expect(parseInfo({ slug: '   ' })).toBeNull();
  });
});

describe('createSession', () => {
  it('posts the three members and no idempotency key', async () => {
    const { calls } = wired({ session: { id: 's1' }, lastSeq: 2 });
    const answer = await createSession({ workspace: 'D:/w', workbench: 'coding', model: 'm1' });
    expect(answer?.session.id).toBe('s1');
    expect(answer?.lastSeq).toBe(2);
    expect(calls[0]?.method).toBe('POST');
    expect(calls[0]?.url).toBe('/api/sessions');
    expect(JSON.parse(String(calls[0]?.body))).toEqual({ workspace: 'D:/w', workbench: 'coding', model: 'm1' });
    expect(calls[0]?.headers[IdempotencyKeyHeader.toLowerCase()]).toBeUndefined();
  });

  it('returns null when the answer cannot be navigated to', async () => {
    wired({ session: {}, lastSeq: 0 });
    expect(await createSession({ workspace: 'D:/w' })).toBeNull();
  });

  it('surfaces an unknown pack as an ApiError carrying the slugs on offer', async () => {
    wired(
      { error: { code: 'bad_request', message: 'unknown workbench', details: { workbench: 'nope', known: ['general', 'coding'] } } },
      400,
    );
    const failure = await createSession({ workspace: 'D:/w', workbench: 'nope' }).catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(ApiError);
    expect((failure as ApiError).status).toBe(400);
    expect((failure as ApiError).details?.known).toEqual(['general', 'coding']);
  });
});

describe('switchWorkbench', () => {
  it('carries an idempotency key and parses the recorded row', async () => {
    const { calls } = wired({ sessionId: 's1', workbench: 'writing', from: 'general', seq: 7 });
    const answer = await switchWorkbench('s1', 'writing');
    expect(answer).toEqual({ sessionId: 's1', workbench: 'writing', from: 'general', seq: 7 });
    expect(calls[0]?.url).toBe('/api/sessions/s1/workbench');
    expect(JSON.parse(String(calls[0]?.body))).toEqual({ workbench: 'writing' });
    expect(String(calls[0]?.headers[IdempotencyKeyHeader.toLowerCase()]).length).toBeGreaterThan(0);
  });

  it('omits from when the log had no pack before this one', async () => {
    wired({ sessionId: 's1', workbench: 'coding', seq: 3 });
    const answer = await switchWorkbench('s1', 'coding');
    expect(answer && 'from' in answer).toBe(false);
    expect(answer?.seq).toBe(3);
  });

  it('returns null when the answer names no pack', async () => {
    wired({ sessionId: 's1', seq: 3 });
    expect(await switchWorkbench('s1', 'coding')).toBeNull();
  });
});
