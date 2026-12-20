// Accounts + OAuth + middleware smoke test for subscription-hub.
// Zero dependencies: spawns the plugin over stdio JSON-RPC and points the
// Copilot / Kimi / Grok OAuth profiles at a local mock server.
import { spawn } from 'node:child_process';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';

const here = path.dirname(fileURLToPath(import.meta.url));
const entry = path.resolve(here, '..', 'index.js');

function jwt(payload) {
  const enc = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
  return enc({ alg: 'none', typ: 'JWT' }) + '.' + enc(payload) + '.sig';
}

function readBody(req) {
  return new Promise((resolve) => {
    let body = '';
    req.on('data', (chunk) => {
      body += chunk;
    });
    req.on('end', () => resolve(body));
  });
}

function json(res, status, body) {
  res.writeHead(status, { 'content-type': 'application/json' });
  res.end(JSON.stringify(body));
}

async function startMock() {
  const counts = { copilotPolls: 0, kimiRefresh: 0, grokRefresh: 0 };
  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const bodyText = await readBody(req);
    const form = new URLSearchParams(bodyText);
    if (url.pathname === '/github/device/code' && req.method === 'POST') {
      return json(res, 200, {
        device_code: 'dev-copilot',
        user_code: 'ABCD-1234',
        verification_uri: 'https://github.com/login/device',
        verification_uri_complete: 'https://github.com/login/device?user_code=ABCD-1234',
        expires_in: 900,
        interval: 1,
      });
    }
    if (url.pathname === '/github/oauth/access_token' && req.method === 'POST') {
      assert.equal(form.get('client_id'), 'Iv1.b507a08c87ecfe98');
      assert.equal(form.get('device_code'), 'dev-copilot');
      counts.copilotPolls += 1;
      if (counts.copilotPolls === 1) return json(res, 200, { error: 'authorization_pending' });
      return json(res, 200, { access_token: 'gho_test_copilot', token_type: 'bearer', scope: 'read:user' });
    }
    if (url.pathname === '/github/user') {
      if (req.headers.authorization === 'token gho_test_copilot') return json(res, 200, { login: 'octo' });
      return json(res, 401, { message: 'bad credentials' });
    }
    if (url.pathname === '/copilot/session') {
      if (req.headers.authorization === 'token gho_test_copilot') {
        return json(res, 200, { token: 'copilot-session-token', expires_at: Math.floor(Date.now() / 1000) + 3600 });
      }
      return json(res, 403, { message: 'refused' });
    }
    if (url.pathname === '/kimi/api/oauth/device_authorization' && req.method === 'POST') {
      assert.equal(req.headers['x-msh-platform'], 'kimi_code_cli');
      assert.equal(form.get('client_id'), '17e5f671-d194-4dfb-9706-5516cb48c098');
      return json(res, 200, {
        device_code: 'dev-kimi',
        user_code: 'KIMI-CODE',
        verification_uri: 'https://auth.kimi.com/device',
        verification_uri_complete: 'https://auth.kimi.com/device?code=KIMI-CODE',
        expires_in: 600,
        interval: 1,
      });
    }
    if (url.pathname === '/kimi/api/oauth/token' && req.method === 'POST') {
      assert.equal(req.headers['x-msh-platform'], 'kimi_code_cli');
      assert.equal(form.get('client_id'), '17e5f671-d194-4dfb-9706-5516cb48c098');
      if (form.get('grant_type') === 'refresh_token') {
        assert.equal(form.get('refresh_token'), 'kimi-refresh-1');
        counts.kimiRefresh += 1;
        return json(res, 200, {
          access_token: jwt({ user_id: 'u1', email: 'kim@example.com', nickname: 'Kim', n: counts.kimiRefresh }),
          refresh_token: 'kimi-refresh-2',
          expires_in: 3600,
          token_type: 'Bearer',
        });
      }
      assert.equal(form.get('device_code'), 'dev-kimi');
      return json(res, 200, {
        access_token: jwt({ user_id: 'u1', email: 'kim@example.com', nickname: 'Kim' }),
        refresh_token: 'kimi-refresh-1',
        expires_in: 2,
        token_type: 'Bearer',
        scope: 'kimi-code',
      });
    }
    if (url.pathname === '/grok/.well-known/openid-configuration') {
      return json(res, 200, {
        device_authorization_endpoint: 'http://127.0.0.1:' + server.address().port + '/grok/device',
        token_endpoint: 'http://127.0.0.1:' + server.address().port + '/grok/token',
      });
    }
    if (url.pathname === '/grok/device' && req.method === 'POST') {
      assert.equal(req.headers['x-grok-client-version'], '1.0.45');
      assert.equal(form.get('client_id'), 'b1a00492-073a-47ea-816f-4c329264a828');
      assert.equal(form.get('referrer'), 'grok-build');
      return json(res, 200, {
        device_code: 'dev-grok',
        user_code: 'GROK-CODE',
        verification_uri_complete: 'https://auth.x.ai/device?code=GROK-CODE',
        expires_in: 600,
        interval: 1,
      });
    }
    if (url.pathname === '/grok/token' && req.method === 'POST') {
      if (form.get('grant_type') === 'refresh_token') {
        assert.equal(form.get('refresh_token'), 'grok-refresh-1');
        counts.grokRefresh += 1;
        return json(res, 200, { access_token: 'grok-access-2', refresh_token: 'grok-refresh-2', expires_in: 3600 });
      }
      assert.equal(form.get('device_code'), 'dev-grok');
      return json(res, 200, {
        access_token: 'grok-access-1',
        refresh_token: 'grok-refresh-1',
        expires_in: 3600,
        id_token: jwt({ email: 'grok@example.com', sub: 'g1' }),
      });
    }
    json(res, 404, { error: 'not_found', path: url.pathname });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return { server, counts };
}

