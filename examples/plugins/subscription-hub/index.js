#!/usr/bin/env node
// subscription-hub — 订阅服务线路中心（H-Agent 插件）
//
// 线路目录移植自 DSH 插件 @eddyskywalker/dsh-chatgpt-subscription v1.57.0
// （https://github.com/Aa728848/dsh-chatgpt-subscription，MIT）。
//
// H-Agent 插件协议通过 providers/list 允许插件贡献模型平台定义，并通过
// providerAuth / providerMiddleware 让插件自己管理凭据：OAuth 设备码登录、
// 账号池、令牌刷新、每请求凭据与请求头准备都在本插件的 lib/accounts.js 与私有
// 数据目录内完成，宿主内核不包含任何订阅线路逻辑，只在每次模型请求时调用
// providers/request/prepare 拿短期的 apiKey / baseUrl / headers。
//
// 协议规则：stdout 只写 JSON-RPC 帧；日志走 stderr；工具级失败返回 isError。
'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { createEngine, profileById } = require('./lib/accounts.js');

const PROTOCOL_VERSION = 1;
const PLUGIN_NAME = 'subscription-hub';
const PLUGIN_VERSION = '1.1.0';

const INVALID_PARAMS = -32602;
const METHOD_NOT_FOUND = -32601;
const PARSE_ERROR = -32700;
const INTERNAL_ERROR = -32603;

const CATALOG = JSON.parse(fs.readFileSync(path.join(__dirname, 'catalog.json'), 'utf8'));
const LINES = CATALOG.lines;
const LINE_BY_ID = new Map(LINES.map((line) => [line.id, line]));

const CATEGORY_LABELS = {
  subscription: '订阅',
  'api-key': 'API Key',
  local: '本地登录态',
};

let dataDir = '';
let seedLines = {};
let permissions = null;

function log(message) {
  process.stderr.write(PLUGIN_NAME + ': ' + message + '\n');
}

function storageFile() {
  const root = dataDir || process.env.H_AGENT_PLUGIN_DATA || path.join(os.tmpdir(), 'h-agent-subscription-hub');
  return path.join(root, 'lines.json');
}

function canWrite() {
  if (!Array.isArray(permissions) || permissions.length === 0) return true;
  return permissions.includes('filesystem');
}

function loadSaved() {
  try {
    const raw = fs.readFileSync(storageFile(), 'utf8');
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === 'object' && parsed.lines && typeof parsed.lines === 'object') {
      return parsed;
    }
  } catch (error) {
    if (error && error.code !== 'ENOENT') log('ignoring unreadable saved config: ' + error.message);
  }
  return { lines: {} };
}

function saveSaved(state) {
  const file = storageFile();
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const temp = file + '.tmp-' + process.pid + '-' + crypto.randomBytes(4).toString('hex');
  fs.writeFileSync(temp, JSON.stringify(state, null, 2) + '\n', { encoding: 'utf8', mode: 0o600 });
  fs.renameSync(temp, file);
  try {
    fs.chmodSync(file, 0o600);
  } catch {
    // Best effort on filesystems without POSIX modes.
  }
}

function effectiveLine(id) {
  const base = seedLines && typeof seedLines[id] === 'object' && seedLines[id] !== null ? seedLines[id] : {};
  const saved = loadSaved().lines[id];
  const extra = saved && typeof saved === 'object' && saved !== null ? saved : {};
  return { ...base, ...extra };
}

const accountsEngine = createEngine({
  getDataDir: () => dataDir,
  getLineConfig: (id) => effectiveLine(id),
  clearLegacyCredentials: (id) => {
    const saved = loadSaved();
    const current = saved.lines[id];
    if (!current || typeof current !== 'object') return;
    delete current.apiKey;
    delete current.apiKeyEnv;
    current.updatedAt = new Date().toISOString();
    saveSaved(saved);
  },
});

function localProviderId(raw) {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  const prefix = PLUGIN_NAME + '__';
  return trimmed.startsWith(prefix) ? trimmed.slice(prefix.length) : trimmed;
}

function isConfigured(config) {
  return Boolean(
    config.baseUrl ||
      config.apiKey ||
      config.apiKeyEnv ||
      config.model ||
      config.enabled === true
  );
}

function publicConfig(config, id) {
  const out = {};
  if (config.enabled !== undefined) out.enabled = config.enabled === true;
  if (typeof config.baseUrl === 'string' && config.baseUrl) out.baseUrl = config.baseUrl;
  if (typeof config.api === 'string' && config.api) out.api = config.api;
  if (typeof config.model === 'string' && config.model) out.model = config.model;
  if (typeof config.apiKeyEnv === 'string' && config.apiKeyEnv) out.apiKeyEnv = config.apiKeyEnv;
  if (typeof config.note === 'string' && config.note) out.note = config.note;
  out.hasApiKey = typeof config.apiKey === 'string' && config.apiKey.length > 0;
  if (typeof id === 'string' && id !== '') {
    const summary = accountsEngine.accountSummary(id);
    out.accountCount = summary.count;
    out.activeAccount = summary.activeAccount;
    out.rotationStrategy = summary.rotationStrategy;
    out.accountKinds = summary.kinds;
    if (summary.kinds.includes('api-key')) out.hasApiKey = true;
  }
  if (typeof config.updatedAt === 'string' && config.updatedAt) out.updatedAt = config.updatedAt;
  return out;
}

