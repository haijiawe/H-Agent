'use strict';

// Accounts, OAuth device flows and per-request credential preparation for
// subscription-hub. Everything here lives in the plugin folder and its private
// data directory; the H-Agent host only sees the generic plugin protocol
// (`providers/auth/*`, `providers/accounts/*`, `providers/request/prepare`).

const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const PLUGIN_VERSION = '1.1.0';
const REQUEST_TIMEOUT_MS = 15_000;
const FLOW_TTL_FALLBACK_MS = 600_000;

function safeString(value) {
  if (typeof value !== 'string') return '';
  return Array.from(value)
    .filter((ch) => {
      const code = ch.codePointAt(0);
      return code >= 0x20 && code !== 0x7f;
    })
    .join('')
    .trim();
}

function headerValue(value, max = 512) {
  return safeString(String(value == null ? '' : value)).slice(0, max);
}

function envUrl(name, fallback) {
  const raw = typeof process.env[name] === 'string' ? process.env[name].trim() : '';
  if (!raw) return fallback;
  try {
    const parsed = new URL(raw);
    if (parsed.protocol === 'https:' || parsed.protocol === 'http:') return raw.replace(/\/+$/, '');
  } catch {
    // Ignore malformed test overrides and keep the public endpoint.
  }
  return fallback;
}

function envHost(name, fallback) {
  return envUrl(name, fallback).replace(/\/+$/, '');
}

function decodeJwt(token) {
  if (typeof token !== 'string') return null;
  const parts = token.split('.');
  if (parts.length !== 3) return null;
  try {
    const parsed = JSON.parse(Buffer.from(parts[1], 'base64url').toString('utf8'));
    return parsed && typeof parsed === 'object' ? parsed : null;
  } catch {
    return null;
  }
}

function claimString(value) {
  return typeof value === 'string' && value.trim() !== '' ? value.trim() : '';
}

function deviceModelText() {
  const arch = os.arch();
  const release = os.release();
  if (process.platform === 'win32') {
    const build = Number(release.split('.')[2] || 0);
    return (build >= 22000 ? 'Windows 11 ' : 'Windows 10 ') + arch;
  }
  if (process.platform === 'darwin') return 'macOS ' + release + ' ' + arch;
  return process.platform + ' ' + release + ' ' + arch;
}

function sanitizeId(raw, fallback) {
  const cleaned = String(raw || '')
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .replace(/^-+/, '')
    .slice(0, 48);
  return cleaned || fallback;
}

function sanitizeAccountId(raw) {
  if (typeof raw !== 'string') return '';
  const id = raw.trim();
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(id)) return '';
  return id;
}

const PROFILES = {
  copilot: {
    provider: 'copilot',
    label: 'GitHub Copilot',
    api: 'openai',
    baseUrl: () => envUrl('SUBHUB_COPILOT_BASE_URL', 'https://api.githubcopilot.com'),
    models: ['gpt-4o', 'gpt-4.1', 'claude-sonnet-4.5', 'o3-mini'],
    clientId: 'Iv1.b507a08c87ecfe98',
    deviceUrl: () => envUrl('SUBHUB_COPILOT_DEVICE_URL', 'https://github.com/login/device/code'),
    tokenUrl: () => envUrl('SUBHUB_COPILOT_TOKEN_URL', 'https://github.com/login/oauth/access_token'),
    userUrl: () => envUrl('SUBHUB_COPILOT_USER_URL', 'https://api.github.com/user'),
    sessionUrl: () => envUrl('SUBHUB_COPILOT_SESSION_URL', 'https://api.github.com/copilot_internal/v2/token'),
  },
  'kimi-code': {
    provider: 'kimi-code',
    label: 'Kimi Code',
    api: 'openai',
    baseUrl: () => envUrl('SUBHUB_KIMI_BASE_URL', 'https://api.kimi.com/coding/v1'),
    models: ['k3', 'k3-256k', 'kimi-for-coding', 'kimi-for-coding-highspeed'],
    clientId: '17e5f671-d194-4dfb-9706-5516cb48c098',
    oauthHost: () => envHost('SUBHUB_KIMI_OAUTH_HOST', 'https://auth.kimi.com'),
  },
  grok: {
    provider: 'grok',
    label: 'Grok',
    api: 'responses',
    baseUrl: () => envUrl('SUBHUB_GROK_BASE_URL', 'https://cli-chat-proxy.grok.com/v1'),
    models: ['grok-4.7', 'grok-4.6', 'grok-4.5'],
    issuer: () => envUrl('SUBHUB_GROK_ISSUER', 'https://auth.x.ai'),
    clientId: 'b1a00492-073a-47ea-816f-4c329264a828',
    referrer: 'grok-build',
    scopes: [
      'openid',
      'profile',
      'email',
      'offline_access',
      'grok-cli:access',
      'api:access',
      'conversations:read',
      'conversations:write',
      'workspaces:read',
      'workspaces:write',
    ],
  },
};

function profileById(id) {
  return Object.prototype.hasOwnProperty.call(PROFILES, id) ? PROFILES[id] : null;
}

function controlledError(message, extra) {
  const error = new Error(message);
  error.isControlled = true;
  if (extra && typeof extra === 'object') Object.assign(error, extra);
  return error;
}

async function fetchJson(url, options = {}, timeoutMs = REQUEST_TIMEOUT_MS) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(url, { ...options, signal: controller.signal });
    const text = await response.text();
    let body = null;
    try {
      body = text ? JSON.parse(text) : null;
    } catch {
      // Some OAuth servers answer form-encoded; parse only the permissive
      // token/error keys we consume, never arbitrary HTML.
      if (text && text.includes('=') && !text.trim().startsWith('<')) {
        const params = new URLSearchParams(text);
        body = {};
        for (const [key, value] of params.entries()) body[key] = value;
      }
    }
    return { status: response.status, ok: response.ok, body, text };
  } finally {
    clearTimeout(timer);
  }
}

function oauthErrorText(body, text) {
  if (body && typeof body === 'object') {
    const nested = body.error && typeof body.error === 'object' ? body.error : null;
    if (nested) return claimString(nested.message) || claimString(nested.error_description) || claimString(nested.code);
    const error = claimString(body.error);
    const description = claimString(body.error_description) || claimString(body.error_message);
    if (error) return description ? error + ': ' + description : error;
    if (description) return description;
  }
  return '';
}

