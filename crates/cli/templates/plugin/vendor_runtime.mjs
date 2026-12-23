// Out-of-process compatibility runtime for imported Cline and OpenCode
// plugins. Source files stay untouched; the runtime loads their declared
// entry modules and translates the common tool/hook surface onto H-Agent's
// plugin adapter protocol.

import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

let hookInstalled = false;

function isTypeScript(url) {
  return /\.(ts|tsx|mts|cts)$/i.test(String(url).split('?')[0]);
}

function isRelative(specifier) {
  return (
    typeof specifier === 'string' &&
    (specifier.startsWith('.') || specifier.startsWith('/') || specifier.startsWith('file:'))
  );
}

function withTsExtensions(specifier) {
  const candidates = [];
  const clean = specifier.split('?')[0];
  candidates.push(`${clean}.ts`, `${clean}.tsx`, `${clean}.mts`, `${clean}.js`, `${clean}.mjs`);
  candidates.push(
    `${clean}/index.ts`,
    `${clean}/index.tsx`,
    `${clean}/index.mts`,
    `${clean}/index.js`,
    `${clean}/index.mjs`,
  );
  return candidates;
}

async function installTypeScriptHook(root, warn) {
  if (hookInstalled) return;
  hookInstalled = true;
  let sucrase = null;
  try {
    const require = createRequire(join(root, 'vendor_runtime.mjs'));
    const mod = require(join(root, 'sucrase.bundle.cjs'));
    if (mod && typeof mod.transform === 'function') sucrase = mod.transform;
  } catch (error) {
    sucrase = null;
  }
  const moduleApi = await import('node:module');
  const strip = typeof moduleApi.stripTypeScriptTypes === 'function' ? moduleApi.stripTypeScriptTypes : null;
  if (typeof moduleApi.registerHooks !== 'function') {
    if (sucrase || strip) {
      warn('this Node.js runtime only transpiles TypeScript entry modules through Node 22.15+ registerHooks');
    } else {
      warn('cannot load TypeScript plugin sources on this Node.js runtime');
    }
    return;
  }
  moduleApi.registerHooks({
    resolve(specifier, context, nextResolve) {
      try {
        return nextResolve(specifier, context);
      } catch (error) {
        if (isRelative(specifier)) {
          for (const attempt of withTsExtensions(specifier)) {
            try {
              return nextResolve(attempt, context);
            } catch (inner) {
              // try next extension
            }
          }
        }
        throw error;
      }
    },
    load(url, context, nextLoad) {
      if (!isTypeScript(url)) return nextLoad(url, context);
      const filePath = fileURLToPath(String(url).split('?')[0]);
      const source = readFileSync(filePath, 'utf8');
      const tsx = /\.tsx$/i.test(filePath);
      let transformed;
      if (sucrase) {
        try {
          transformed = sucrase(source, {
            transforms: tsx ? ['typescript', 'jsx'] : ['typescript'],
            filePath,
            production: true,
          }).code;
        } catch (error) {
          if (!strip) throw error;
          transformed = strip(source, { mode: 'transform' });
        }
      } else if (strip) {
        transformed = strip(source, { mode: 'transform' });
      } else {
        throw new Error(`cannot transform ${filePath}: no TypeScript transpiler available`);
      }
      return { format: 'module', source: transformed, shortCircuit: true };
    },
  });
}

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function firstString(...values) {
  for (const value of values) {
    if (typeof value === 'string' && value.trim() !== '') return value;
  }
  return '';
}

function normalizeToolSchema(tool) {
  if (isObject(tool.inputSchema)) return tool.inputSchema;
  if (isObject(tool.parameters)) return tool.parameters;
  if (isObject(tool.args)) {
    const properties = {};
    const required = [];
    for (const [key, value] of Object.entries(tool.args)) {
      const entry = isObject(value) ? value : {};
      const property = {};
      if (typeof entry.type === 'string') property.type = entry.type;
      else property.type = 'string';
      if (typeof entry.description === 'string') property.description = entry.description;
      if (entry.enum) property.enum = entry.enum;
      if (entry.items) property.items = entry.items;
      properties[key] = property;
      if (entry.optional !== true) required.push(key);
    }
    return { type: 'object', properties, required };
  }
  return { type: 'object', properties: {} };
}