function validateBaseUrl(raw) {
  if (typeof raw !== 'string') return { error: 'baseUrl 必须是字符串' };
  const trimmed = raw.trim();
  if (trimmed.length === 0 || trimmed.length > 500) return { error: 'baseUrl 长度必须在 1..500 之间' };
  let url;
  try {
    url = new URL(trimmed);
  } catch {
    return { error: 'baseUrl 不是合法 URL：' + trimmed };
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    return { error: 'baseUrl 只支持 http:// 或 https:// 协议' };
  }
  return { value: url.href.replace(/\/+$/, '') };
}

const PROVIDER_APIS = ['openai', 'responses', 'anthropic'];

function hostCompatibleBaseUrl(raw) {
  if (typeof raw !== 'string') return '';
  const url = raw.trim();
  if (
    url === '' ||
    (!url.startsWith('https://') && !url.startsWith('http://127.0.0.1') && !url.startsWith('http://localhost'))
  ) {
    return '';
  }
  if (/\s/.test(url)) return '';
  return url.replace(/\/+$/, '');
}

// Model providers this plugin contributes through `providers/list`.
// Every spec is plugin-managed (`auth: "plugin"`): credentials never enter the
// spec. API-key lines contribute once they have a saved baseUrl + model (or a
// default baseUrl); OAuth lines (copilot / kimi-code / grok) contribute when
// they have a signed-in account or an explicit configuration, using the
// profile's default baseUrl and models unless configure_line overrides them.
// The id is namespaced `<plugin>__<line-id>`.
function contributedProviders() {
  const providers = [];
  for (const line of LINES) {
    const config = effectiveLine(line.id);
    if (config.enabled === false) continue;
    const profile = profileById(line.id);
    const model = typeof config.model === 'string' ? config.model.trim() : '';
    const hasAccount = accountsEngine.hasActiveAccount(line.id);
    if (profile) {
      if (!hasAccount && !isConfigured(config) && config.enabled !== true) continue;
      const baseUrl = hostCompatibleBaseUrl(config.baseUrl) || profile.baseUrl();
      if (!baseUrl) continue;
      const api = PROVIDER_APIS.includes(config.api) ? config.api : profile.api;
      const models = model
        ? [{ id: model, name: model }]
        : profile.models.map((id) => ({ id, name: id }));
      providers.push({
        id: PLUGIN_NAME + '__' + line.id,
        label: line.name,
        api,
        baseUrl,
        models,
        auth: 'plugin',
      });
      continue;
    }
    const baseUrl = hostCompatibleBaseUrl(config.baseUrl);
    if (!baseUrl) continue;
    if (!model) continue;
    const api = PROVIDER_APIS.includes(config.api) ? config.api : 'openai';
    providers.push({
      id: PLUGIN_NAME + '__' + line.id,
      label: line.name,
      api,
      baseUrl,
      models: [{ id: model, name: model }],
      auth: 'plugin',
    });
  }
  return providers;
}

function validateEnvName(raw) {
  if (typeof raw !== 'string' || !/^[A-Za-z_][A-Za-z0-9_]*$/.test(raw.trim())) {
    return { error: 'apiKeyEnv 必须是合法的环境变量名（字母/数字/下划线，且不以数字开头）' };
  }
  return { value: raw.trim() };
}

function exampleLines() {
  return LINES.slice(0, 3).map((line) => line.id).join(', ');
}

function unknownLine(id) {
  return '未知线路 ' + JSON.stringify(id) + '。可用 list_lines 查看 31 条线路的 id（例如 ' + exampleLines() + '）。';
}

function toolOk(payload) {
  const output = typeof payload === 'string' ? payload : JSON.stringify(payload, null, 2);
  return { output, isError: false };
}

function toolFail(payload) {
  const output = typeof payload === 'string' ? payload : JSON.stringify(payload, null, 2);
  return { output, isError: true };
}

function extractModels(body) {
  if (!body || typeof body !== 'object') return [];
  const source = Array.isArray(body.data)
    ? body.data
    : Array.isArray(body.models)
      ? body.models
      : [];
  const out = [];
  for (const item of source) {
    if (typeof item === 'string') {
      out.push(item);
    } else if (item && typeof item === 'object') {
      const id = item.id || item.name || item.model;
      if (typeof id === 'string' && id) out.push(id);
    }
  }
  return Array.from(new Set(out));
}

