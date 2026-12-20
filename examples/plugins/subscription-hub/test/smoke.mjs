// 零依赖冒烟测试：用真实 stdio JSON-RPC 驱动插件，并起一个本地假 OpenAI 网关验证 probe_line。
// 运行：node test/smoke.mjs
import { spawn } from 'node:child_process';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';

const here = path.dirname(fileURLToPath(import.meta.url));
const entry = path.resolve(here, '..', 'index.js');

function startServer() {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      if (req.url === '/v1/models' && req.headers.authorization === 'Bearer test-key') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ data: [{ id: 'alpha' }, { id: 'beta' }] }));
        return;
      }
      res.writeHead(401, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ error: 'unauthorized' }));
    });
    server.listen(0, '127.0.0.1', () => resolve(server));
  });
}

function startPlugin(dataDir) {
  const child = spawn(process.execPath, [entry], {
    cwd: path.dirname(entry),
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
        if (message.error) waiter.reject(new Error(message.error.message));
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
  const notify = (method, params) => {
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n');
  };
  return { child, send, notify, stderr: () => stderr };
}

const server = await startServer();
const port = server.address().port;
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'subhub-smoke-'));
const plugin = startPlugin(dataDir);

try {
  const init = await plugin.send('initialize', {
    protocolVersion: 1,
    client: { name: 'smoke', version: '1.0.0' },
    config: {},
    mode: 'creator',
    dataDir,
    permissions: ['network', 'filesystem'],
  });
  assert.equal(init.protocolVersion, 1);
  assert.equal(init.name, 'subscription-hub');
  assert.equal(init.capabilities.tools, true);
  assert.equal(init.capabilities.prompts, true);
  assert.equal(init.capabilities.providers, true);
  assert.equal(init.capabilities.providerAuth, true);
  assert.equal(init.capabilities.providerMiddleware, true);
  plugin.notify('initialized', {});

  const noProviders = await plugin.send('providers/list', {});
  assert.deepEqual(noProviders.providers, [], 'unconfigured lines must not be contributed');

  const listed = await plugin.send('tools/list', {});
  assert.deepEqual(
    listed.tools.map((tool) => tool.name).sort(),
    [
      'account_add',
      'account_list',
      'account_remove',
      'account_select',
      'configure_line',
      'export_env',
      'get_line',
      'hub_status',
      'list_lines',
      'login_cancel',
      'login_poll',
      'login_start',
      'probe_line',
      'rotation_set',
    ],
  );

  const all = JSON.parse((await plugin.send('tools/call', { name: 'list_lines', arguments: {} })).output);
  assert.equal(all.total, 31);
  assert.equal(all.lines.length, 31);
  const categories = JSON.parse((await plugin.send('tools/call', { name: 'list_lines', arguments: { category: 'subscription' } })).output);
  assert.equal(categories.matched, 14);
  const searched = JSON.parse((await plugin.send('tools/call', { name: 'list_lines', arguments: { query: 'workbuddy' } })).output);
  assert.equal(searched.matched, 1);
  assert.equal(searched.lines[0].id, 'workbuddy-subscription');

  // configure saves baseUrl/model/apiKey, but get_line must redact the key.
  const configured = await plugin.send('tools/call', {
    name: 'configure_line',
    arguments: {
      id: 'chatgpt-api',
      enabled: true,
      baseUrl: 'http://127.0.0.1:' + port + '/v1/',
      model: 'alpha',
      apiKey: 'test-key',
      note: 'smoke',
    },
  });
  assert.equal(configured.isError, false);
  assert.equal(JSON.parse(configured.output).config.hasApiKey, true);
  assert.ok(!configured.output.includes('test-key'), 'configure output leaked apiKey');
  const got = await plugin.send('tools/call', { name: 'get_line', arguments: { id: 'chatgpt-api' } });
  assert.equal(got.isError, false);
  assert.ok(!got.output.includes('test-key'), 'get_line leaked apiKey');
  assert.equal(JSON.parse(got.output).config.baseUrl, 'http://127.0.0.1:' + port + '/v1');

  // providers/list contributes only configured (baseUrl + model) lines, never credentials.
  const contributed = await plugin.send('providers/list', {});
  assert.equal(contributed.providers.length, 1);
  assert.deepEqual(contributed.providers[0], {
    id: 'subscription-hub__chatgpt-api',
    label: 'ChatGPT API',
    api: 'openai',
    baseUrl: 'http://127.0.0.1:' + port + '/v1',
    models: [{ id: 'alpha', name: 'alpha' }],
    auth: 'plugin',
  });
  assert.ok(!JSON.stringify(contributed).includes('test-key'), 'providers/list leaked apiKey');
  assert.ok(!JSON.stringify(contributed).includes('apiKeyEnv'), 'providers/list must not carry env references');

  // The plugin now prepares per-request credentials itself; legacy configure_line
  // keys surface as the implicit `default` account.
  const preparedLegacy = await plugin.send('providers/request/prepare', {
    provider: 'subscription-hub__chatgpt-api',
    model: 'alpha',
    phase: 'chat',
  });
  assert.equal(preparedLegacy.apiKey, 'test-key');
  assert.equal(preparedLegacy.authScheme, 'bearer');
  const accountList = await plugin.send('providers/accounts/list', { provider: 'subscription-hub__chatgpt-api' });
  assert.equal(accountList.activeAccount, 'default');
  assert.equal(accountList.accounts.length, 1);
  assert.ok(!JSON.stringify(accountList).includes('test-key'), 'accounts/list leaked apiKey');

  // enabled:false opts the line out; api selects the host wire dialect.
  await plugin.send('tools/call', { name: 'configure_line', arguments: { id: 'chatgpt-api', enabled: false } });
  assert.deepEqual((await plugin.send('providers/list', {})).providers, []);
  await plugin.send('tools/call', { name: 'configure_line', arguments: { id: 'chatgpt-api', enabled: true, api: 'responses' } });
  assert.equal((await plugin.send('providers/list', {})).providers[0].api, 'responses');
  const badApi = await plugin.send('tools/call', { name: 'configure_line', arguments: { id: 'chatgpt-api', api: 'gemini' } });
  assert.equal(badApi.isError, true);
  await plugin.send('tools/call', { name: 'configure_line', arguments: { id: 'chatgpt-api', api: '' } });

  // Real HTTP probe against the local fake gateway.
  const probed = await plugin.send('tools/call', { name: 'probe_line', arguments: { id: 'chatgpt-api', timeoutMs: 3000 } });
  assert.equal(probed.isError, false, probed.output);
  const probeBody = JSON.parse(probed.output);
  assert.equal(probeBody.status, 200);
  assert.deepEqual(probeBody.models, ['alpha', 'beta']);
  assert.equal(probeBody.keySource, 'stored');

  // Bad key -> tool-level failure (isError true), not a protocol error.
  await plugin.send('tools/call', { name: 'configure_line', arguments: { id: 'chatgpt-api', apiKey: 'wrong-key' } });
  const denied = await plugin.send('tools/call', { name: 'probe_line', arguments: { id: 'chatgpt-api', timeoutMs: 3000 } });
  assert.equal(denied.isError, true);
  assert.equal(JSON.parse(denied.output).status, 401);

  // Clear the key and use an env-var reference instead.
  await plugin.send('tools/call', { name: 'configure_line', arguments: { id: 'chatgpt-api', apiKey: '' } });
  const badEnv = await plugin.send('tools/call', { name: 'configure_line', arguments: { id: 'chatgpt-api', apiKeyEnv: '1BAD' } });
  assert.equal(badEnv.isError, true);
  const noKey = await plugin.send('tools/call', { name: 'probe_line', arguments: { id: 'chatgpt-api', timeoutMs: 3000 } });
  assert.equal(noKey.isError, true);

  const exported = JSON.parse((await plugin.send('tools/call', { name: 'export_env', arguments: { id: 'chatgpt-api' } })).output);
  assert.ok(exported.powershell.includes('H_AGENT_BASE_URL='));
  assert.ok(exported.powershell.includes("--model 'alpha'"));
  assert.ok(!exported.powershell.includes('test-key'));

  const status = JSON.parse((await plugin.send('tools/call', { name: 'hub_status', arguments: {} })).output);
  assert.equal(status.totalLines, 31);
  assert.ok(status.configuredLines.includes('chatgpt-api'));
  assert.deepEqual(status.providers, ['subscription-hub__chatgpt-api']);

  const prompts = await plugin.send('prompts/list', {});
  assert.equal(prompts.prompts[0].name, 'subscription-hub');
  const prompt = await plugin.send('prompts/get', { name: 'subscription-hub' });
  assert.ok(prompt.text.includes('subscription-hub.list_lines'));

  const badTool = await plugin.send('tools/call', { name: 'nope', arguments: {} }).then(
    () => null,
    (error) => error.message,
  );
  assert.ok(badTool && badTool.includes('no tool named'), 'unknown tool must be a JSON-RPC error');

  await plugin.send('shutdown', {});
  plugin.child.stdin.end();
  console.log('subscription-hub smoke: ok (handshake, 31 lines, redaction, providers/list + auth=plugin, request/prepare, probe 200/401, export_env, prompts, shutdown)');
} finally {
  server.close();
  plugin.child.kill();
  fs.rmSync(dataDir, { recursive: true, force: true });
  if (plugin.stderr().trim() !== '') console.error(plugin.stderr().trim());
}