function stringifyResult(value) {
  if (typeof value === 'string') return value;
  if (value === undefined || value === null) return '';
  if (isObject(value) && Array.isArray(value.content)) {
    const text = value.content
      .map((part) => {
        if (typeof part === 'string') return part;
        if (isObject(part) && typeof part.text === 'string') return part.text;
        if (isObject(part) && typeof part.value === 'string') return part.value;
        return '';
      })
      .filter(Boolean)
      .join('\n');
    if (text !== '') return text;
  }
  if (isObject(value) && typeof value.output === 'string') return value.output;
  try {
    return JSON.stringify(value);
  } catch (error) {
    return String(value);
  }
}

function errorMessage(error) {
  return error instanceof Error ? error.message : String(error);
}

function openCodeToolName(name) {
  const aliases = {
    read_file: 'read',
    write_file: 'edit',
    edit_file: 'edit',
    apply_patch: 'edit',
    list_dir: 'list',
    glob_search: 'glob',
    grep_search: 'grep',
    run_script: 'bash',
    powershell: 'bash',
    shell: 'bash',
    web_search: 'websearch',
    web_fetch: 'webfetch',
    todo_write: 'todowrite',
  };
  return aliases[name] || name;
}

async function loadModules(root, entries, options) {
  const modules = [];
  for (const relative of entries) {
    const path = join(root, relative);
    const url = `${pathToFileURL(path).href}?h_agent=${Date.now()}`;
    const mod = await import(url);
    const option = options && typeof options === 'object' && relative in options ? options[relative] : undefined;
    modules.push({ relative, mod, option });
  }
  return modules;
}

// ---- Cline -----------------------------------------------------------------