function oauthErrorCode(body) {
  if (!body || typeof body !== 'object') return '';
  if (body.error && typeof body.error === 'object') {
    return claimString(body.error.code) || claimString(body.error.error);
  }
  return claimString(body.error);
}

function formBody(values) {
  return new URLSearchParams(values).toString();
}

function safeBaseUrl(raw, fallback) {
  if (typeof raw !== 'string') return fallback;
  const trimmed = raw.trim().replace(/\/+$/, '');
  if (
    trimmed &&
    !/\s/.test(trimmed) &&
    (trimmed.startsWith('https://') || trimmed.startsWith('http://127.0.0.1') || trimmed.startsWith('http://localhost'))
  ) {
    return trimmed;
  }
  return fallback;
}

function createEngine(deps) {
  const getDataDir = deps.getDataDir;
  const getLineConfig = deps.getLineConfig;
  const clearLegacyCredentials = deps.clearLegacyCredentials || (() => {});

  function rootDir() {
    return getDataDir() || process.env.H_AGENT_PLUGIN_DATA || path.join(os.tmpdir(), 'h-agent-subscription-hub');
  }

  function accountsFile() {
    return path.join(rootDir(), 'accounts.json');
  }

  function flowsFile() {
    return path.join(rootDir(), 'flows.json');
  }

  function deviceIdFile() {
    return path.join(rootDir(), 'kimi-device-id');
  }

  function fileMode() {
    return 0o600;
  }

  function atomicWrite(file, content) {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const temp = file + '.tmp-' + process.pid + '-' + crypto.randomBytes(4).toString('hex');
    fs.writeFileSync(temp, content, { encoding: 'utf8', mode: fileMode() });
    fs.renameSync(temp, file);
    try {
      fs.chmodSync(file, fileMode());
    } catch {
      // Best effort on filesystems without POSIX modes.
    }
  }

  function readJsonFile(file, fallback) {
    try {
      const raw = fs.readFileSync(file, 'utf8');
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === 'object') return parsed;
    } catch (error) {
      if (error && error.code !== 'ENOENT') {
        process.stderr.write('subscription-hub: ignoring unreadable ' + path.basename(file) + ': ' + error.message + '\n');
      }
    }
    return fallback;
  }

  function loadState() {
    const state = readJsonFile(accountsFile(), { version: 1, providers: {} });
    if (!state.providers || typeof state.providers !== 'object') state.providers = {};
    state.version = 1;
    return state;
  }

  function saveState(state) {
    atomicWrite(accountsFile(), JSON.stringify(state, null, 2) + '\n');
  }

  function slotOf(state, providerId, create) {
    let slot = state.providers[providerId];
    if (!slot || typeof slot !== 'object') {
      if (!create) return null;
      slot = { accounts: {}, order: [], activeAccount: '', rotationStrategy: 'manual', rotationCursor: 0 };
      state.providers[providerId] = slot;
    }
    if (!slot.accounts || typeof slot.accounts !== 'object') slot.accounts = {};
    if (!Array.isArray(slot.order)) slot.order = Object.keys(slot.accounts);
    slot.order = slot.order.filter((id) => Object.prototype.hasOwnProperty.call(slot.accounts, id));
    for (const id of Object.keys(slot.accounts)) {
      if (!slot.order.includes(id)) slot.order.push(id);
    }
    if (!slot.rotationStrategy) slot.rotationStrategy = 'manual';
    if (typeof slot.rotationCursor !== 'number' || !Number.isFinite(slot.rotationCursor)) slot.rotationCursor = 0;
    if (slot.activeAccount && !Object.prototype.hasOwnProperty.call(slot.accounts, slot.activeAccount)) {
      slot.activeAccount = '';
    }
    if (!slot.activeAccount && slot.order.length > 0) slot.activeAccount = slot.order[0];
    return slot;
  }

  function legacyAccount(providerId) {
    const config = getLineConfig(providerId) || {};
    const hasKey = typeof config.apiKey === 'string' && config.apiKey !== '';
    const hasEnv = typeof config.apiKeyEnv === 'string' && config.apiKeyEnv !== '';
    if (!hasKey && !hasEnv) return null;
    return {
      id: 'default',
      label: '默认账号',
      kind: 'api-key',
      apiKey: hasKey ? config.apiKey : '',
      apiKeyEnv: hasEnv ? config.apiKeyEnv : '',
      legacy: true,
    };
  }

  function effectiveAccounts(providerId, state) {
    const slot = slotOf(state, providerId, false);
    const explicit = slot && slot.order.length > 0 ? slot.order.map((id) => slot.accounts[id]) : [];
    if (explicit.length > 0) {
      return {
        explicit: true,
        accounts: explicit,
        activeAccount: slot.activeAccount || explicit[0].id,
        rotationStrategy: slot.rotationStrategy || 'manual',
      };
    }
    const legacy = legacyAccount(providerId);
    return {
      explicit: false,
      accounts: legacy ? [legacy] : [],
      activeAccount: legacy ? legacy.id : '',
      rotationStrategy: 'manual',
    };
  }

  function listAccounts(providerId) {
    if (!profileById(providerId)) {
      // API-key-only lines are also valid pools (multiple keys).
    }
    const state = loadState();
    const view = effectiveAccounts(providerId, state);
    return {
      accounts: view.accounts.map((account) => ({
        id: account.id,
        label: safeString(account.label) || account.id,
        active: account.id === view.activeAccount,
        note: describeAccount(account),
      })),
      activeAccount: view.activeAccount,
      rotationStrategy: view.rotationStrategy,
      message: view.accounts.length === 0 ? '还没有账号' : '',
    };
  }

  function describeAccount(account) {
    if (account.kind === 'api-key') {
      if (account.apiKeyEnv) return 'API Key（环境变量 ' + account.apiKeyEnv + '）';
      return account.apiKey ? 'API Key' : 'API Key（未提供）';
    }
    const oauth = account.oauth || {};
    const label = claimString(oauth.email) || claimString(oauth.nickname) || claimString(oauth.login) || claimString(oauth.accountLabel);
    const kind = claimString(oauth.kind) || 'oauth';
    const expiry = typeof oauth.expiresAt === 'number' && oauth.expiresAt > 0
      ? '，到期 ' + new Date(oauth.expiresAt).toISOString().slice(0, 16).replace('T', ' ')
      : '';
    return kind + (label ? ' · ' + label : '') + expiry;
  }

  function accountSummary(providerId) {
    const view = listAccounts(providerId);
    const types = new Set();
    const state = loadState();
    const effective = effectiveAccounts(providerId, state);
    for (const account of effective.accounts) types.add(account.kind || 'api-key');
    return {
      count: view.accounts.length,
      activeAccount: view.activeAccount,
      rotationStrategy: view.rotationStrategy,
      kinds: Array.from(types),
    };
  }

  function promoteLegacy(providerId, state) {
    const slot = slotOf(state, providerId, true);
    if (slot.order.length > 0) return slot;
    const legacy = legacyAccount(providerId);
    if (legacy) {
      const { legacy: _ignored, ...stored } = legacy;
      slot.accounts[legacy.id] = { ...stored, createdAt: new Date().toISOString(), updatedAt: new Date().toISOString() };
      slot.order.push(legacy.id);
      slot.activeAccount = legacy.id;
    }
    return slot;
  }

  function uniqueAccountId(slot, base, prefix) {
    const seed = sanitizeId(base, prefix);
    if (!slot.accounts[seed]) return seed;
    for (let index = 2; index < 10_000; index += 1) {
      const candidate = seed + '-' + index;
      if (!slot.accounts[candidate]) return candidate;
    }
    return seed + '-' + crypto.randomBytes(3).toString('hex');
  }

  function addApiKeyAccount(providerId, options = {}) {
    const apiKey = typeof options.apiKey === 'string' ? options.apiKey.trim() : '';
    const apiKeyEnv = typeof options.apiKeyEnv === 'string' ? options.apiKeyEnv.trim() : '';
    if (apiKey.length > 32_768) throw controlledError('apiKey 长度不能超过 32768。');
    if (apiKeyEnv && !/^[A-Za-z_][A-Za-z0-9_]*$/.test(apiKeyEnv)) {
      throw controlledError('apiKeyEnv 必须是合法的环境变量名。');
    }
    if (!apiKey && !apiKeyEnv) throw controlledError('account_add 需要 apiKey 或 apiKeyEnv（工具不会回显已保存的 key）。');
    const requested = options.id === undefined ? '' : sanitizeAccountId(options.id);
    if (options.id !== undefined && !requested) {
      throw controlledError('账号 id 只能包含字母、数字、点、下划线和连字符，且以字母或数字开头。');
    }
    const state = loadState();
    const slot = promoteLegacy(providerId, state);
    const id = requested || uniqueAccountId(slot, 'key', 'key');
    if (slot.accounts[id]) throw controlledError('账号 ' + id + ' 已存在。');
    const now = new Date().toISOString();
    const label = safeString(options.label) || (apiKeyEnv ? 'API Key (' + apiKeyEnv + ')' : 'API Key ' + (slot.order.length + 1));
    slot.accounts[id] = {
      id,
      label: label.slice(0, 200),
      kind: 'api-key',
      apiKey,
      apiKeyEnv,
      createdAt: now,
      updatedAt: now,
    };
    slot.order.push(id);
    if (!slot.activeAccount) slot.activeAccount = id;
    saveState(state);
    return { id, label: slot.accounts[id].label, active: slot.activeAccount === id };
  }

  function syncLegacyKey(providerId, apiKey, apiKeyEnv) {
    const state = loadState();
    const slot = slotOf(state, providerId, false);
    if (!slot || slot.order.length === 0) return;
    const account = slot.accounts.default;
    if (!account || account.kind !== 'api-key') return;
    if (typeof apiKey === 'string') account.apiKey = apiKey;
    if (typeof apiKeyEnv === 'string') account.apiKeyEnv = apiKeyEnv;
    account.updatedAt = new Date().toISOString();
    saveState(state);
  }

  function removeAccount(providerId, accountId) {
    const id = sanitizeAccountId(accountId);
    if (!id) throw controlledError('账号 id 不合法。');
    const state = loadState();
    const slot = slotOf(state, providerId, false);
    if (!slot || slot.order.length === 0) {
      const legacy = legacyAccount(providerId);
      if (!legacy || legacy.id !== id) throw controlledError('没有账号 ' + id + '。');
      clearLegacyCredentials(providerId);
      return { removed: id, activeAccount: '' };
    }
    if (!slot.accounts[id]) throw controlledError('没有账号 ' + id + '。');
    delete slot.accounts[id];
    slot.order = slot.order.filter((item) => item !== id);
    if (slot.activeAccount === id) slot.activeAccount = slot.order[0] || '';
    if (slot.rotationCursor >= slot.order.length) slot.rotationCursor = 0;
    saveState(state);
    return { removed: id, activeAccount: slot.activeAccount || '' };
  }

  function selectAccount(providerId, accountId) {
    const id = sanitizeAccountId(accountId);
    if (!id) throw controlledError('账号 id 不合法。');
    const state = loadState();
    const slot = promoteLegacy(providerId, state);
    if (!slot.accounts[id]) throw controlledError('没有账号 ' + id + '。');
    slot.activeAccount = id;
    saveState(state);
    return { activeAccount: id };
  }

  function setRotation(providerId, strategy) {
    const allowed = ['manual', 'round-robin'];
    if (!allowed.includes(strategy)) throw controlledError('rotation 只能是 manual 或 round-robin。');
    const state = loadState();
    const slot = promoteLegacy(providerId, state);
    slot.rotationStrategy = strategy;
    slot.rotationCursor = 0;
    saveState(state);
    return { rotationStrategy: strategy };
  }

  function pickAccountForRequest(providerId) {
    const state = loadState();
    const slot = slotOf(state, providerId, false);
    const view = effectiveAccounts(providerId, state);
    if (view.accounts.length === 0) {
      throw controlledError('线路 ' + providerId + ' 还没有可用账号：请先登录（login_start）或添加 API Key（account_add），然后重新同步/选择该平台。');
    }
    if (!view.explicit) return { account: view.accounts[0], state: null, slot: null };
    let chosenId = view.activeAccount;
    if (view.rotationStrategy === 'round-robin' && slot.order.length > 1) {
      const index = ((slot.rotationCursor % slot.order.length) + slot.order.length) % slot.order.length;
      chosenId = slot.order[index];
      slot.rotationCursor = (index + 1) % slot.order.length;
      saveState(state);
    }
    const account = slot.accounts[chosenId] || slot.accounts[view.activeAccount] || view.accounts[0];
    return { account, state, slot };
  }

  async function kimiDeviceId() {
    const file = deviceIdFile();
    try {
      const existing = fs.readFileSync(file, 'utf8').trim();
      if (existing) return existing;
    } catch {
      // Create below.
    }
    const created = crypto.randomUUID();
    try {
      atomicWrite(file, created + '\n');
    } catch {
      // Fall back to the per-process id if the data dir is read-only.
    }
    return created;
  }

  async function kimiIdentityHeaders(extra = {}) {
    const deviceId = await kimiDeviceId();
    const headers = {
      'user-agent': 'subscription-hub/' + PLUGIN_VERSION + ' kimi_code_cli/1.0.0',
      'x-msh-platform': 'kimi_code_cli',
      'x-msh-version': '1.0.0',
      'x-msh-device-name': headerValue(os.hostname() || 'computer', 120),
      'x-msh-device-model': headerValue(deviceModelText(), 120),
      'x-msh-os-version': headerValue(os.release() || 'unknown', 120),
      'x-msh-device-id': headerValue(deviceId, 120),
      accept: 'application/json',
    };
    for (const [name, value] of Object.entries(extra)) {
      headers[name.toLowerCase()] = headerValue(value, 2048);
    }
    return headers;
  }

  async function kimiTokenRequest(profile, body, flow) {
    const host = (flow && flow.oauthHost) || profile.oauthHost();
    const url = flow && flow.tokenUrl ? flow.tokenUrl : host + '/api/oauth/token';
    return fetchJson(url, {
      method: 'POST',
      headers: await kimiIdentityHeaders({ 'content-type': 'application/x-www-form-urlencoded' }),
      body: formBody(body),
    });
  }

  async function grokDiscovery(profile, existing) {
    if (existing && existing.deviceEndpoint && existing.tokenEndpoint) {
      return { deviceEndpoint: existing.deviceEndpoint, tokenEndpoint: existing.tokenEndpoint };
    }
    const url = profile.issuer() + '/.well-known/openid-configuration';
    const response = await fetchJson(url, { headers: { accept: 'application/json' } });
    if (!response.ok || !response.body || typeof response.body !== 'object') {
      throw controlledError('xAI OAuth 发现文档获取失败（HTTP ' + response.status + '）。');
    }
    const deviceEndpoint = claimString(response.body.device_authorization_endpoint);
    const tokenEndpoint = claimString(response.body.token_endpoint);
    if (!deviceEndpoint || !tokenEndpoint) throw controlledError('xAI OAuth 发现文档缺少设备码或令牌端点。');
    return { deviceEndpoint, tokenEndpoint };
  }

  function loadFlows() {
    const state = readJsonFile(flowsFile(), { version: 1, flows: {} });
    if (!state.flows || typeof state.flows !== 'object') state.flows = {};
    return state;
  }

  function saveFlows(state) {
    atomicWrite(flowsFile(), JSON.stringify(state, null, 2) + '\n');
  }

  function pendingState(flow, patch) {
    return {
      flowId: flow.flowId,
      state: 'pending',
      url: flow.verificationUrl || '',
      verificationUrl: flow.verificationUrl || '',
      userCode: flow.userCode || '',
      account: flow.accountHint || '',
      message: flow.message || '请在浏览器打开链接并输入代码，完成后继续轮询。',
      pollIntervalMs: Math.max(500, Number(flow.intervalMs) || 5000),
      expiresIn: Math.max(0, Math.ceil(((flow.expiresAt || Date.now()) - Date.now()) / 1000)),
      ...patch,
    };
  }

  async function authStart(providerId, accountHint) {
    const profile = profileById(providerId);
    if (!profile) {
      throw controlledError('线路 ' + providerId + ' 不是 OAuth 订阅线路；它使用 API Key，可用 account_add 添加账号。');
    }
    const hint = typeof accountHint === 'string' && accountHint.trim() ? accountHint.trim().slice(0, 128) : '';
    const flowId = crypto.randomBytes(16).toString('hex');
    const now = Date.now();
    const flow = {
      flowId,
      provider: providerId,
      createdAt: now,
      accountHint: hint,
      intervalMs: 5000,
      expiresAt: now + FLOW_TTL_FALLBACK_MS,
    };

    if (providerId === 'copilot') {
      const response = await fetchJson(profile.deviceUrl(), {
        method: 'POST',
        headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' },
        body: formBody({ client_id: profile.clientId, scope: 'read:user' }),
      });
      const body = response.body && typeof response.body === 'object' ? response.body : {};
      if (!response.ok || !claimString(body.device_code) || !claimString(body.user_code)) {
        throw controlledError('GitHub 设备码获取失败：' + (oauthErrorText(body, response.text) || 'HTTP ' + response.status));
      }
      const expiresIn = Number(body.expires_in) > 0 ? Number(body.expires_in) : 900;
      const interval = Number(body.interval) > 0 ? Number(body.interval) : 5;
      flow.deviceCode = claimString(body.device_code);
      flow.userCode = claimString(body.user_code);
      flow.verificationUrl = claimString(body.verification_uri_complete) || claimString(body.verification_uri) || 'https://github.com/login/device';
      flow.expiresAt = now + expiresIn * 1000;
      flow.intervalMs = interval * 1000;
      flow.tokenUrl = profile.tokenUrl();
      flow.message = '打开 GitHub 设备登录页，输入代码并授权 Copilot；然后继续轮询。';
    } else if (providerId === 'kimi-code') {
      const host = profile.oauthHost();
      const deviceUrl = (process.env.SUBHUB_KIMI_DEVICE_URL || host + '/api/oauth/device_authorization').replace(/\/+$/, '');
      const authResponse = await fetchJson(deviceUrl, {
        method: 'POST',
        headers: await kimiIdentityHeaders({ 'content-type': 'application/x-www-form-urlencoded' }),
        body: formBody({ client_id: profile.clientId }),
      });
      const body = authResponse.body && typeof authResponse.body === 'object' ? authResponse.body : {};
      if (!authResponse.ok || !claimString(body.device_code) || !claimString(body.user_code)) {
        throw controlledError('Kimi 设备码获取失败：' + (oauthErrorText(body, authResponse.text) || 'HTTP ' + authResponse.status));
      }
      const expiresIn = Number(body.expires_in) > 0 ? Number(body.expires_in) : 600;
      const interval = Number(body.interval) > 0 ? Number(body.interval) : 5;
      flow.deviceCode = claimString(body.device_code);
      flow.userCode = claimString(body.user_code);
      flow.verificationUrl = claimString(body.verification_uri_complete) || claimString(body.verification_uri);
      flow.expiresAt = now + expiresIn * 1000;
      flow.intervalMs = interval * 1000;
      flow.oauthHost = host;
      flow.tokenUrl = host + '/api/oauth/token';
      flow.message = '打开 Kimi 设备登录页，输入代码并授权；然后继续轮询。';
    } else if (providerId === 'grok') {
      const discovery = await grokDiscovery(profile, null);
      const response = await fetchJson(discovery.deviceEndpoint, {
        method: 'POST',
        headers: {
          'content-type': 'application/x-www-form-urlencoded',
          accept: 'application/json',
          'x-grok-client-version': '1.0.45',
          'x-grok-client-surface': 'ui',
        },
        body: formBody({
          client_id: profile.clientId,
          scope: profile.scopes.join(' '),
          referrer: profile.referrer,
        }),
      });
      const body = response.body && typeof response.body === 'object' ? response.body : {};
      if (!response.ok || !claimString(body.device_code) || !claimString(body.user_code)) {
        throw controlledError('Grok 设备码获取失败：' + (oauthErrorText(body, response.text) || 'HTTP ' + response.status));
      }
      const expiresIn = Number(body.expires_in) > 0 ? Number(body.expires_in) : 600;
      const interval = Number(body.interval) > 0 ? Number(body.interval) : 5;
      flow.deviceCode = claimString(body.device_code);
      flow.userCode = claimString(body.user_code);
      flow.verificationUrl = claimString(body.verification_uri_complete) || claimString(body.verification_uri);
      flow.expiresAt = now + expiresIn * 1000;
      flow.intervalMs = interval * 1000;
      flow.deviceEndpoint = discovery.deviceEndpoint;
      flow.tokenEndpoint = discovery.tokenEndpoint;
      flow.tokenUrl = discovery.tokenEndpoint;
      flow.message = '打开 xAI 设备登录页，输入代码并授权；然后继续轮询。';
    } else {
      throw controlledError('不支持的 OAuth 线路：' + providerId);
    }

    const flows = loadFlows();
    // Drop expired flows so the private file stays small.
    for (const [id, item] of Object.entries(flows.flows)) {
      if (!item || (item.expiresAt && item.expiresAt < now)) delete flows.flows[id];
    }
    flows.flows[flowId] = flow;
    saveFlows(flows);
    return pendingState(flow);
  }

  function failedFlow(providerId, flowId, message, remove) {
    if (remove) {
      const flows = loadFlows();
      delete flows.flows[flowId];
      saveFlows(flows);
    }
    return { flowId, state: 'failed', url: '', verificationUrl: '', userCode: '', account: '', message, pollIntervalMs: 0, expiresIn: 0 };
  }

  function doneState(flow, providerId, account, message) {
    const flows = loadFlows();
    delete flows.flows[flow.flowId];
    saveFlows(flows);
    return {
      flowId: flow.flowId,
      state: 'done',
      url: '',
      verificationUrl: '',
      userCode: '',
      account: account.id,
      message: message || '登录成功，凭据已保存到插件数据目录。',
      pollIntervalMs: 0,
      expiresIn: 0,
    };
  }

  function storeOAuthAccount(providerId, options) {
    const state = loadState();
    const slot = promoteLegacy(providerId, state);
    let base = options.preferredId || providerId + '-account';
    if (options.uniqueBy) base = base + '-' + options.uniqueBy;
    const id = uniqueAccountId(slot, base, providerId + '-account');
    const now = new Date().toISOString();
    const account = {
      id,
      label: safeString(options.label).slice(0, 200) || id,
      kind: 'oauth',
      oauth: options.oauth,
      createdAt: now,
      updatedAt: now,
    };
    slot.accounts[id] = account;
    slot.order.push(id);
    if (!slot.activeAccount) slot.activeAccount = id;
    saveState(state);
    return account;
  }

  async function handlePollError(profile, providerId, flow, response, extra = {}) {
    const body = response.body && typeof response.body === 'object' ? response.body : {};
    const code = oauthErrorCode(body);
    const description = oauthErrorText(body, response.text);
    if (code === 'authorization_pending') return pendingState(flow, { message: '等待浏览器完成授权…' });
    if (code === 'slow_down') {
      flow.intervalMs = Math.min(15_000, (Number(flow.intervalMs) || 5000) + 5000);
      const flows = loadFlows();
      if (flows.flows[flow.flowId]) {
        flows.flows[flow.flowId].intervalMs = flow.intervalMs;
        saveFlows(flows);
      }
      return pendingState(flow, { message: '授权尚未完成，稍后再试…' });
    }
    if (code === 'expired_token') return failedFlow(providerId, flow.flowId, '设备码已过期，请重新开始登录。', true);
    if (code === 'access_denied') return failedFlow(providerId, flow.flowId, description || '用户拒绝了授权。', true);
    if (response.status >= 500) {
      throw controlledError('授权服务暂时不可用（HTTP ' + response.status + '）。');
    }
    void extra;
    return failedFlow(providerId, flow.flowId, description || ('授权失败（HTTP ' + response.status + '）'), true);
  }

  async function authPoll(providerId, flowId) {
    const profile = profileById(providerId);
    if (!profile) throw controlledError('线路 ' + providerId + ' 不使用 OAuth 登录。');
    const id = typeof flowId === 'string' ? flowId.trim() : '';
    const flows = loadFlows();
    const flow = flows.flows[id];
    if (!flow || flow.provider !== providerId) throw controlledError('没有这个登录流程：' + id);
    if (flow.expiresAt && Date.now() >= flow.expiresAt) {
      return failedFlow(providerId, id, '设备码已过期，请重新开始登录。', true);
    }

    if (providerId === 'copilot') {
      const response = await fetchJson(flow.tokenUrl || profile.tokenUrl(), {
        method: 'POST',
        headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' },
        body: formBody({
          client_id: profile.clientId,
          device_code: flow.deviceCode,
          grant_type: 'urn:ietf:params:oauth:grant-type:device_code',
        }),
      });
      const body = response.body && typeof response.body === 'object' ? response.body : {};
      const accessToken = claimString(body.access_token);
      if (response.ok && accessToken) {
        let login = '';
        try {
          const user = await fetchJson(profile.userUrl(), {
            headers: {
              Authorization: 'token ' + accessToken,
              Accept: 'application/json',
              'Editor-Version': 'copilot/1.0.88',
              'Copilot-Integration-Id': 'copilot-developer-cli',
              'X-GitHub-Api-Version': '2026-07-01',
              'User-Agent': 'copilot/1.0.88',
            },
          });
          if (user.ok && user.body && typeof user.body === 'object') login = claimString(user.body.login);
        } catch {
          // The GitHub token is already usable; login is only a display label.
        }
        const preferred = flow.accountHint || login || 'copilot';
        const account = storeOAuthAccount(providerId, {
          preferredId: preferred,
          uniqueBy: login ? undefined : crypto.randomBytes(3).toString('hex'),
          label: flow.accountHint || (login ? login + ' (Copilot)' : 'GitHub Copilot'),
          oauth: {
            kind: 'copilot',
            githubToken: accessToken,
            login,
            authenticatedAt: Date.now(),
          },
        });
        return doneState(flow, providerId, account, 'GitHub Copilot 登录成功。');
      }
      return handlePollError(profile, providerId, flow, response);
    }

    if (providerId === 'kimi-code') {
      const response = await kimiTokenRequest(profile, {
        client_id: profile.clientId,
        device_code: flow.deviceCode,
        grant_type: 'urn:ietf:params:oauth:grant-type:device_code',
      }, flow);
      const body = response.body && typeof response.body === 'object' ? response.body : {};
      const accessToken = claimString(body.access_token);
      if (response.ok && accessToken) {
        const refreshToken = claimString(body.refresh_token);
        const expiresIn = Number(body.expires_in);
        if (!refreshToken) return failedFlow(providerId, id, 'Kimi 令牌响应缺少 refresh_token，无法保存登录。', true);
        if (!Number.isFinite(expiresIn) || expiresIn <= 0) return failedFlow(providerId, id, 'Kimi 令牌响应缺少有效期限。', true);
        const accessClaims = decodeJwt(accessToken) || {};
        const refreshClaims = decodeJwt(refreshToken) || {};
        const email = (claimString(accessClaims.email) || claimString(refreshClaims.email)).toLowerCase();
        const nickname = claimString(accessClaims.nickname) || claimString(refreshClaims.nickname) || claimString(accessClaims.name) || claimString(refreshClaims.name);
        const userId = claimString(accessClaims.user_id) || claimString(refreshClaims.user_id) || claimString(accessClaims.sub) || claimString(refreshClaims.sub);
        const preferred = flow.accountHint || (email ? email.split('@')[0] : nickname || userId || 'kimi');
        const account = storeOAuthAccount(providerId, {
          preferredId: preferred,
          uniqueBy: email || userId || crypto.randomBytes(3).toString('hex'),
          label: flow.accountHint || (email || nickname || 'Kimi Code') + ' (Kimi Code)',
          oauth: {
            kind: 'kimi-code',
            accessToken,
            refreshToken,
            expiresAt: Date.now() + expiresIn * 1000,
            expiresInMs: expiresIn * 1000,
            scope: claimString(body.scope),
            tokenType: claimString(body.token_type) || 'Bearer',
            oauthHost: flow.oauthHost || profile.oauthHost(),
            userId,
            email,
            nickname,
            authenticatedAt: Date.now(),
          },
        });
        return doneState(flow, providerId, account, 'Kimi Code 登录成功。');
      }
      return handlePollError(profile, providerId, flow, response);
    }

    if (providerId === 'grok') {
      const discovery = await grokDiscovery(profile, flow);
      const response = await fetchJson(discovery.tokenEndpoint, {
        method: 'POST',
        headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' },
        body: formBody({
          client_id: profile.clientId,
          device_code: flow.deviceCode,
          grant_type: 'urn:ietf:params:oauth:grant-type:device_code',
        }),
      });
      const body = response.body && typeof response.body === 'object' ? response.body : {};
      const accessToken = claimString(body.access_token);
      if (response.ok && accessToken) {
        const idClaims = decodeJwt(claimString(body.id_token)) || {};
        const accountLabel = claimString(idClaims.email) || claimString(idClaims.sub);
        const expiresIn = Number(body.expires_in);
        const preferred = flow.accountHint || (accountLabel ? accountLabel.split('@')[0] : 'grok');
        const account = storeOAuthAccount(providerId, {
          preferredId: preferred,
          uniqueBy: accountLabel || crypto.randomBytes(3).toString('hex'),
          label: flow.accountHint || (accountLabel || 'Grok') + ' (Grok)',
          oauth: {
            kind: 'grok',
            accessToken,
            refreshToken: claimString(body.refresh_token),
            expiresAt: Number.isFinite(expiresIn) && expiresIn > 0 ? Date.now() + expiresIn * 1000 : 0,
            issuer: profile.issuer(),
            clientId: profile.clientId,
            tokenEndpoint: discovery.tokenEndpoint,
            deviceEndpoint: discovery.deviceEndpoint,
            accountLabel,
            authenticatedAt: Date.now(),
          },
        });
        return doneState(flow, providerId, account, 'Grok 登录成功。');
      }
      return handlePollError(profile, providerId, flow, response);
    }

    throw controlledError('不支持的 OAuth 线路：' + providerId);
  }

  function authComplete(providerId, flowId) {
    const profile = profileById(providerId);
    if (!profile) throw controlledError('线路 ' + providerId + ' 不使用 OAuth 登录。');
    const flows = loadFlows();
    const flow = flows.flows[flowId];
    if (!flow || flow.provider !== providerId) throw controlledError('没有这个登录流程：' + flowId);
    return {
      flowId,
      state: 'failed',
      url: flow.verificationUrl || '',
      verificationUrl: flow.verificationUrl || '',
      userCode: flow.userCode || '',
      account: flow.accountHint || '',
      message: '设备码登录无需手动提交验证码；完成浏览器授权后请继续轮询（login_poll）。',
      pollIntervalMs: Math.max(500, Number(flow.intervalMs) || 5000),
      expiresIn: Math.max(0, Math.ceil(((flow.expiresAt || Date.now()) - Date.now()) / 1000)),
    };
  }

  function authCancel(providerId, flowId) {
    const flows = loadFlows();
    const flow = flows.flows[flowId];
    if (!flow || (providerId && flow.provider !== providerId)) {
      throw controlledError('没有这个登录流程：' + flowId);
    }
    delete flows.flows[flowId];
    saveFlows(flows);
    return { flowId, state: 'failed', message: '登录流程已取消。' };
  }

  async function kimiEnsureAccess(account) {
    const oauth = account.oauth;
    const now = Date.now();
    const lifetime = Number(oauth.expiresInMs) > 0 ? Number(oauth.expiresInMs) : 3_600_000;
    const threshold = Math.max(300_000, lifetime * 0.5);
    const expiresAt = Number(oauth.expiresAt) || 0;
    if (expiresAt > 0 && now < expiresAt - threshold) return oauth;
    if (!oauth.refreshToken) throw controlledError('Kimi Code 令牌已过期且没有 refresh_token，请重新登录。');
    const profile = PROFILES['kimi-code'];
    const host = claimString(oauth.oauthHost) || profile.oauthHost();
    const url = host.replace(/\/+$/, '') + '/api/oauth/token';
    let lastError = null;
    for (let attempt = 0; attempt < 3; attempt += 1) {
      try {
        const response = await fetchJson(url, {
          method: 'POST',
          headers: await kimiIdentityHeaders({ 'content-type': 'application/x-www-form-urlencoded' }),
          body: formBody({
            client_id: profile.clientId,
            grant_type: 'refresh_token',
            refresh_token: oauth.refreshToken,
          }),
        });
        const body = response.body && typeof response.body === 'object' ? response.body : {};
        const code = oauthErrorCode(body);
        if (response.status === 401 || response.status === 403 || code === 'invalid_grant') {
          throw controlledError('Kimi Code 刷新令牌被拒绝，请重新登录。');
        }
        if (response.ok && claimString(body.access_token)) {
          const accessToken = claimString(body.access_token);
          const refreshToken = claimString(body.refresh_token) || oauth.refreshToken;
          const expiresIn = Number(body.expires_in);
          if (!Number.isFinite(expiresIn) || expiresIn <= 0) throw controlledError('Kimi Code 刷新响应缺少有效期限。');
          oauth.accessToken = accessToken;
          oauth.refreshToken = refreshToken;
          oauth.expiresAt = Date.now() + expiresIn * 1000;
          oauth.expiresInMs = expiresIn * 1000;
          if (claimString(body.scope)) oauth.scope = claimString(body.scope);
          const claims = decodeJwt(accessToken) || {};
          const email = (claimString(claims.email) || oauth.email || '').toLowerCase();
          if (email) oauth.email = email;
          const nickname = claimString(claims.nickname) || claimString(claims.name);
          if (nickname) oauth.nickname = nickname;
          const userId = claimString(claims.user_id) || claimString(claims.sub);
          if (userId) oauth.userId = userId;
          return oauth;
        }
        if (response.status >= 500 || response.status === 429) {
          lastError = controlledError('Kimi Code 刷新服务暂时不可用（HTTP ' + response.status + '）。');
        } else {
          throw controlledError('Kimi Code 刷新失败：' + (oauthErrorText(body, response.text) || 'HTTP ' + response.status));
        }
      } catch (error) {
        if (error && error.isControlled && !String(error.message).includes('暂时不可用')) throw error;
        lastError = error;
      }
      if (attempt < 2) await new Promise((resolve) => setTimeout(resolve, 500 * 2 ** attempt));
    }
    throw lastError || controlledError('Kimi Code 令牌刷新失败。');
  }

  async function grokEnsureAccess(account) {
    const oauth = account.oauth;
    const now = Date.now();
    const expiresAt = Number(oauth.expiresAt) || 0;
    if (expiresAt === 0 || now < expiresAt - 60_000) return oauth;
    if (!oauth.refreshToken) throw controlledError('Grok 令牌已过期且没有 refresh_token，请重新登录。');
    const profile = PROFILES.grok;
    const tokenEndpoint = claimString(oauth.tokenEndpoint) || profile.issuer() + '/oauth/token';
    const response = await fetchJson(tokenEndpoint, {
      method: 'POST',
      headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' },
      body: formBody({
        grant_type: 'refresh_token',
        refresh_token: oauth.refreshToken,
        client_id: oauth.clientId || profile.clientId,
      }),
    });
    const body = response.body && typeof response.body === 'object' ? response.body : {};
    const accessToken = claimString(body.access_token);
    if (!response.ok || !accessToken) {
      throw controlledError('Grok 令牌刷新失败：' + (oauthErrorText(body, response.text) || 'HTTP ' + response.status) + '；如持续失败请重新登录。');
    }
    oauth.accessToken = accessToken;
    if (claimString(body.refresh_token)) oauth.refreshToken = claimString(body.refresh_token);
    const expiresIn = Number(body.expires_in);
    if (Number.isFinite(expiresIn) && expiresIn > 0) oauth.expiresAt = Date.now() + expiresIn * 1000;
    if (claimString(body.id_token)) {
      const claims = decodeJwt(claimString(body.id_token)) || {};
      const label = claimString(claims.email) || claimString(claims.sub);
      if (label) oauth.accountLabel = label;
    }
    oauth.authenticatedAt = Date.now();
    return oauth;
  }

  async function copilotEnsureSession(account) {
    const oauth = account.oauth;
    const now = Date.now();
    const sessionExpiresAt = Number(oauth.sessionExpiresAt) || 0;
    if (oauth.sessionToken && now < sessionExpiresAt - 120_000) return oauth;
    if (oauth.sessionRefused) {
      oauth.sessionToken = oauth.githubToken;
      oauth.sessionExpiresAt = 0;
      return oauth;
    }
    const profile = PROFILES.copilot;
    try {
      const response = await fetchJson(profile.sessionUrl(), {
        method: 'GET',
        headers: {
          Authorization: 'token ' + oauth.githubToken,
          Accept: 'application/json',
          'Editor-Version': 'copilot/1.0.88',
          'Copilot-Integration-Id': 'copilot-developer-cli',
          'X-GitHub-Api-Version': '2026-07-01',
          'User-Agent': 'copilot/1.0.88',
        },
      });
      const body = response.body && typeof response.body === 'object' ? response.body : {};
      if (response.status === 403) {
        oauth.sessionRefused = true;
        oauth.sessionToken = oauth.githubToken;
        oauth.sessionExpiresAt = 0;
        return oauth;
      }
      const token = claimString(body.token);
      if (!response.ok || !token) {
        throw controlledError('GitHub Copilot 会话令牌交换失败（HTTP ' + response.status + '）。');
      }
      const expiresAtSeconds = Number(body.expires_at);
      oauth.sessionToken = token;
      oauth.sessionExpiresAt = Number.isFinite(expiresAtSeconds) && expiresAtSeconds > 0 ? expiresAtSeconds * 1000 : now;
      return oauth;
    } catch (error) {
      if (error && error.isControlled) throw error;
      throw controlledError('GitHub Copilot 会话令牌交换失败：' + (error && error.message ? error.message : String(error)));
    }
  }

  function persistOAuth(providerId, state, slot, account) {
    if (!state || !slot) return;
    account.updatedAt = new Date().toISOString();
    slot.accounts[account.id] = account;
    saveState(state);
  }

  async function prepareRequest(providerId, model) {
    const picked = pickAccountForRequest(providerId);
    let account = picked.account;
    if (account.kind === 'api-key' || !account.oauth) {
      let apiKey = typeof account.apiKey === 'string' ? account.apiKey : '';
      if (!apiKey && account.apiKeyEnv && process.env[account.apiKeyEnv]) {
        apiKey = String(process.env[account.apiKeyEnv]);
      }
      if (!apiKey) {
        throw controlledError('账号 ' + account.id + ' 没有可用的 API Key（检查 apiKey 或 apiKeyEnv 环境变量）。');
      }
      return { apiKey, authScheme: 'bearer' };
    }

    const oauth = account.oauth;
    const kind = oauth.kind;
    if (kind === 'copilot') {
      await copilotEnsureSession(account);
      persistOAuth(providerId, picked.state, picked.slot, account);
      const profile = PROFILES.copilot;
      const baseUrl = safeBaseUrl(getLineConfig(providerId).baseUrl, profile.baseUrl());
      return {
        apiKey: oauth.sessionToken || oauth.githubToken,
        authScheme: 'bearer',
        baseUrl,
        headers: {
          'Editor-Version': 'copilot/1.0.88',
          'Copilot-Integration-Id': 'copilot-developer-cli',
          'X-GitHub-Api-Version': '2026-07-01',
          'User-Agent': 'copilot/1.0.88',
          'X-Initiator': 'user',
        },
      };
    }
    if (kind === 'kimi-code') {
      await kimiEnsureAccess(account);
      persistOAuth(providerId, picked.state, picked.slot, account);
      const profile = PROFILES['kimi-code'];
      const headers = await kimiIdentityHeaders();
      delete headers.accept;
      delete headers['content-type'];
      const configBase = getLineConfig(providerId).baseUrl;
      const baseUrl = safeBaseUrl(configBase, profile.baseUrl());
      return {
        apiKey: oauth.accessToken,
        authScheme: 'bearer',
        baseUrl,
        headers: {
          'user-agent': headers['user-agent'],
          'x-msh-platform': headers['x-msh-platform'],
          'x-msh-version': headers['x-msh-version'],
          'x-msh-device-name': headers['x-msh-device-name'],
          'x-msh-device-model': headers['x-msh-device-model'],
          'x-msh-os-version': headers['x-msh-os-version'],
          'x-msh-device-id': headers['x-msh-device-id'],
        },
      };
    }
    if (kind === 'grok') {
      await grokEnsureAccess(account);
      persistOAuth(providerId, picked.state, picked.slot, account);
      const profile = PROFILES.grok;
      const configBase = getLineConfig(providerId).baseUrl;
      const baseUrl = safeBaseUrl(configBase, profile.baseUrl());
      const headers = {
        'user-agent': 'subscription-hub/' + PLUGIN_VERSION,
        'x-xai-token-auth': 'xai-grok-cli',
        'x-grok-client-version': '1.0.45',
        'x-grok-client-identifier': 'subscription-hub',
        'x-grok-agent-id': 'subscription-hub',
      };
      const modelId = typeof model === 'string' ? model.trim() : '';
      if (modelId) headers['x-grok-model-override'] = modelId.slice(0, 200);
      return {
        apiKey: oauth.accessToken,
        authScheme: 'bearer',
        baseUrl,
        headers,
      };
    }
    throw controlledError('账号 ' + account.id + ' 的 OAuth 类型不受支持：' + String(kind));
  }

  function hasActiveAccount(providerId) {
    return listAccounts(providerId).accounts.length > 0;
  }

  return {
    profileById,
    listAccounts,
    accountSummary,
    hasActiveAccount,
    addApiKeyAccount,
    removeAccount,
    selectAccount,
    setRotation,
    syncLegacyKey,
    authStart,
    authPoll,
    authComplete,
    authCancel,
    prepareRequest,
    accountsFilePath: accountsFile,
    flowsFilePath: flowsFile,
  };
}

module.exports = { createEngine, PROFILES, profileById, sanitizeAccountId };