const TOOLS = [
  {
    name: 'list_lines',
    description:
      '列出订阅服务的 31 条线路（移植自 DSH 插件 dsh-chatgpt-subscription），可按类别或关键词筛选，并标出哪些线路已在 H-Agent 里配置。',
    schema: {
      type: 'object',
      properties: {
        category: {
          type: 'string',
          enum: ['subscription', 'api-key', 'local'],
          description: '订阅 / API Key / 本地登录态，缺省为全部。',
        },
        query: {
          type: 'string',
          description: '按 id、名称、登录方式或说明做不区分大小写的模糊筛选。',
        },
        limit: { type: 'integer', minimum: 1, maximum: 31, description: '最多返回多少条。' },
      },
      additionalProperties: false,
    },
  },
  {
    name: 'get_line',
    description: '查看一条订阅线路的完整目录信息与已保存配置（API Key 只返回 hasApiKey，不回显明文）。',
    schema: {
      type: 'object',
      properties: { id: { type: 'string', description: '线路 id，例如 codex-chatgpt、claude-subscription。' } },
      required: ['id'],
      additionalProperties: false,
    },
  },
  {
    name: 'configure_line',
    description:
      '保存或修改一条线路的本地配置（enabled / baseUrl / api / model / apiKey / apiKeyEnv / note）。配置写入插件私有数据目录 lines.json；传空字符串可清除该字段。配置了 baseUrl 与 model 且未 enabled=false 的线路会通过 providers/list 贡献给宿主。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        enabled: { type: 'boolean', description: '是否启用这条线路的本地配置；false 时不贡献给宿主。' },
        baseUrl: { type: 'string', description: 'OpenAI 兼容端点地址，如 http://127.0.0.1:3425/v1；传空字符串清除。' },
        api: { type: 'string', enum: ['openai', 'responses', 'anthropic'], description: '宿主使用的线协议，缺省 openai；传空字符串恢复默认。' },
        model: { type: 'string', description: '默认模型 id，如 workbuddy-ai/hy4flash-free；传空字符串清除。' },
        apiKey: { type: 'string', description: 'API Key（只保存在本地插件数据中，后续工具不会回显）；传空字符串清除。' },
        apiKeyEnv: { type: 'string', description: '存 API Key 的环境变量名，如 MAGPIE_API_KEY；传空字符串清除。' },
        note: { type: 'string', description: '备注；传空字符串清除。' },
      },
      required: ['id'],
      additionalProperties: false,
    },
  },
  {
    name: 'probe_line',
    description:
      '用 GET <baseUrl>/models 探测一条已配置线路的 OpenAI 兼容端点，返回 HTTP 状态、延迟和模型列表。API Key 取已保存的 apiKey 或 apiKeyEnv 指向的环境变量，不会出现在返回里。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        baseUrl: { type: 'string', description: '临时覆盖探测地址（不保存）；缺省用 configure_line 保存的 baseUrl。' },
        apiKeyEnv: { type: 'string', description: '临时覆盖读取 API Key 的环境变量名。' },
        timeoutMs: { type: 'integer', minimum: 500, maximum: 8000, description: '超时毫秒数，默认 6000，最大 8000。' },
      },
      required: ['id'],
      additionalProperties: false,
    },
  },
  {
    name: 'export_env',
    description: '为一条已保存 baseUrl 的线路生成 H-Agent 接入命令（PowerShell 与 bash），设置 H_AGENT_BASE_URL / H_AGENT_API_KEY 并给出 h-agent chat --model 示例。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        model: { type: 'string', description: '覆盖导出命令里的模型 id；缺省用已保存的 model。' },
      },
      required: ['id'],
      additionalProperties: false,
    },
  },
  {
    name: 'hub_status',
    description: '汇总订阅服务插件的状态：线路总数与分类、已配置/已启用线路、账号池与 OAuth 能力、数据目录、权限与能力边界。',
    schema: { type: 'object', properties: {}, additionalProperties: false },
  },
  {
    name: 'login_start',
    description: '为 OAuth 线路（copilot / kimi-code / grok）启动设备码登录，返回验证链接与用户码；凭据由插件保存，不会出现在返回里。之后用 login_poll 轮询。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id：copilot、kimi-code 或 grok。' },
        account: { type: 'string', description: '可选：给这次登录的账号起一个 id（字母/数字/点/下划线/连字符）。' },
      },
      required: ['id'],
      additionalProperties: false,
    },
  },
  {
    name: 'login_poll',
    description: '轮询一次设备码登录流程：pending 表示仍在等待，done 表示登录成功并写入插件账号池，failed 表示失败或过期。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        flowId: { type: 'string', description: 'login_start 返回的流程 id。' },
      },
      required: ['id', 'flowId'],
      additionalProperties: false,
    },
  },
  {
    name: 'login_cancel',
    description: '取消一个尚未完成的设备码登录流程。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        flowId: { type: 'string', description: 'login_start 返回的流程 id。' },
      },
      required: ['id', 'flowId'],
      additionalProperties: false,
    },
  },
  {
    name: 'account_add',
    description: '为任意线路添加一个 API Key 账号（支持多账号池）。key 只保存在插件私有 dataDir/accounts.json，工具不会回显；可用 apiKeyEnv 引用环境变量名。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        accountId: { type: 'string', description: '可选账号 id；缺省自动生成 key、key-2…。' },
        label: { type: 'string', description: '可选显示名。' },
        apiKey: { type: 'string', description: 'API Key；传空字符串或省略时可用 apiKeyEnv。' },
        apiKeyEnv: { type: 'string', description: '可选：保存环境变量名而不是明文 key。' },
      },
      required: ['id'],
      additionalProperties: false,
    },
  },
  {
    name: 'account_list',
    description: '列出一条线路的账号池（只返回 id、标签、是否当前账号、脱敏说明与轮换策略）。',
    schema: {
      type: 'object',
      properties: { id: { type: 'string', description: '线路 id。' } },
      required: ['id'],
      additionalProperties: false,
    },
  },
  {
    name: 'account_remove',
    description: '移除一条线路的一个账号（按账号 id）。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        accountId: { type: 'string', description: '账号 id。' },
      },
      required: ['id', 'accountId'],
      additionalProperties: false,
    },
  },
  {
    name: 'account_select',
    description: '选择一条线路当前使用的账号（manual 策略下即该账号；round-robin 下从该账号开始轮换）。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        accountId: { type: 'string', description: '账号 id。' },
      },
      required: ['id', 'accountId'],
      additionalProperties: false,
    },
  },
  {
    name: 'rotation_set',
    description: '设置一条线路多账号的轮换策略：manual（只用当前账号）或 round-robin（每次模型请求按顺序轮换）。',
    schema: {
      type: 'object',
      properties: {
        id: { type: 'string', description: '线路 id。' },
        strategy: { type: 'string', enum: ['manual', 'round-robin'], description: '轮换策略。' },
      },
      required: ['id', 'strategy'],
      additionalProperties: false,
    },
  },
];