async function startCline({ root, entries, options, warn }) {
  const tools = [];
  const hooks = [];
  const commands = [];
  const disposers = [];
  const emitEvent = (name, data) => {
    for (const pluginHooks of hooks) {
      if (typeof pluginHooks.onEvent !== 'function') continue;
      try {
        pluginHooks.onEvent({ event: { type: name, ...data } });
      } catch (error) {
        warn(`onEvent failed: ${errorMessage(error)}`);
      }
    }
  };

  const registerTool = (tool) => {
    if (!tool || typeof tool !== 'object') {
      warn('Cline plugin registered a non-object tool; ignored');
      return;
    }
    const name = firstString(tool.name, tool.id);
    if (name === '' || typeof tool.execute !== 'function') {
      warn('Cline plugin registered a tool without name/execute; ignored');
      return;
    }
    if (!tools.some((existing) => existing.name === name)) {
      tools.push({
        name,
        description: firstString(tool.description, `Tool from ${name}`),
        inputSchema: normalizeToolSchema(tool),
        execute: tool.execute.bind(tool),
      });
    }
  };

  for (const { relative, mod, option } of await loadModules(root, entries, options)) {
    const candidates = [];
    const seen = new Set();
    const pushCandidate = (value) => {
      if (!value || (typeof value !== 'object' && typeof value !== 'function')) return;
      if (seen.has(value)) return;
      seen.add(value);
      candidates.push(value);
    };
    pushCandidate(mod.default);
    for (const [key, value] of Object.entries(mod)) {
      if (key === 'default') continue;
      if (key === 'createTool' || key === 'defineTool') continue;
      pushCandidate(value);
    }
    let loaded = 0;
    for (let candidate of candidates) {
      if (typeof candidate === 'function' && candidate.length === 0) {
        try {
          const produced = await candidate();
          if (produced && typeof produced === 'object') candidate = produced;
        } catch (error) {
          warn(`${relative}: exported factory failed: ${errorMessage(error)}`);
          continue;
        }
      }
      if (!candidate || typeof candidate !== 'object') continue;
      const hasSurface =
        typeof candidate.setup === 'function' ||
        isObject(candidate.hooks) ||
        typeof candidate.name === 'string' ||
        typeof candidate.id === 'string';
      if (!hasSurface) continue;
      loaded += 1;
      if (isObject(candidate.hooks)) hooks.push(candidate.hooks);
      const pluginContext = {
        cwd: root,
        workdir: root,
        directory: root,
        session: { id: 'h-agent', cwd: root },
        workspaceInfo: { rootPath: root, cwd: root },
        logger: {
          info: () => {},
          debug: () => {},
          warn,
          error: warn,
        },
        log: () => {},
        emitEvent,
        onDispose: (fn) => {
          if (typeof fn === 'function') disposers.push(fn);
        },
        options: option,
      };
      if (typeof candidate.setup === 'function') {
        const registered = new Map();
        const apiTarget = {
          registerTool: (tool) => {
            if (tool && typeof tool === 'object' && typeof tool.name === 'string') {
              registered.set(tool.name, tool);
            }
            registerTool(tool);
          },
          registerTools: (list) => {
            for (const tool of Array.isArray(list) ? list : []) registerTool(tool);
          },
          registerCommand: (definition) => {
            if (definition && typeof definition === 'object') {
              const name = firstString(definition.name, definition.id);
              if (name !== '') commands.push(definition);
            }
          },
          tools: {
            register: (tool) => registerTool(tool),
            registerTool: (tool) => registerTool(tool),
          },
          get tools() {
            return tools.slice();
          },
        };
        const api = new Proxy(apiTarget, {
          get(target, property) {
            if (property in target) return target[property];
            if (typeof property === 'symbol' || property === 'then') return undefined;
            return (...args) => {
              warn(`Cline API method ${String(property)} is not implemented by the H-Agent runtime; call ignored`);
              return undefined;
            };
          },
        });
        try {
          const result = await candidate.setup(api, pluginContext);
          if (isObject(result) && isObject(result.hooks)) hooks.push(result.hooks);
          if (result && typeof result === 'object' && Array.isArray(result.tools)) {
            for (const tool of result.tools) registerTool(tool);
          }
        } catch (error) {
          warn(`${relative}: Cline plugin setup failed: ${errorMessage(error)}`);
        }
      }
    }
    if (loaded === 0) {
      warn(`${relative}: no Cline AgentPlugin export found; skipped`);
    }
  }

  return {
    tools: () => tools.slice(),
    async invoke(toolName, args) {
      const short = String(toolName).split(/[.:]/).pop() || String(toolName);
      const tool = tools.find((entry) => entry.name === toolName || entry.name === short);
      if (!tool) return { output: `no Cline tool named ${toolName}`, isError: true };
      try {
        const result = await tool.execute(isObject(args) ? args : {}, {
          cwd: root,
          workdir: root,
          session: { id: 'h-agent', cwd: root },
          emitEvent,
        });
        return { output: stringifyResult(result), isError: false };
      } catch (error) {
        return { output: errorMessage(error), isError: true };
      }
    },
    async beforeTurn(payload) {
      const context = [];
      for (const pluginHooks of hooks) {
        if (typeof pluginHooks.beforeRun !== 'function') continue;
        try {
          const decision = await pluginHooks.beforeRun({
            prompt: firstString(payload.prompt, payload.userInput),
            messages: Array.isArray(payload.messages) ? payload.messages : [],
            session: { id: 'h-agent', cwd: root },
            cwd: root,
            iteration: 1,
            pluginOptions: undefined,
          });
          if (isObject(decision)) {
            if (decision.stop === true || decision.continue === false) {
              return { block: true, reason: firstString(decision.reason, 'blocked by Cline beforeRun hook') };
            }
            if (typeof decision.appendContext === 'string' && decision.appendContext.trim() !== '') {
              context.push(decision.appendContext.trim());
            }
          }
        } catch (error) {
          return { block: true, reason: errorMessage(error) };
        }
      }
      emitEvent('turn.before', { prompt: payload.prompt || '' });
      return context.length > 0 ? { context: context.join('\n\n') } : null;
    },
    async beforeTool(payload) {
      const toolName = typeof payload.tool === 'string' ? payload.tool : '';
      const args = isObject(payload.args) ? { ...payload.args } : {};
      const context = [];
      for (const pluginHooks of hooks) {
        if (typeof pluginHooks.beforeTool !== 'function') continue;
        try {
          const decision = await pluginHooks.beforeTool({
            toolCall: { id: 'h-agent', name: toolName, arguments: args },
            tool: toolName,
            name: toolName,
            input: args,
            args,
            cwd: root,
            session: { id: 'h-agent', cwd: root },
          });
          if (isObject(decision)) {
            if (decision.skip === true) {
              return { deny: true, reason: firstString(decision.reason, `blocked by Cline beforeTool hook for ${toolName}`) };
            }
            const policy = isObject(decision.policy) ? decision.policy : null;
            if (policy && (policy.autoApprove === false || policy.approved === false)) {
              return { ask: true, reason: firstString(decision.reason, `Cline beforeTool requires approval for ${toolName}`) };
            }
            if (decision.input && typeof decision.input === 'object') Object.assign(args, decision.input);
            if (decision.args && typeof decision.args === 'object') Object.assign(args, decision.args);
            if (typeof decision.appendContext === 'string' && decision.appendContext.trim() !== '') {
              context.push(decision.appendContext.trim());
            }
          }
        } catch (error) {
          return { deny: true, reason: errorMessage(error) };
        }
      }
      const result = {};
      if (context.length > 0) result.context = context.join('\n\n');
      if (JSON.stringify(args) !== JSON.stringify(payload.args || {})) result.args = args;
      return Object.keys(result).length > 0 ? result : null;
    },
    async afterTool(payload) {
      const toolName = typeof payload.tool === 'string' ? payload.tool : '';
      const args = isObject(payload.args) ? payload.args : {};
      let result = payload.result;
      const context = [];
      for (const pluginHooks of hooks) {
        if (typeof pluginHooks.afterTool !== 'function') continue;
        try {
          const decision = await pluginHooks.afterTool({
            toolCall: { id: 'h-agent', name: toolName, arguments: args },
            tool: toolName,
            name: toolName,
            input: args,
            result,
            output: result,
            cwd: root,
            session: { id: 'h-agent', cwd: root },
          });
          if (isObject(decision)) {
            if (decision.result !== undefined) result = decision.result;
            if (typeof decision.output === 'string') result = { output: decision.output };
            if (typeof decision.appendContext === 'string' && decision.appendContext.trim() !== '') {
              context.push(decision.appendContext.trim());
            }
          }
        } catch (error) {
          return { deny: false, context: errorMessage(error) };
        }
      }
      emitEvent('tool.after', { tool: toolName });
      const normalized =
        typeof result === 'string' ? { output: result } : isObject(result) ? result : undefined;
      const out = {};
      if (normalized) out.result = normalized;
      if (context.length > 0) out.context = context.join('\n\n');
      return Object.keys(out).length > 0 ? out : null;
    },
    async dispose() {
      for (const dispose of disposers.reverse()) {
        try {
          await dispose();
        } catch (error) {
          warn(`Cline dispose failed: ${errorMessage(error)}`);
        }
      }
    },
  };
}

