import { describe, expect, it } from 'vitest';
import { AgentClient } from '../core/client';
import {
  bindForge,
  connectConnectorAccount,
  createShare,
  disconnectConnectorAccount,
  getComputer,
  getConnectorAccounts,
  getConnectors,
  parseComputerReport,
  parseConnectorAccounts,
  parseConnectorReport,
  parseConnectorVerifyReport,
  parseForgeReport,
  parseImReport,
  parseShareList,
  parseShareSnapshot,
  parseVoiceStatus,
  parseWebhookReport,
  saveComputerPolicy,
  transcribeVoice,
  upsertWebhook,
  verifyConnector,
} from './periphery';

function fakeClient(payloads: unknown[], calls: Array<{ url: string; method: string; body?: string }>): AgentClient {
  let index = 0;
  const fetchImpl = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    calls.push({
      url: String(input),
      method: init?.method ?? 'GET',
      ...(typeof init?.body === 'string' ? { body: init.body } : {}),
    });
    const value = payloads[Math.min(index, payloads.length - 1)];
    index += 1;
    return new Response(JSON.stringify(value), {
      status: 200,
      headers: { 'Content-Type': 'application/json' },
    });
  };
  return new AgentClient({
    baseUrl: 'http://example.test',
    token: 't',
    fetchImpl: fetchImpl as unknown as typeof fetch,
  });
}

describe('periphery parsers', () => {
  it('degrades missing connector fields to an empty catalog', () => {
    expect(parseConnectorReport(null)).toEqual({ connectors: [], templates: [] });
    const parsed = parseConnectorReport({
      connectors: [{
        name: 'github',
        command: 'gh',
        available: true,
        defaultArgs: ['x', 1],
        pinnedVersion: '2.5.0',
        trustedHosts: ['github.com', '*.github.com'],
        skillPin: { state: 'verified' },
      }],
      templates: [{ name: 'gitlab', command: 'glab' }],
    });
    expect(parsed.connectors[0]).toMatchObject({
      name: 'github',
      command: 'gh',
      available: true,
      defaultArgs: ['x'],
      pinnedVersion: '2.5.0',
      trustedHosts: ['github.com', '*.github.com'],
      skillPin: 'verified',
    });
    expect(parsed.templates[0]).toMatchObject({ name: 'gitlab', description: '', skill: '' });
  });

  it('parses connector accounts and verify reports defensively', () => {
    expect(parseConnectorAccounts(null)).toEqual([]);
    expect(parseConnectorAccounts({
      accounts: [{
        id: 'work',
        connector: 'feishu',
        label: 'Work',
        status: 'linked',
        busy: true,
        installed: true,
        trustedHosts: ['open.feishu.cn'],
        lastExitCode: 0,
      }],
    })[0]).toMatchObject({
      id: 'work',
      connector: 'feishu',
      status: 'linked',
      busy: true,
      installed: true,
      trustedHosts: ['open.feishu.cn'],
    });
    expect(parseConnectorVerifyReport({
      ok: false,
      checks: [{ name: 'feishu', command: 'lark-cli', pinnedVersion: '1.0.0', actualVersion: '1.1.0', versionOk: false, skillPin: { state: 'mismatch' }, ok: false }],
    })).toMatchObject({
      ok: false,
      checks: [{ name: 'feishu', pinnedVersion: '1.0.0', actualVersion: '1.1.0', versionOk: false, skillPin: 'mismatch', ok: false }],
    });
  });

  it('parses webhook, IM, share, forge, computer and voice reports defensively', () => {
    const webhook = parseWebhookReport({
      sources: [{ name: 'ci', header: 'X-Hub-Signature-256', enabled: false, hasSecret: true, workspace: '/w' }],
      deliveries: [{ ts: 5, source: 'ci', status: 202, accepted: true, seq: 3, deduplicated: false }],
      configPath: '/d/webhooks.json',
    });
    expect(webhook.sources[0]).toMatchObject({ name: 'ci', enabled: false, hasSecret: true, workspace: '/w' });
    expect(webhook.deliveries[0]).toMatchObject({ status: 202, accepted: true, seq: 3 });

    const im = parseImReport({
      connectors: [{ name: 'lark', authMode: 'hmac', autoReply: true, chats: 2, hasSecret: true }],
      chats: [{ connector: 'lark', chatId: 'c1', sessionId: 's1', lastDeliveredSeq: 9 }],
    });
    expect(im.connectors[0]).toMatchObject({ name: 'lark', authMode: 'hmac', autoReply: true, chats: 2 });
    expect(im.chats[0]).toMatchObject({ chatId: 'c1', sessionId: 's1', lastDeliveredSeq: 9 });

    const shares = parseShareList({ shares: [{ id: 'sh_1', sessionId: 's1', tier: 'chat', canChat: true }] });
    expect(shares[0]).toMatchObject({ id: 'sh_1', tier: 'chat', readOnly: false, canChat: true });

    const forge = parseForgeReport({
      bindings: [{ id: 'pr_1', provider: 'gitlab', repo: 'g/r', number: 7, state: 'open', draft: true }],
    });
    expect(forge.bindings[0]).toMatchObject({ id: 'pr_1', provider: 'gitlab', repo: 'g/r', number: 7 });

    const computer = parseComputerReport({
      policy: { mode: 'allowlist', allowedApps: ['chrome.exe'], allowedWindows: [], authorizedApps: ['notepad.exe'], authorizedWindows: ['* - Notepad'], allowSystemInput: true },
      activity: [{ ts: 1, action: 'click', target: 'x', allowed: false, reason: 'denied', callId: 'c' }],
      mode: 'allowlist',
    });
    expect(computer.policy.mode).toBe('allowlist');
    expect(computer.policy.authorizedApps).toEqual(['notepad.exe']);
    expect(computer.policy.authorizedWindows).toEqual(['* - Notepad']);
    expect(computer.policy.allowSystemInput).toBe(true);
    expect(computer.activity[0]).toMatchObject({ action: 'click', allowed: false });

    expect(parseVoiceStatus({ configured: true, maxBytes: 10, accepts: ['audio/webm'] })).toMatchObject({
      configured: true,
      maxBytes: 10,
    });
  });

  it('folds a public share snapshot into message rows only', () => {
    const snapshot = parseShareSnapshot({
      tier: 'chat',
      canChat: true,
      readOnly: false,
      share: { id: 'sh', sessionId: 's1', tier: 'chat' },
      session: { session: { title: 'Demo' } },
      events: [
        { seq: 1, type: 'turn/start', payload: {} },
        { seq: 2, type: 'user/message', payload: { text: 'hello' } },
        { seq: 3, type: 'assistant/message', payload: { content: [{ text: 'hi ' }, { text: 'there' }] } },
        { seq: 4, type: 'assistant/message', payload: { text: '   ' } },
      ],
      lastSeq: 4,
    });
    expect(snapshot.sessionTitle).toBe('Demo');
    expect(snapshot.events).toEqual([
      { seq: 2, type: 'user/message', text: 'hello' },
      { seq: 3, type: 'assistant/message', text: 'hi \nthere' },
    ]);
    expect(snapshot.canChat).toBe(true);
  });
});