function startPlugin(dataDir, env) {
  const child = spawn(process.execPath, [entry], {
    cwd: path.dirname(entry),
    env: { ...process.env, ...env },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  let buffer = '';
  let stderr = '';
  let nextId = 1;
  const pending = new Map();
  child.stderr.on('data', (chunk) => {
    stderr += chunk.toString();
  });
  child.stdout.on('data', (chunk) => {
    buffer += chunk.toString();
    let newline = buffer.indexOf('\n');
    while (newline >= 0) {
      const line = buffer.slice(0, newline).trim();
      buffer = buffer.slice(newline + 1);
      newline = buffer.indexOf('\n');
      if (!line) continue;
      const message = JSON.parse(line);
      const waiter = pending.get(message.id);
      if (waiter) {
        pending.delete(message.id);
        if (message.error) waiter.reject(new Error(message.error.code + ': ' + message.error.message));
        else waiter.resolve(message.result);
      }
    }
  });
  const send = (method, params) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
  const callTool = async (name, args) => {
    const result = await send('tools/call', { name, arguments: args });
    const parsed = JSON.parse(result.output);
    return { isError: result.isError, parsed, raw: result.output };
  };
  return { child, send, callTool, stderr: () => stderr };
}

const { server, counts } = await startMock();
const port = server.address().port;
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'subhub-acc-'));
const base = 'http://127.0.0.1:' + port;
const env = {
  SUBHUB_COPILOT_DEVICE_URL: base + '/github/device/code',
  SUBHUB_COPILOT_TOKEN_URL: base + '/github/oauth/access_token',
  SUBHUB_COPILOT_USER_URL: base + '/github/user',
  SUBHUB_COPILOT_SESSION_URL: base + '/copilot/session',
  SUBHUB_KIMI_OAUTH_HOST: base + '/kimi',
  SUBHUB_KIMI_BASE_URL: base + '/kimi/v1',
  SUBHUB_GROK_ISSUER: base + '/grok',
  SUBHUB_GROK_BASE_URL: base + '/grok/v1',
};
const plugin = startPlugin(dataDir, env);