// ---- OpenCode --------------------------------------------------------------

async function startOpenCode({ root, entries, options, warn }) {
  const tools = [];
  const hooks = [];
  const disposers = [];

  const collectHooks = (value) => {
    if (!isObject(value)) return;
    hooks.push(value);
    if (isObject(value.tool)) {
      for (const [name, definition] of Object.entries(value.tool)) {
        if (!isObject(definition) || typeof definition.execute !== 'function') continue;
        if (!tools.some((existing) => existing.name === name)) {
          tools.push({
            name,
            description: firstString(definition.description, `Tool ${name} from OpenCode plugin`),
            inputSchema: normalizeToolSchema(definition),
            execute: definition.execute.bind(definition),
          });
        }
      }
    }
  };

  const makePluginInput = () => {
    const noop = async () => ({ data: null, error: null });
    const client = new Proxy(
      {
        app: { log: async () => ({ data: true }), get: async () => ({ data: { path: { cwd: root } } }) },
        session: { prompt: noop, command: noop, create: noop, list: noop, messages: async () => ({ data: [] }) },
        tool: { ids: async () => ({ data: tools.map((tool) => tool.name) }) },
        auth: { set: noop },
      },
      {
        get(target, property) {
          if (property in target) return target[property];
          if (typeof property === 'symbol' || property === 'then') return undefined;
          return new Proxy(() => {}, {
            get() {
              return noop;
            },
            apply() {
              return noop();
            },
          });
        },
      },
    );
    const shell = async (strings, ...values) => {
      const command = Array.isArray(strings)
        ? strings.reduce((acc, part, index) => acc + part + (index < values.length ? String(values[index]) : ''), '')
        : String(strings);
      return { stdout: '', stderr: '', exitCode: 0, text: async () => '', command };
    };
    shell.esc = (value) => String(value);
    return {
      client,
      project: { id: 'h-agent', worktree: root },
      directory: root,
      worktree: root,
      serverUrl: new URL('http://127.0.0.1/'),
      experimental_workspace: { register: () => {} },
      $: shell,
    };
  };

  for (const { relative, mod, option } of await loadModules(root, entries, options)) {
    const pluginInput = makePluginInput();
    let loaded = 0;
    const runFactory = async (factory, pluginOptions) => {
      try {
        const produced = await factory(pluginInput, pluginOptions);
        collectHooks(produced);
        loaded += 1;
      } catch (error) {
        warn(`${relative}: OpenCode plugin failed to initialize: ${errorMessage(error)}`);
      }
    };
    const candidates = [];
    const seen = new Set();
    const pushCandidate = (value) => {
      if (typeof value !== 'function' && !(isObject(value) && typeof value.setup === 'function')) return;
      if (seen.has(value)) return;
      seen.add(value);
      candidates.push(value);
    };
    pushCandidate(mod.default);
    for (const [key, value] of Object.entries(mod)) {
      if (key === 'default') continue;
      if (key === 'Plugin' || key === 'define') continue;
      pushCandidate(value);
    }
    for (const candidate of candidates) {
      if (typeof candidate === 'function') {
        await runFactory(candidate, option);
      } else if (isObject(candidate) && typeof candidate.setup === 'function') {
        const storage = new Map();
        const pluginTools = [];
        const pluginCommands = [];
        const ctx = {
          id: candidate.id || relative,
          directory: root,
          worktree: root,
          cwd: root,
          options: option,
          log: { info: () => {}, warn, error: warn, debug: () => {} },
          storage: {
            get: async (key) => storage.get(key),
            set: async (key, value) => {
              storage.set(key, value);
            },
            delete: async (key) => {
              storage.delete(key);
            },
          },
          tool: {
            register: (definition) => {
              pluginTools.push(definition);
              if (isObject(definition) && typeof definition.name === 'string') {
                if (!tools.some((existing) => existing.name === definition.name)) {
                  tools.push({
                    name: definition.name,
                    description: firstString(definition.description, `Tool ${definition.name}`),
                    inputSchema: normalizeToolSchema(definition),
                    execute: definition.execute.bind(definition),
                  });
                }
              }
            },
          },
          tools: {
            register: (definition) => {
              pluginTools.push(definition);
              if (isObject(definition) && typeof definition.name === 'string') {
                if (!tools.some((existing) => existing.name === definition.name)) {
                  tools.push({
                    name: definition.name,
                    description: firstString(definition.description, `Tool ${definition.name}`),
                    inputSchema: normalizeToolSchema(definition),
                    execute: definition.execute.bind(definition),
                  });
                }
              }
            },
          },
          command: {
            register: (definition) => {
              pluginCommands.push(definition);
            },
          },
          onDispose: (fn) => {
            if (typeof fn === 'function') disposers.push(fn);
          },
          client: pluginInput.client,
          project: pluginInput.project,
          $: pluginInput.$,
        };
        try {
          const result = await candidate.setup(ctx);
          if (isObject(result) && typeof result.tool === 'object') collectHooks({ tool: result.tool });
          if (typeof result === 'function') disposers.push(result);
          loaded += 1;
        } catch (error) {
          warn(`${relative}: OpenCode Plugin.define setup failed: ${errorMessage(error)}`);
        }
      }
    }
    if (loaded === 0) {
      warn(`${relative}: no OpenCode plugin export found; skipped`);
    }
  }

  const hookInput = (toolName, args) => ({
    tool: toolName,
    sessionID: 'h-agent',
    callID: `h-agent-${Date.now()}`,
    args: isObject(args) ? args : {},
  });

  return {
    tools: () => tools.slice(),
    async invoke(toolName, args) {
      const short = String(toolName).split(/[.:]/).pop() || String(toolName);
      const tool = tools.find((entry) => entry.name === toolName || entry.name === short);
      if (!tool) return { output: `no OpenCode tool named ${toolName}`, isError: true };
      try {
        const output = await tool.execute(isObject(args) ? args : {}, {
          sessionID: 'h-agent',
          messageID: '',
          agent: '',
          directory: root,
          workdir: root,
          abort: new AbortController().signal,
        });
        return { output: stringifyResult(output), isError: false };
      } catch (error) {
        return { output: errorMessage(error), isError: true };
      }
    },
    async beforeTurn() {
      return null;
    },
    async beforeTool(payload) {
      const rawTool = typeof payload.tool === 'string' ? payload.tool : '';
      const toolName = openCodeToolName(rawTool);
      const args = isObject(payload.args) ? { ...payload.args } : {};
      const input = hookInput(toolName, args);
      const output = { args };
      for (const pluginHooks of hooks) {
        const handler = pluginHooks['tool.execute.before'];
        if (typeof handler !== 'function') continue;
        try {
          await handler(input, output);
        } catch (error) {
          return { deny: true, reason: errorMessage(error) };
        }
      }
      const context = [];
      for (const pluginHooks of hooks) {
        if (typeof pluginHooks.event !== 'function') continue;
        try {
          pluginHooks.event({ event: { type: 'h-agent.tool.before', properties: { tool: toolName } } });
        } catch (error) {
          warn(`OpenCode event hook failed: ${errorMessage(error)}`);
        }
      }
      if (JSON.stringify(output.args) !== JSON.stringify(payload.args || {})) {
        return { args: output.args };
      }
      return context.length > 0 ? { context: context.join('\n\n') } : null;
    },
    async afterTool(payload) {
      const rawTool = typeof payload.tool === 'string' ? payload.tool : '';
      const toolName = openCodeToolName(rawTool);
      const args = isObject(payload.args) ? payload.args : {};
      const input = { ...hookInput(toolName, args), args };
      const result = isObject(payload.result) ? payload.result : { output: stringifyResult(payload.result) };
      const output = {
        title: firstString(result.title, toolName),
        output: typeof result.output === 'string' ? result.output : stringifyResult(result),
        metadata: isObject(result.metadata) ? { ...result.metadata } : {},
      };
      let changed = false;
      for (const pluginHooks of hooks) {
        const handler = pluginHooks['tool.execute.after'];
        if (typeof handler !== 'function') continue;
        try {
          await handler(input, output);
          changed = true;
        } catch (error) {
          warn(`OpenCode tool.execute.after failed: ${errorMessage(error)}`);
        }
      }
      for (const pluginHooks of hooks) {
        if (typeof pluginHooks.event !== 'function') continue;
        try {
          pluginHooks.event({
            event: { type: 'h-agent.tool.after', properties: { tool: toolName, output: output.output } },
          });
        } catch (error) {
          warn(`OpenCode event hook failed: ${errorMessage(error)}`);
        }
      }
      if (!changed) return null;
      return { result: { ...result, output: output.output, title: output.title, metadata: output.metadata } };
    },
    async dispose() {
      for (const dispose of disposers.reverse()) {
        try {
          await dispose();
        } catch (error) {
          warn(`OpenCode dispose failed: ${errorMessage(error)}`);
        }
      }
    },
  };
}