describe('periphery api calls', () => {
  it('uses the shared client for JSON verbs and paths', async () => {
    const calls: Array<{ url: string; method: string; body?: string }> = [];
    const responses = [
        { connectors: [], templates: [] },
        { accounts: [{ id: 'work', connector: 'feishu', status: 'linked' }] },
        { ok: true, checks: [] },
        { source: { name: 'ci' } },
        { id: 'sh', token: 'tok', sessionId: 's1', tier: 'chat' },
        { binding: { id: 'pr_1', provider: 'github', repo: 'o/r', number: 1 } },
        { policy: { mode: 'allowlist', allowedApps: ['a'], allowedWindows: [], authorizedApps: ['b'], allowSystemInput: true } },
        { text: 'spoken words' },
        { policy: { mode: 'allow-all', allowedApps: [], allowedWindows: [], authorizedApps: [], allowSystemInput: false }, activity: [], mode: 'allow-all' },
      ];
    const client = fakeClient(responses, calls);
    await getConnectors(client);
    await getConnectorAccounts(client);
    await verifyConnector('feishu', client);
    await upsertWebhook('ci', { secret: 's', enabled: true }, client);
    await createShare({ sessionId: 's1', tier: 'chat' }, client);
    await bindForge({ url: 'https://github.com/o/r/pull/1' }, client);
    await saveComputerPolicy({
      mode: 'allowlist',
      allowedApps: ['a'],
      allowedWindows: [],
      authorizedApps: ['b'],
      authorizedWindows: ['* - Notepad'],
      allowSystemInput: true,
    }, client);
    await connectConnectorAccount({ id: 'work', connector: 'feishu', label: 'Work' }, client);
    await disconnectConnectorAccount('work', client);
    await transcribeVoice('AAA=', 'audio/webm', client);
    await getComputer(client);

    expect(calls.map((call) => `${call.method} ${call.url.replace('http://example.test', '')}`)).toEqual([
      'GET /api/periphery/connectors',
      'GET /api/periphery/connectors/accounts',
      'POST /api/periphery/connectors/feishu/verify',
      'PUT /api/periphery/webhooks/sources/ci',
      'POST /api/periphery/shares',
      'POST /api/periphery/forge/bindings',
      'PUT /api/periphery/computer/policy',
      'POST /api/periphery/connectors/accounts',
      'DELETE /api/periphery/connectors/accounts/work',
      'POST /api/periphery/voice/transcribe',
      'GET /api/periphery/computer',
    ]);
    expect(JSON.parse(calls[3]?.body ?? '{}')).toMatchObject({ secret: 's', enabled: true });
    expect(JSON.parse(calls[4]?.body ?? '{}')).toMatchObject({ sessionId: 's1', tier: 'chat' });
    expect(JSON.parse(calls[6]?.body ?? '{}')).toMatchObject({ authorizedApps: ['b'], allowSystemInput: true });
  });
});