try {
  const init = await plugin.send('initialize', {
    protocolVersion: 1,
    client: { name: 'accounts-smoke', version: '1.0.0' },
    config: {},
    mode: 'creator',
    dataDir,
    permissions: ['network', 'filesystem'],
  });
  assert.equal(init.capabilities.providerAuth, true);
  assert.equal(init.capabilities.providerMiddleware, true);

  // --- API key pool + round-robin + manual override + removal ---
  const conf = await plugin.callTool('configure_line', {
    id: 'chatgpt-api',
    enabled: true,
    baseUrl: base + '/v1',
    model: 'alpha',
  });
  assert.equal(conf.isError, false, conf.raw);
  const addA = await plugin.callTool('account_add', { id: 'chatgpt-api', accountId: 'key-a', label: 'A', apiKey: 'secret-a' });
  assert.equal(addA.isError, false, addA.raw);
  assert.ok(!addA.raw.includes('secret-a'), 'account_add leaked key');
  const addB = await plugin.callTool('account_add', { id: 'chatgpt-api', accountId: 'key-b', label: 'B', apiKey: 'secret-b' });
  assert.equal(addB.isError, false, addB.raw);
  const listedA = await plugin.send('providers/accounts/list', { provider: 'subscription-hub__chatgpt-api' });
  assert.equal(listedA.accounts.length, 2);
  assert.equal(listedA.activeAccount, 'key-a');
  assert.ok(!JSON.stringify(listedA).includes('secret-a'), 'accounts/list leaked key');

  const rot = await plugin.callTool('rotation_set', { id: 'chatgpt-api', strategy: 'round-robin' });
  assert.equal(rot.isError, false, rot.raw);
  const prep1 = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__chatgpt-api', model: 'alpha', phase: 'chat' });
  const prep2 = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__chatgpt-api', model: 'alpha', phase: 'chat' });
  const prep3 = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__chatgpt-api', model: 'alpha', phase: 'chat' });
  assert.equal(prep1.apiKey, 'secret-a');
  assert.equal(prep2.apiKey, 'secret-b');
  assert.equal(prep3.apiKey, 'secret-a');
  const sel = await plugin.send('providers/accounts/select', { provider: 'subscription-hub__chatgpt-api', account: 'key-b' });
  assert.equal(sel.activeAccount, 'key-b');
  await plugin.callTool('rotation_set', { id: 'chatgpt-api', strategy: 'manual' });
  const prepManual = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__chatgpt-api', model: 'alpha', phase: 'chat' });
  assert.equal(prepManual.apiKey, 'secret-b');
  const removed = await plugin.callTool('account_remove', { id: 'chatgpt-api', accountId: 'key-a' });
  assert.equal(removed.isError, false, removed.raw);
  const prepAfterRemove = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__chatgpt-api', model: 'alpha', phase: 'chat' });
  assert.equal(prepAfterRemove.apiKey, 'secret-b');

  // --- Copilot device flow: pending -> done -> session token middleware ---
  const copilotStart = await plugin.send('providers/auth/start', { provider: 'subscription-hub__copilot' });
  assert.equal(copilotStart.state, 'pending');
  assert.equal(copilotStart.userCode, 'ABCD-1234');
  assert.ok(copilotStart.verificationUrl.includes('github.com/login/device'));
  const copilotPoll1 = await plugin.send('providers/auth/poll', { provider: 'subscription-hub__copilot', flowId: copilotStart.flowId });
  assert.equal(copilotPoll1.state, 'pending');
  const copilotPoll2 = await plugin.send('providers/auth/poll', { provider: 'subscription-hub__copilot', flowId: copilotStart.flowId });
  assert.equal(copilotPoll2.state, 'done');
  assert.equal(copilotPoll2.account, 'octo');
  const copilotAccounts = await plugin.send('providers/accounts/list', { provider: 'subscription-hub__copilot' });
  assert.equal(copilotAccounts.accounts.length, 1);
  assert.ok(!JSON.stringify(copilotAccounts).includes('gho_test_copilot'), 'accounts/list leaked GitHub token');
  const providersAfterCopilot = (await plugin.send('providers/list', {})).providers;
  const copilotSpec = providersAfterCopilot.find((item) => item.id === 'subscription-hub__copilot');
  assert.ok(copilotSpec, 'copilot provider should be contributed after login');
  assert.equal(copilotSpec.auth, 'plugin');
  assert.equal(copilotSpec.api, 'openai');
  assert.equal(copilotSpec.baseUrl, 'https://api.githubcopilot.com');
  const preparedCopilot = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__copilot', model: 'gpt-4o', phase: 'chat' });
  assert.equal(preparedCopilot.apiKey, 'copilot-session-token');
  assert.equal(preparedCopilot.authScheme, 'bearer');
  assert.equal(preparedCopilot.headers['Editor-Version'], 'copilot/1.0.88');
  assert.equal(preparedCopilot.headers['Copilot-Integration-Id'], 'copilot-developer-cli');

  // --- Kimi device flow + immediate refresh + identity headers ---
  const kimiStart = await plugin.send('providers/auth/start', { provider: 'subscription-hub__kimi-code' });
  assert.equal(kimiStart.state, 'pending');
  assert.equal(kimiStart.userCode, 'KIMI-CODE');
  const kimiDone = await plugin.send('providers/auth/poll', { provider: 'subscription-hub__kimi-code', flowId: kimiStart.flowId });
  assert.equal(kimiDone.state, 'done', JSON.stringify(kimiDone));
  assert.ok(kimiDone.account.includes('kim'));
  const kimiPrep = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__kimi-code', model: 'k3', phase: 'chat' });
  assert.ok(counts.kimiRefresh >= 1, 'short-lived Kimi token should refresh before use');
  assert.equal(kimiPrep.apiKey, jwt({ user_id: 'u1', email: 'kim@example.com', nickname: 'Kim', n: counts.kimiRefresh }));
  assert.equal(kimiPrep.baseUrl, base + '/kimi/v1');
  assert.equal(kimiPrep.headers['x-msh-platform'], 'kimi_code_cli');
  assert.equal(kimiPrep.headers['x-msh-version'], '1.0.0');
  const kimiAccounts = await plugin.send('providers/accounts/list', { provider: 'subscription-hub__kimi-code' });
  assert.ok(!JSON.stringify(kimiAccounts).includes('kimi-refresh'), 'accounts/list leaked Kimi refresh token');
  const kimiSpec = (await plugin.send('providers/list', {})).providers.find((item) => item.id === 'subscription-hub__kimi-code');
  assert.equal(kimiSpec.api, 'openai');
  assert.equal(kimiSpec.auth, 'plugin');
  assert.deepEqual(kimiSpec.models.map((m) => m.id), ['k3', 'k3-256k', 'kimi-for-coding', 'kimi-for-coding-highspeed']);

  // --- Grok device flow + refresh on expiry + headers/baseUrl ---
  const grokStart = await plugin.send('providers/auth/start', { provider: 'subscription-hub__grok' });
  assert.equal(grokStart.state, 'pending');
  assert.equal(grokStart.userCode, 'GROK-CODE');
  const grokDone = await plugin.send('providers/auth/poll', { provider: 'subscription-hub__grok', flowId: grokStart.flowId });
  assert.equal(grokDone.state, 'done', JSON.stringify(grokDone));
  const grokPrep1 = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__grok', model: 'grok-4.7', phase: 'chat' });
  assert.equal(grokPrep1.apiKey, 'grok-access-1');
  assert.equal(grokPrep1.baseUrl, base + '/grok/v1');
  assert.equal(grokPrep1.headers['x-xai-token-auth'], 'xai-grok-cli');
  assert.equal(grokPrep1.headers['x-grok-model-override'], 'grok-4.7');
  const grokSpec = (await plugin.send('providers/list', {})).providers.find((item) => item.id === 'subscription-hub__grok');
  assert.equal(grokSpec.api, 'responses');
  assert.equal(grokSpec.auth, 'plugin');
  assert.equal(grokSpec.models[0].id, 'grok-4.7');
  // Force expiry on disk to exercise refresh_token grant.
  const accountsFile = path.join(dataDir, 'accounts.json');
  const stored = JSON.parse(fs.readFileSync(accountsFile, 'utf8'));
  const grokAccount = Object.values(stored.providers.grok.accounts)[0];
  grokAccount.oauth.expiresAt = Date.now() - 1000;
  fs.writeFileSync(accountsFile, JSON.stringify(stored, null, 2));
  const grokPrep2 = await plugin.send('providers/request/prepare', { provider: 'subscription-hub__grok', model: 'grok-4.7', phase: 'chat' });
  assert.equal(counts.grokRefresh, 1);
  assert.equal(grokPrep2.apiKey, 'grok-access-2');

  // --- Device flows reject manual complete / cancel ---
  const cancelStart = await plugin.send('providers/auth/start', { provider: 'subscription-hub__copilot' });
  const completed = await plugin.send('providers/auth/complete', {
    provider: 'subscription-hub__copilot',
    flowId: cancelStart.flowId,
    code: 'not-needed',
  });
  assert.equal(completed.state, 'failed');
  assert.ok(completed.message.includes('login_poll'));
  const cancelRes = await plugin.callTool('login_cancel', { id: 'copilot', flowId: cancelStart.flowId });
  assert.equal(cancelRes.isError, false, cancelRes.raw);

  // Unknown provider / unknown flow are protocol errors, never silent successes.
  const badProvider = await plugin.send('providers/auth/start', { provider: 'subscription-hub__nope' }).then(
    () => null,
    (error) => error.message,
  );
  assert.ok(badProvider && badProvider.includes('unknown provider'));
  const badFlow = await plugin.send('providers/auth/poll', { provider: 'subscription-hub__copilot', flowId: 'missing' }).then(
    () => null,
    (error) => error.message,
  );
  assert.ok(badFlow && badFlow.includes('没有这个登录流程'));

  // Private files should not be world-readable on POSIX systems.
  if (process.platform !== 'win32') {
    assert.equal(fs.statSync(accountsFile).mode & 0o777, 0o600);
    assert.equal(fs.statSync(path.join(dataDir, 'flows.json')).mode & 0o777, 0o600);
  }

  await plugin.send('shutdown', {});
  plugin.child.stdin.end();
  console.log('subscription-hub accounts smoke: ok (API-key pool, round-robin, manual select, Copilot/Kimi/Grok device login, refresh, prepare headers, redaction)');
} finally {
  server.close();
  plugin.child.kill();
  fs.rmSync(dataDir, { recursive: true, force: true });
  if (plugin.stderr().trim() !== '') console.error(plugin.stderr().trim());
}