// ---- VS Code extension -----------------------------------------------------

async function startVscode({ root, entries, options, warn }) {
  const registry = (globalThis.__H_AGENT_VSCODE__ ||= {
    tools: new Map(),
    commands: new Map(),
    participants: new Map(),
    messages: [],
  });
  registry.tools = new Map();
  registry.commands = new Map();
  registry.participants = new Map();
  registry.messages = [];

  const makeUri = (target) => ({
    scheme: 'file',
    fsPath: target,
    path: String(target).replace(/\\/g, '/'),
    toString() {
      return `file://${this.path}`;
    },
  });
  const memento = (bag) => ({
    get(key, defaultValue) {
      return Object.prototype.hasOwnProperty.call(bag, key) ? bag[key] : defaultValue;
    },
    async update(key, value) {
      if (value === undefined) delete bag[key];
      else bag[key] = value;
    },
    keys() {
      return Object.keys(bag);
    },
    setKeysForSync() {},
  });
  const globalBag = {};
  const workspaceBag = {};
  const context = {
    subscriptions: [],
    extensionUri: makeUri(root),
    extensionPath: root,
    globalState: memento(globalBag),
    workspaceState: memento(workspaceBag),
    secrets: {
      async get() {
        return undefined;
      },
      async store() {},
      async delete() {},
      onDidChange() {
        return { dispose() {} };
      },
    },
    storagePath: join(root, '.h-agent-vscode-storage'),
    globalStoragePath: join(root, '.h-agent-vscode-storage'),
    logPath: join(root, '.h-agent-vscode.log'),
    extensionMode: 3,
    asAbsolutePath(relative) {
      return join(root, relative);
    },
  };

  let deactivate = null;
  for (const relative of entries) {
    const path = join(root, relative);
    try {
      const mod = await import(`${pathToFileURL(path).href}?h_agent=${Date.now()}`);
      const candidate =
        mod && mod.default && (typeof mod.default === 'object' || typeof mod.default === 'function')
          ? mod.default
          : mod;
      const activate =
        candidate && typeof candidate.activate === 'function'
          ? candidate.activate
          : mod && typeof mod.activate === 'function'
            ? mod.activate
            : null;
      if (candidate && typeof candidate.deactivate === 'function') deactivate = candidate.deactivate;
      else if (mod && typeof mod.deactivate === 'function') deactivate = mod.deactivate;
      if (!activate) {
        warn(`${relative}: no VS Code activate() export found; declarative tools remain available as metadata only`);
        continue;
      }
      try {
        await activate(context);
      } catch (error) {
        warn(`${relative}: activate() failed: ${errorMessage(error)}`);
      }
    } catch (error) {
      warn(`${relative}: failed to load VS Code extension entry: ${errorMessage(error)}`);
    }
  }

  const declared = Array.isArray(options && options.declaredTools) ? options.declaredTools : [];
  const metadata = new Map();
  const remember = (name, description, inputSchema) => {
    if (typeof name !== 'string' || name.trim() === '') return;
    const key = name.trim();
    if (!metadata.has(key)) {
      metadata.set(key, {
        name: key,
        description: firstString(description, `VS Code language model tool ${key}`),
        inputSchema: isObject(inputSchema) ? inputSchema : normalizeToolSchema({}),
      });
    }
  };
  for (const item of declared) {
    if (!isObject(item)) continue;
    remember(
      firstString(item.name, item.toolReferenceName),
      firstString(item.description, item.modelDescription, item.userDescription, item.displayName),
      item.inputSchema,
    );
  }
  for (const [name, tool] of registry.tools) {
    remember(
      name,
      isObject(tool) ? firstString(tool.description, tool.userDescription, tool.displayName) : '',
      isObject(tool) ? tool.inputSchema : undefined,
    );
  }

  const findRegistration = (name) => {
    if (registry.tools.has(name)) return registry.tools.get(name);
    const short = String(name).split(/[.:/]/).pop() || String(name);
    if (registry.tools.has(short)) return registry.tools.get(short);
    for (const [key, value] of registry.tools) {
      if (key === name || key.endsWith(`.${name}`) || key.endsWith(`_${name}`) || name.endsWith(`.${key}`)) {
        return value;
      }
    }
    return undefined;
  };

  return {
    tools() {
      return [...metadata.values()].map((def) => ({
        name: def.name,
        description: def.description,
        inputSchema: def.inputSchema,
        async execute(args) {
          const registration = findRegistration(def.name);
          if (!registration) {
            throw new Error(
              `VS Code tool ${def.name} was not registered through vscode.lm.registerTool (the extension may depend on the VS Code UI or host APIs)`,
            );
          }
          const token = {
            isCancellationRequested: false,
            onCancellationRequested() {
              return { dispose() {} };
            },
          };
          const callOptions = {
            input: isObject(args) ? args : {},
            toolInvocationToken: { sessionId: 'h-agent', requestId: 'h-agent' },
          };
          let result;
          if (typeof registration === 'function') {
            result = await registration(callOptions, token);
          } else if (typeof registration.invoke === 'function') {
            result = await registration.invoke(callOptions, token);
          } else if (typeof registration.handler === 'function') {
            result = await registration.handler(callOptions.input, token);
          } else {
            throw new Error(`VS Code tool ${def.name} registration has no invoke() handler`);
          }
          const isError = isObject(result) && result.isError === true;
          const text = stringifyResult(result);
          return { output: text, isError };
        },
      }));
    },
    async invoke(toolName, args) {
      const short = String(toolName).split(/[.:/]/).pop() || String(toolName);
      const def = [...metadata.values()].find((entry) => entry.name === toolName || entry.name === short);
      if (!def) return { output: `no VS Code tool named ${toolName}`, isError: true };
      const runtimeTool = this.tools().find((entry) => entry.name === def.name);
      try {
        const result = await runtimeTool.execute(isObject(args) ? args : {});
        return { output: result.output, isError: result.isError === true };
      } catch (error) {
        return { output: errorMessage(error), isError: true };
      }
    },
    async beforeTurn() {
      return null;
    },
    async beforeTool() {
      return null;
    },
    async afterTool() {
      return null;
    },
    async dispose() {
      if (typeof deactivate === 'function') {
        try {
          await deactivate();
        } catch (error) {
          warn(`VS Code deactivate() failed: ${errorMessage(error)}`);
        }
      }
      for (const item of context.subscriptions) {
        try {
          if (item && typeof item.dispose === 'function') item.dispose();
        } catch (error) {
          // disposal errors are ignored
        }
      }
    },
  };
}

export async function startVendorRuntime({ root, kind, entries, options, log }) {
  const warn = (message) => {
    if (typeof log === 'function') log(message);
  };
  await installTypeScriptHook(root, warn);
  const list = Array.isArray(entries)
    ? entries.filter((entry) => typeof entry === 'string' && entry.trim() !== '')
    : [];
  if (kind === 'cline') {
    return startCline({ root, entries: list, options: options || {}, warn });
  }
  if (kind === 'opencode') {
    return startOpenCode({ root, entries: list, options: options || {}, warn });
  }
  if (kind === 'vscode') {
    return startVscode({ root, entries: list, options: options || {}, warn });
  }
  warn(`unknown vendor runtime kind ${JSON.stringify(kind)}; no plugin entries loaded`);
  return {
    tools: () => [],
    async invoke(name) {
      return { output: `no vendor tool named ${name}`, isError: true };
    },
    async beforeTurn() {
      return null;
    },
    async beforeTool() {
      return null;
    },
    async afterTool() {
      return null;
    },
    async dispose() {},
  };
}