async function callTool(name, arguments_) {
  const args = arguments_ && typeof arguments_ === 'object' ? arguments_ : {};
  if (name === 'list_lines') {
    const category = args.category;
    if (category !== undefined && !Object.prototype.hasOwnProperty.call(CATEGORY_LABELS, category)) {
      return toolFail('category 只能是 subscription、api-key 或 local。');
    }
    const query = typeof args.query === 'string' ? args.query.trim().toLowerCase() : '';
    let matched = LINES.filter((line) => {
      if (category !== undefined && line.category !== category) return false;
      if (query === '') return true;
      return [line.id, line.name, line.auth, line.summary, line.category]
        .join(' ')
        .toLowerCase()
        .includes(query);
    });
    const totalMatched = matched.length;
    if (Number.isInteger(args.limit) && args.limit > 0) matched = matched.slice(0, args.limit);
    const saved = loadSaved().lines;
    const lines = matched.map((line) => {
      const base = seedLines && typeof seedLines[line.id] === 'object' && seedLines[line.id] !== null ? seedLines[line.id] : {};
      const extra = saved[line.id] && typeof saved[line.id] === 'object' ? saved[line.id] : {};
      const config = { ...base, ...extra };
      return {
        id: line.id,
        name: line.name,
        category: line.category,
        auth: line.auth,
        summary: line.summary,
        configured: isConfigured(config),
        enabled: config.enabled === true,
      };
    });
    return toolOk({
      total: LINES.length,
      matched: totalMatched,
      returned: lines.length,
      categories: CATEGORY_LABELS,
      lines,
    });
  }

  if (name === 'get_line') {
    const id = typeof args.id === 'string' ? args.id.trim() : '';
    const line = LINE_BY_ID.get(id);
    if (!line) return toolFail(unknownLine(args.id));
    const config = effectiveLine(id);
    return toolOk({
      line,
      configured: isConfigured(config),
      config: publicConfig(config, id),
      accounts: accountsEngine.listAccounts(id),
      source: CATALOG.source,
    });
  }

  if (name === 'configure_line') {
    const id = typeof args.id === 'string' ? args.id.trim() : '';
    const line = LINE_BY_ID.get(id);
    if (!line) return toolFail(unknownLine(args.id));
    if (!canWrite()) {
      return toolFail('当前运行时没有 filesystem 权限，无法保存线路配置。请在 plugin.json 声明 filesystem 或放宽模式 plugins.json 的 permissions。');
    }
    const updates = {};
    if (Object.prototype.hasOwnProperty.call(args, 'enabled')) {
      if (typeof args.enabled !== 'boolean') return toolFail('enabled 必须是布尔值。');
      updates.enabled = args.enabled;
    }
    if (Object.prototype.hasOwnProperty.call(args, 'baseUrl')) {
      if (typeof args.baseUrl !== 'string') return toolFail('baseUrl 必须是字符串。');
      if (args.baseUrl.trim() === '') {
        updates.baseUrl = '';
      } else {
        const checked = validateBaseUrl(args.baseUrl);
        if (checked.error) return toolFail(checked.error);
        updates.baseUrl = checked.value;
      }
    }
    if (Object.prototype.hasOwnProperty.call(args, 'api')) {
      if (typeof args.api !== 'string') return toolFail('api 必须是字符串。');
      const api = args.api.trim();
      if (api !== '' && !PROVIDER_APIS.includes(api)) return toolFail('api 只能是 openai、responses 或 anthropic。');
      updates.api = api;
    }
    if (Object.prototype.hasOwnProperty.call(args, 'model')) {
      if (typeof args.model !== 'string') return toolFail('model 必须是字符串。');
      const model = args.model.trim();
      if (model.length > 200) return toolFail('model 长度不能超过 200。');
      updates.model = model;
    }
    if (Object.prototype.hasOwnProperty.call(args, 'apiKey')) {
      if (typeof args.apiKey !== 'string') return toolFail('apiKey 必须是字符串。');
      const key = args.apiKey.trim();
      if (key.length > 4096) return toolFail('apiKey 长度不能超过 4096。');
      updates.apiKey = key;
    }
    if (Object.prototype.hasOwnProperty.call(args, 'apiKeyEnv')) {
      if (typeof args.apiKeyEnv !== 'string') return toolFail('apiKeyEnv 必须是字符串。');
      if (args.apiKeyEnv.trim() === '') {
        updates.apiKeyEnv = '';
      } else {
        const checked = validateEnvName(args.apiKeyEnv);
        if (checked.error) return toolFail(checked.error);
        updates.apiKeyEnv = checked.value;
      }
    }
    if (Object.prototype.hasOwnProperty.call(args, 'note')) {
      if (typeof args.note !== 'string') return toolFail('note 必须是字符串。');
      const note = args.note.trim();
      if (note.length > 500) return toolFail('note 长度不能超过 500。');
      updates.note = note;
    }
    const keys = Object.keys(updates);
    if (keys.length === 0) {
      return toolFail('没有可保存的字段。请至少提供 enabled、baseUrl、api、model、apiKey、apiKeyEnv、note 之一。');
    }
    try {
      const state = loadSaved();
      const current = state.lines[id] && typeof state.lines[id] === 'object' ? state.lines[id] : {};
      const next = { ...current };
      for (const key of keys) {
        if (updates[key] === '') delete next[key];
        else next[key] = updates[key];
      }
      next.updatedAt = new Date().toISOString();
      state.lines[id] = next;
      saveSaved(state);
      if (Object.prototype.hasOwnProperty.call(updates, 'apiKey') || Object.prototype.hasOwnProperty.call(updates, 'apiKeyEnv')) {
        accountsEngine.syncLegacyKey(
          id,
          Object.prototype.hasOwnProperty.call(updates, 'apiKey') ? (next.apiKey || '') : undefined,
          Object.prototype.hasOwnProperty.call(updates, 'apiKeyEnv') ? (next.apiKeyEnv || '') : undefined
        );
      }
      return toolOk({
        saved: true,
        line: { id: line.id, name: line.name, category: line.category },
        config: publicConfig({ ...seedLines[id], ...next }, id),
        message: '配置已保存到插件私有数据目录；凭据由插件账号池管理（account_add / login_start）。下一步可执行 h-agent plugin sync-providers subscription-hub 把线路同步为宿主自定义平台（auth=plugin），宿主会在每次请求时调用插件准备凭据。',
      });
    } catch (error) {
      return toolFail('保存配置失败：' + (error && error.message ? error.message : String(error)));
    }
  }

  if (name === 'probe_line') {
    const id = typeof args.id === 'string' ? args.id.trim() : '';
    const line = LINE_BY_ID.get(id);
    if (!line) return toolFail(unknownLine(args.id));
    const config = effectiveLine(id);
    const requestedBase = typeof args.baseUrl === 'string' && args.baseUrl.trim() !== '' ? args.baseUrl : config.baseUrl;
    if (typeof requestedBase !== 'string' || requestedBase.trim() === '') {
      return toolFail('线路 ' + id + ' 还没有 baseUrl。请先调用 configure_line 保存 baseUrl（以及 apiKey 或 apiKeyEnv），或在 probe_line 里临时传 baseUrl。');
    }
    const checked = validateBaseUrl(requestedBase);
    if (checked.error) return toolFail(checked.error);
    const baseUrl = checked.value;
    const timeoutMs = Number.isInteger(args.timeoutMs)
      ? Math.min(8000, Math.max(500, args.timeoutMs))
      : 6000;
    let envName = config.apiKeyEnv;
    if (Object.prototype.hasOwnProperty.call(args, 'apiKeyEnv')) {
      const envChecked = validateEnvName(args.apiKeyEnv);
      if (envChecked.error) return toolFail(envChecked.error);
      envName = envChecked.value;
    }
    const storedKey = typeof config.apiKey === 'string' && config.apiKey ? config.apiKey : '';
    const envKey = !storedKey && typeof envName === 'string' && envName ? process.env[envName] || '' : '';
    const apiKey = storedKey || envKey;
    const endpoint = baseUrl + '/models';
    const startedAt = Date.now();
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    try {
      let response;
      let text;
      try {
        const headers = { accept: 'application/json' };
        if (apiKey) headers.authorization = 'Bearer ' + apiKey;
        response = await fetch(endpoint, { method: 'GET', headers, signal: controller.signal });
        text = await response.text();
      } finally {
        clearTimeout(timer);
      }
      const latencyMs = Date.now() - startedAt;
      let body = null;
      try {
        body = text ? JSON.parse(text) : null;
      } catch {
        body = null;
      }
      const models = extractModels(body);
      const base = {
        line: { id: line.id, name: line.name },
        endpoint,
        status: response.status,
        ok: response.ok,
        latencyMs,
        hasApiKey: Boolean(apiKey),
        keySource: storedKey ? 'stored' : envKey ? 'env:' + envName : 'none',
      };
      if (!response.ok) {
        return toolFail({
          ...base,
          message: '端点返回非 2xx 状态',
          bodyPreview: typeof text === 'string' ? text.slice(0, 300) : '',
        });
      }
      return toolOk({
        ...base,
        modelCount: models.length,
        models: models.slice(0, 20),
        ...(models.length > 20 ? { modelsTruncated: true } : {}),
        message:
          '连接成功，发现 ' +
          models.length +
          ' 个模型。下一步可用 export_env 生成 H-Agent 接入命令（H_AGENT_BASE_URL / H_AGENT_API_KEY）。',
      });
    } catch (error) {
      clearTimeout(timer);
      const latencyMs = Date.now() - startedAt;
      const aborted = error && (error.name === 'AbortError' || error.name === 'TimeoutError');
      return toolFail({
        line: { id: line.id, name: line.name },
        endpoint,
        ok: false,
        latencyMs,
        hasApiKey: Boolean(apiKey),
        keySource: storedKey ? 'stored' : envKey ? 'env:' + envName : 'none',
        error: aborted ? '探测超时（' + timeoutMs + 'ms）' : error && error.message ? error.message : String(error),
        hint: '确认网关已启动、baseUrl 包含正确路径（例如 http://127.0.0.1:3425/v1）且 API Key 正确。',
      });
    }
  }

  if (name === 'export_env') {
    const id = typeof args.id === 'string' ? args.id.trim() : '';
    const line = LINE_BY_ID.get(id);
    if (!line) return toolFail(unknownLine(args.id));
    const config = effectiveLine(id);
    if (typeof config.baseUrl !== 'string' || config.baseUrl === '') {
      return toolFail('线路 ' + id + ' 还没有 baseUrl。请先调用 configure_line 保存 baseUrl。');
    }
    const requestedModel = typeof args.model === 'string' && args.model.trim() !== '' ? args.model.trim() : '';
    const model = requestedModel || config.model || '<model-id>';
    const quote = (value) => "'" + String(value).replace(/'/g, "'\\''") + "'";
    const pwshQuote = (value) => "'" + String(value).replace(/'/g, "''") + "'";
    const keyPlaceholder = config.apiKey
      ? '<已保存在 subscription-hub 中的 API Key>'
      : config.apiKeyEnv
        ? '从环境变量 ' + config.apiKeyEnv + ' 取值'
        : '<你的 API Key>';
    return toolOk({
      line: { id: line.id, name: line.name },
      baseUrl: config.baseUrl,
      model,
      hasStoredKey: Boolean(config.apiKey),
      apiKeyEnv: config.apiKeyEnv || null,
      note: 'H-Agent 读取 H_AGENT_BASE_URL / H_AGENT_API_KEY（不是 OPENAI_* 变量）。插件不会把已保存的 API Key 回显到对话里，请按凭据自行填入。',
      powershell: [
        '$env:H_AGENT_BASE_URL=' + pwshQuote(config.baseUrl),
        '$env:H_AGENT_API_KEY=' + pwshQuote(keyPlaceholder),
        'h-agent chat --model ' + pwshQuote(model),
      ].join('\n'),
      bash: [
        'export H_AGENT_BASE_URL=' + quote(config.baseUrl),
        'export H_AGENT_API_KEY=' + quote(keyPlaceholder),
        'h-agent chat --model ' + quote(model),
      ].join('\n'),
    });
  }

  if (name === 'hub_status') {
    const saved = loadSaved().lines;
    const ids = new Set([...Object.keys(seedLines || {}), ...Object.keys(saved)]);
    const configured = [];
    const enabled = [];
    for (const id of ids) {
      if (!LINE_BY_ID.has(id)) continue;
      const config = effectiveLine(id);
      if (isConfigured(config)) configured.push(id);
      if (config.enabled === true) enabled.push(id);
    }
    const categoryCounts = {};
    for (const line of LINES) {
      categoryCounts[line.category] = (categoryCounts[line.category] || 0) + 1;
    }
    return toolOk({
      plugin: PLUGIN_NAME,
      version: PLUGIN_VERSION,
      totalLines: LINES.length,
      categoryCounts,
      configuredLines: configured,
      enabledLines: enabled,
      dataFile: storageFile(),
      accountsFile: accountsEngine.accountsFilePath(),
      permissions: Array.isArray(permissions) ? permissions : 'unknown',
      source: CATALOG.source,
      boundary: CATALOG.scope,
      providers: contributedProviders().map((provider) => provider.id),
      accounts: Object.fromEntries(
        Object.keys(seedLines || {})
          .concat(Object.keys(saved))
          .filter((id) => LINE_BY_ID.has(id))
          .map((id) => [id, accountsEngine.accountSummary(id)])
          .filter(([, summary]) => summary.count > 0)
      ),
      capabilities: { providerAuth: true, providerMiddleware: true },
      tools: TOOLS.map((tool) => 'subscription-hub.' + tool.name),
    });
  }

  const accountToolLine = (rawId) => {
    const id = typeof rawId === 'string' ? rawId.trim() : '';
    return { id, line: LINE_BY_ID.get(id) || null };
  };

  if (name === 'login_start' || name === 'login_poll' || name === 'login_cancel') {
    const { id, line } = accountToolLine(args.id);
    if (!line) return toolFail(unknownLine(args.id));
    try {
      if (name === 'login_start') {
        const account = typeof args.account === 'string' ? args.account : '';
        return toolOk(await accountsEngine.authStart(id, account));
      }
      const flowId = typeof args.flowId === 'string' ? args.flowId.trim() : '';
      if (!flowId) return toolFail(name + ' 需要 flowId。');
      if (name === 'login_cancel') return toolOk(accountsEngine.authCancel(id, flowId));
      return toolOk(await accountsEngine.authPoll(id, flowId));
    } catch (error) {
      return toolFail(error && error.message ? error.message : String(error));
    }
  }

  if (name === 'account_add') {
    const { id, line } = accountToolLine(args.id);
    if (!line) return toolFail(unknownLine(args.id));
    if (!canWrite()) return toolFail('当前运行时没有 filesystem 权限，无法写入插件账号池。');
    try {
      const added = accountsEngine.addApiKeyAccount(id, {
        id: args.accountId,
        label: args.label,
        apiKey: args.apiKey,
        apiKeyEnv: args.apiKeyEnv,
      });
      return toolOk({
        added: true,
        line: { id: line.id, name: line.name },
        account: added,
        accounts: accountsEngine.listAccounts(id),
        message: 'API Key 已保存到插件私有账号池，不会回显。',
      });
    } catch (error) {
      return toolFail(error && error.message ? error.message : String(error));
    }
  }

  if (name === 'account_list') {
    const { id, line } = accountToolLine(args.id);
    if (!line) return toolFail(unknownLine(args.id));
    return toolOk({ line: { id: line.id, name: line.name }, ...accountsEngine.listAccounts(id) });
  }

  if (name === 'account_remove') {
    const { id, line } = accountToolLine(args.id);
    if (!line) return toolFail(unknownLine(args.id));
    if (!canWrite()) return toolFail('当前运行时没有 filesystem 权限，无法修改插件账号池。');
    const accountId = typeof args.accountId === 'string' ? args.accountId.trim() : '';
    if (!accountId) return toolFail('account_remove 需要 accountId。');
    try {
      const removed = accountsEngine.removeAccount(id, accountId);
      return toolOk({ line: { id: line.id, name: line.name }, ...removed, accounts: accountsEngine.listAccounts(id) });
    } catch (error) {
      return toolFail(error && error.message ? error.message : String(error));
    }
  }

  if (name === 'account_select') {
    const { id, line } = accountToolLine(args.id);
    if (!line) return toolFail(unknownLine(args.id));
    if (!canWrite()) return toolFail('当前运行时没有 filesystem 权限，无法修改插件账号池。');
    const accountId = typeof args.accountId === 'string' ? args.accountId.trim() : '';
    if (!accountId) return toolFail('account_select 需要 accountId。');
    try {
      const selected = accountsEngine.selectAccount(id, accountId);
      return toolOk({ line: { id: line.id, name: line.name }, ...selected, accounts: accountsEngine.listAccounts(id) });
    } catch (error) {
      return toolFail(error && error.message ? error.message : String(error));
    }
  }

  if (name === 'rotation_set') {
    const { id, line } = accountToolLine(args.id);
    if (!line) return toolFail(unknownLine(args.id));
    if (!canWrite()) return toolFail('当前运行时没有 filesystem 权限，无法修改插件账号池。');
    const strategy = typeof args.strategy === 'string' ? args.strategy.trim() : '';
    try {
      const rotation = accountsEngine.setRotation(id, strategy);
      return toolOk({ line: { id: line.id, name: line.name }, ...rotation });
    } catch (error) {
      return toolFail(error && error.message ? error.message : String(error));
    }
  }

  return null;
}

const PROMPTS = [
  {
    name: 'subscription-hub',
    description: '订阅服务线路中心的用法与边界（31 条 DSH 订阅线路、配置、探测、导出）。',
  },
];

const PROMPT_TEXT =
  '订阅服务插件 subscription-hub 移植了 dsh-chatgpt-subscription 的 31 条线路目录。' +
  '查线路用 subscription-hub.list_lines / get_line，保存 baseUrl、model 与凭据引用用 configure_line，' +
  '测试 OpenAI 兼容端点用 probe_line，生成 H-Agent 接入命令用 export_env。' +
  '凭据由插件自己管理：OAuth 线路（copilot、kimi-code、grok）用 login_start/login_poll/login_cancel 设备码登录；' +
  '任意线路都可以用 account_add/account_list/account_select/account_remove/rotation_set 管理 API Key 或 OAuth 账号池（manual 或 round-robin 轮换）。' +
  '插件通过 providers/list 以 auth=plugin 贡献平台，宿主在 h-agent plugin sync-providers subscription-hub 后，' +
  '每次模型请求调用插件的 providers/request/prepare 拿短期 apiKey/baseUrl/headers；' +
  '令牌刷新、账号轮换、设备码登录全部留在插件目录与插件私有数据目录，不在 H-Agent 内核里。' +
  '边界：不要把 API Key 或 OAuth 令牌明文写进回复；工具与协议方法只返回脱敏后的账号信息。';

function write(message) {
  process.stdout.write(JSON.stringify(message) + '\n');
}

function reply(id, result) {
  write({ jsonrpc: '2.0', id, result });
}

function fail(id, code, message) {
  write({ jsonrpc: '2.0', id, error: { code, message } });
}

async function handle(message) {
  const hasId = Object.prototype.hasOwnProperty.call(message, 'id') && message.id !== null;
  switch (message.method) {
    case 'initialize': {
      const params = message.params;
      if (!params || params.protocolVersion !== PROTOCOL_VERSION) {
        return fail(message.id, -32000, 'this plugin speaks protocol version ' + PROTOCOL_VERSION);
      }
      dataDir = typeof params.dataDir === 'string' && params.dataDir ? params.dataDir : '';
      permissions = Array.isArray(params.permissions) ? params.permissions : null;
      const seed = params.config && typeof params.config === 'object' && params.config.lines && typeof params.config.lines === 'object'
        ? params.config.lines
        : {};
      seedLines = seed;
      return reply(message.id, {
        protocolVersion: PROTOCOL_VERSION,
        name: PLUGIN_NAME,
        version: PLUGIN_VERSION,
        capabilities: {
          tools: true,
          prompts: true,
          hooks: [],
          providers: true,
          providerAuth: true,
          providerMiddleware: true,
        },
      });
    }
    case 'providers/list':
      return reply(message.id, { providers: contributedProviders() });
    case 'providers/auth/start': {
      const params = message.params || {};
      const local = localProviderId(params.provider);
      if (!local || !LINE_BY_ID.has(local)) {
        return fail(message.id, INVALID_PARAMS, 'unknown provider: ' + JSON.stringify(params.provider));
      }
      try {
        const state = await accountsEngine.authStart(local, params.account);
        return reply(message.id, state);
      } catch (error) {
        return fail(message.id, INTERNAL_ERROR, error && error.message ? error.message : String(error));
      }
    }
    case 'providers/auth/poll': {
      const params = message.params || {};
      const local = localProviderId(params.provider);
      if (!local || !LINE_BY_ID.has(local)) {
        return fail(message.id, INVALID_PARAMS, 'unknown provider: ' + JSON.stringify(params.provider));
      }
      if (typeof params.flowId !== 'string' || params.flowId.trim() === '') {
        return fail(message.id, INVALID_PARAMS, 'providers/auth/poll needs flowId');
      }
      try {
        const state = await accountsEngine.authPoll(local, params.flowId);
        return reply(message.id, state);
      } catch (error) {
        return fail(message.id, INTERNAL_ERROR, error && error.message ? error.message : String(error));
      }
    }
    case 'providers/auth/complete': {
      const params = message.params || {};
      const local = localProviderId(params.provider);
      if (!local || !LINE_BY_ID.has(local)) {
        return fail(message.id, INVALID_PARAMS, 'unknown provider: ' + JSON.stringify(params.provider));
      }
      if (typeof params.flowId !== 'string' || params.flowId.trim() === '') {
        return fail(message.id, INVALID_PARAMS, 'providers/auth/complete needs flowId');
      }
      try {
        const state = accountsEngine.authComplete(local, params.flowId, params.code);
        return reply(message.id, state);
      } catch (error) {
        return fail(message.id, INTERNAL_ERROR, error && error.message ? error.message : String(error));
      }
    }
    case 'providers/accounts/list': {
      const params = message.params || {};
      const local = localProviderId(params.provider);
      if (!local || !LINE_BY_ID.has(local)) {
        return fail(message.id, INVALID_PARAMS, 'unknown provider: ' + JSON.stringify(params.provider));
      }
      return reply(message.id, accountsEngine.listAccounts(local));
    }
    case 'providers/accounts/select': {
      const params = message.params || {};
      const local = localProviderId(params.provider);
      if (!local || !LINE_BY_ID.has(local)) {
        return fail(message.id, INVALID_PARAMS, 'unknown provider: ' + JSON.stringify(params.provider));
      }
      if (typeof params.account !== 'string' || params.account.trim() === '') {
        return fail(message.id, INVALID_PARAMS, 'providers/accounts/select needs account');
      }
      try {
        return reply(message.id, accountsEngine.selectAccount(local, params.account));
      } catch (error) {
        return fail(message.id, INVALID_PARAMS, error && error.message ? error.message : String(error));
      }
    }
    case 'providers/request/prepare': {
      const params = message.params || {};
      const local = localProviderId(params.provider);
      if (!local || !LINE_BY_ID.has(local)) {
        return fail(message.id, INVALID_PARAMS, 'unknown provider: ' + JSON.stringify(params.provider));
      }
      try {
        const prepared = await accountsEngine.prepareRequest(local, params.model);
        return reply(message.id, prepared);
      } catch (error) {
        return fail(message.id, INTERNAL_ERROR, error && error.message ? error.message : String(error));
      }
    }
    case 'tools/list':
      return reply(message.id, { tools: TOOLS });
    case 'tools/call': {
      const params = message.params || {};
      if (typeof params.name !== 'string' || params.name === '') {
        return fail(message.id, INVALID_PARAMS, 'tools/call needs a tool name');
      }
      const result = await callTool(params.name, params.arguments);
      if (result === null) {
        return fail(message.id, INVALID_PARAMS, 'no tool named ' + JSON.stringify(params.name));
      }
      return reply(message.id, result);
    }
    case 'prompts/list':
      return reply(message.id, { prompts: PROMPTS });
    case 'prompts/get': {
      const params = message.params || {};
      if (params.name !== 'subscription-hub') {
        return fail(message.id, INVALID_PARAMS, 'no prompt named ' + JSON.stringify(params.name));
      }
      return reply(message.id, { text: PROMPT_TEXT });
    }
    case 'initialized':
      return;
    case 'shutdown':
      process.stdout.write(
        JSON.stringify({ jsonrpc: '2.0', id: message.id, result: {} }) + '\n',
        function () {
          process.exit(0);
        }
      );
      return;
    default:
      if (hasId) {
        return fail(message.id, METHOD_NOT_FOUND, 'no method named ' + JSON.stringify(message.method));
      }
      return;
  }
}

let buffer = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', function (chunk) {
  buffer += chunk;
  let index = buffer.indexOf('\n');
  while (index >= 0) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf('\n');
    if (line === '') continue;
    let message;
    try {
      message = JSON.parse(line);
    } catch (error) {
      fail(null, PARSE_ERROR, 'the line is not JSON: ' + error.message);
      continue;
    }
    Promise.resolve()
      .then(() => handle(message))
      .catch((error) => {
        log('handler threw: ' + (error && error.stack ? error.stack : String(error)));
        if (Object.prototype.hasOwnProperty.call(message, 'id')) {
          fail(message.id, INTERNAL_ERROR, 'the plugin failed inside ' + String(message.method));
        }
      });
  }
});

process.stdin.on('end', function () {
  process.exit(0);
});