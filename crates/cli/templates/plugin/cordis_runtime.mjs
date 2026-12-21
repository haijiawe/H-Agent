// Out-of-process Cordis compatibility runtime for imported DSH plugins.
//
// H-Agent keeps its Rust kernel static and runs plugins as Node child
// processes speaking JSON-RPC. This file gives a DSH bundle's Cordis module a
// minimal host: ctx.tools.register, ctx.on/effect/guard, the tools/* and
// agent/pre-step waterfalls, and Schemastery-style config defaults. It is
// deliberately a compatibility subset, not a reimplementation of DSH's full
// in-process service graph.

import { existsSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function stringifyValue(value) {
  if (typeof value === 'string') return value;
  if (value === undefined) return '';
  try {
    return JSON.stringify(value, null, 2);
  } catch (error) {
    return String(value);
  }
}

function flattenContent(content) {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  const parts = [];
  for (const block of content) {
    if (typeof block === 'string') {
      parts.push(block);
    } else if (isObject(block)) {
      if (typeof block.text === 'string') parts.push(block.text);
      else if (typeof block.content === 'string') parts.push(block.content);
      else if (typeof block.output === 'string') parts.push(block.output);
    }
  }
  return parts.join('\n');
}

function schemaToJson(schema) {
  if (!schema) return { type: 'string' };
  if (typeof schema === 'function' && schema.__dshSchema) {
    const state = schema.__dshSchema;
    if (state.kind === 'object') {
      const properties = {};
      const required = [];
      for (const key of Object.keys(state.properties || {})) {
        const child = state.properties[key];
        properties[key] = schemaToJson(child);
        if (child && child.__dshSchema && child.__dshSchema.required) required.push(key);
      }
      const out = { type: 'object', properties };
      if (required.length > 0) out.required = required;
      return out;
    }
    if (state.kind === 'array') {
      return { type: 'array', items: state.items ? schemaToJson(state.items) : {} };
    }
    if (state.kind === 'any') return {};
    if (state.kind === 'const') return { const: state.defaultValue };
    if (state.kind === 'union') {
      return { anyOf: (state.list || []).map((item) => schemaToJson(item)) };
    }
    return { type: state.kind || 'string' };
  }
  if (typeof schema === 'string') {
    if (schema === 'string' || schema === 'number' || schema === 'integer' || schema === 'boolean') {
      return { type: schema };
    }
    if (schema === 'any' || schema === 'unknown') return {};
    return { type: 'string' };
  }
  if (isObject(schema)) {
    if (schema.__dshSchema) return schemaToJson(schema);
    const allowed = [
      'type',
      'description',
      'enum',
      'const',
      'default',
      'minimum',
      'maximum',
      'minLength',
      'maxLength',
      'pattern',
      'additionalProperties',
      'anyOf',
      'oneOf',
      'allOf',
    ];
    const out = {};
    for (const key of allowed) {
      if (Object.prototype.hasOwnProperty.call(schema, key)) out[key] = schema[key];
    }
    if (isObject(schema.properties)) {
      out.type = 'object';
      out.properties = {};
      const required = [];
      for (const [name, prop] of Object.entries(schema.properties)) {
        const spec = isObject(prop) ? Object.assign({}, prop) : prop;
        if (isObject(spec) && typeof spec.required === 'boolean') {
          if (spec.required) required.push(name);
          delete spec.required;
        }
        out.properties[name] = schemaToJson(spec);
      }
      if (Array.isArray(schema.required)) required.push(...schema.required.filter((name) => typeof name === 'string'));
      if (required.length > 0) out.required = [...new Set(required)];
    }
    if (schema.items !== undefined) out.items = schemaToJson(schema.items);
    if (!out.type && !out.anyOf && !out.oneOf && !out.allOf && !out.properties) {
      // `type` was absent in a plain property map: treat keys as `type`? no,
      // fall back to any object.
      return out;
    }
    return out;
  }
  return {};
}

function parametersToSchema(parameters) {
  if (!parameters) return { type: 'object', properties: {} };
  if (typeof parameters === 'function') return schemaToJson(parameters);
  if (!isObject(parameters)) return { type: 'object', properties: {} };
  // Already JSON Schema.
  if (
    parameters.type === 'object' ||
    isObject(parameters.properties) ||
    Array.isArray(parameters.required)
  ) {
    return schemaToJson(parameters);
  }
  // DSH's parameter map: `{ query: { type, description, required } }` or a map
  // of Schemastery schemas.
  const properties = {};
  const required = [];
  for (const [name, spec] of Object.entries(parameters)) {
    if (typeof spec === 'function' && spec.__dshSchema) {
      properties[name] = schemaToJson(spec);
      if (spec.__dshSchema.required) required.push(name);
      continue;
    }
    if (isObject(spec)) {
      const copy = Object.assign({}, spec);
      if (copy.required === true) required.push(name);
      delete copy.required;
      properties[name] = schemaToJson(copy);
      continue;
    }
    if (typeof spec === 'string') {
      properties[name] = schemaToJson(spec);
      continue;
    }
    properties[name] = {};
  }
  const out = { type: 'object', properties };
  if (required.length > 0) out.required = required;
  return out;
}

function normalizeToolResult(definition, result, args) {
  if (definition && definition.output && typeof definition.output.render === 'function') {
    try {
      const rendered = definition.output.render(result, args);
      if (typeof rendered === 'string') return rendered;
    } catch (error) {
      // fall through to the generic normalizers
    }
  }
  if (typeof result === 'string') return result;
  if (result === undefined || result === null) return '';
  if (isObject(result)) {
    if (Array.isArray(result.content)) {
      const text = flattenContent(result.content);
      if (text !== '') return text;
    }
    if (typeof result.content === 'string') return result.content;
    if (typeof result.output === 'string') return result.output;
    if (typeof result.text === 'string') return result.text;
    if (Object.prototype.hasOwnProperty.call(result, 'value')) {
      return stringifyValue(result.value);
    }
    if (result.isError === true && typeof result.message === 'string') return result.message;
  }
  return stringifyValue(result);
}

function normalizeConfig(plugin, rawConfig) {
  const schema = plugin && (plugin.Config || (plugin.default && plugin.default.Config));
  if (typeof schema === 'function') {
    try {
      const resolved = schema(rawConfig === undefined ? {} : rawConfig);
      if (resolved !== undefined) return resolved;
    } catch (error) {
      // Keep the plugin loadable with the raw row config; real validation is
      // DSH's job and H-Agent does not block on a missing config default.
    }
  }
  return rawConfig === undefined ? {} : rawConfig;
}

export async function startCordis({ root, entries, log }) {
  const listeners = new Map();
  const guards = [];
  const disposers = [];
  const tools = new Map();
  const toolLog = [];
  let sequence = 0;
  const warn = (message) => {
    if (typeof log === 'function') log(message);
  };

  function addListener(event, listener, once) {
    if (!listeners.has(event)) listeners.set(event, []);
    const record = { listener, once: once === true };
    listeners.get(event).push(record);
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      const list = listeners.get(event);
      if (!list) return;
      const index = list.indexOf(record);
      if (index >= 0) list.splice(index, 1);
    };
  }

  function eventListeners(event) {
    return (listeners.get(event) || []).slice();
  }

  async function dispatchWaterfall(event, args, finalNext) {
    const list = eventListeners(event);
    const runFrom = async (start) => {
      for (let index = start; index < list.length; index += 1) {
        const record = list[index];
        if (record.once) {
          const all = listeners.get(event);
          const at = all ? all.indexOf(record) : -1;
          if (at >= 0) all.splice(at, 1);
        }
        let calledNext = false;
        let nextResult;
        const next = async () => {
          if (calledNext) return nextResult;
          calledNext = true;
          nextResult = await runFrom(index + 1);
          return nextResult;
        };
        const result = await record.listener(...args, next);
        if (result !== undefined) return result;
        if (calledNext) return nextResult;
        // A waterfall listener that returns undefined without calling next is
        // treated as delegating; avoiding a hang matters more than policing it.
        return runFrom(index + 1);
      }
      return finalNext();
    };
    return runFrom(0);
  }

  async function emitEvent(event, ...args) {
    for (const record of eventListeners(event)) {
      try {
        if (record.once) {
          const all = listeners.get(event);
          const at = all ? all.indexOf(record) : -1;
          if (at >= 0) all.splice(at, 1);
        }
        const result = record.listener(...args);
        if (result && typeof result.then === 'function') await result;
      } catch (error) {
        warn(`DSH event ${event} listener failed: ${error && error.message ? error.message : error}`);
      }
    }
  }

  function registerTool(entryId, definition, ctx, depth) {
    if (!definition || typeof definition !== 'object') {
      throw new TypeError('ctx.tools.register expects a tool definition object');
    }
    const localName = typeof definition.name === 'string' ? definition.name.trim() : '';
    if (localName === '') throw new TypeError('registered tool needs a name');
    if (typeof definition.execute !== 'function') {
      throw new TypeError(`registered tool ${localName} needs an execute function`);
    }
    if (tools.has(localName)) {
      throw new Error(`tool ${localName} is already registered in this adapter`);
    }
    const record = {
      name: localName,
      description:
        typeof definition.description === 'string' && definition.description.trim() !== ''
          ? definition.description
          : localName,
      inputSchema: parametersToSchema(definition.parameters),
      definition,
      entryId,
      ctx,
    };
    tools.set(localName, record);
    toolLog.push(localName);
    return () => {
      if (tools.get(localName) === record) tools.delete(localName);
    };
  }

  function createServices(entryId, getCtx, config, depth) {
    const logger = (scope) => {
      const prefix = scope ? `[dsh:${entryId}:${scope}]` : `[dsh:${entryId}]`;
      return {
        info: (...args) => warn(`${prefix} ${args.map(String).join(' ')}`),
        warn: (...args) => warn(`${prefix} ${args.map(String).join(' ')}`),
        error: (...args) => warn(`${prefix} ${args.map(String).join(' ')}`),
        debug: () => {},
      };
    };
    return {
      tools: {
        register: (definition) => registerTool(entryId, definition, getCtx(), depth),
        get: (name) => (tools.has(name) ? tools.get(name).definition : undefined),
        schemas: () => [...tools.values()].map((tool) => ({
          name: tool.name,
          description: tool.description,
          parameters: tool.inputSchema,
        })),
        guard: (guard) => {
          if (typeof guard !== 'function') return () => {};
          const record = { guard, entryId };
          guards.push(record);
          return () => {
            const index = guards.indexOf(record);
            if (index >= 0) guards.splice(index, 1);
          };
        },
        restrict: () => {
          warn(`[dsh:${entryId}] ctx.tools.restrict is not supported in H-Agent's adapter; ignored`);
          return () => {};
        },
        presentAs: () => {
          warn(`[dsh:${entryId}] ctx.tools.presentAs is not supported in H-Agent's adapter; ignored`);
          return () => {};
        },
      },
      workspace: {
        cwd: process.cwd(),
        root: process.cwd(),
        resolve: (...parts) => join(process.cwd(), ...parts),
      },
      config,
      settings: {
        get: (_key, fallback) => fallback,
        set: async () => {},
      },
      approval: {
        ask: async () => ({ kind: 'deny', reason: 'H-Agent adapter has no DSH approval prompt' }),
      },
      logger,
      console,
    };
  }

  function createContext(entryId, parent, services, depth) {
    const ctx = {
      effect(fn) {
        try {
          const result = fn();
          if (typeof result === 'function') {
            const dispose = result;
            disposers.push(dispose);
            return dispose;
          }
          if (result && typeof result.then === 'function') {
            const promise = result.then((resolved) => {
              if (typeof resolved === 'function') disposers.push(resolved);
            });
            // Do not block plugin apply on async setup, but consume rejections.
            promise.catch((error) => warn(`[dsh:${entryId}] async effect failed: ${error}`));
          }
        } catch (error) {
          warn(`[dsh:${entryId}] effect failed: ${error && error.message ? error.message : error}`);
        }
        return () => {};
      },
      on(event, listener, options) {
        if (typeof event !== 'string' || typeof listener !== 'function') return () => {};
        const once = isObject(options) && options.once === true;
        const dispose = addListener(event, listener, once);
        disposers.push(dispose);
        return dispose;
      },
      once(event, listener) {
        return ctx.on(event, listener, { once: true });
      },
      emit: (...args) => {
        const event = args.shift();
        return emitEvent(event, ...args);
      },
      waterfall: (event, ...args) => dispatchWaterfall(event, args, () => undefined),
      inject(deps, callback) {
        const list = Array.isArray(deps) ? deps : [deps];
        const missing = list.filter((dep) => !(dep in services));
        if (missing.length > 0) {
          warn(`[dsh:${entryId}] inject ${missing.join(', ')} is not provided by the H-Agent adapter`);
        }
        if (typeof callback === 'function') {
          try {
            return callback(ctx);
          } catch (error) {
            warn(`[dsh:${entryId}] inject callback failed: ${error && error.message ? error.message : error}`);
          }
        }
        return ctx;
      },
      plugin(plugin, config) {
        if (depth > 6) return () => {};
        const dispose = mountPlugin(entryId, plugin, config, ctx, services, depth + 1);
        if (typeof dispose === 'function') disposers.push(dispose);
        return dispose;
      },
      get(name) {
        return services[name];
      },
      provide(name, value) {
        services[name] = value;
        return () => {
          delete services[name];
        };
      },
    };
    Object.assign(ctx, services);
    if (parent) {
      // Support services provided by an enclosing plugin context.
      for (const [key, value] of Object.entries(parent)) {
        if (!(key in ctx)) ctx[key] = value;
      }
    }
    return new Proxy(ctx, {
      get(target, property, receiver) {
        if (property in target) return Reflect.get(target, property, receiver);
        if (typeof property === 'symbol') return undefined;
        return undefined;
      },
    });
  }

  function mountPlugin(entryId, plugin, rawConfig, parentCtx, parentServices, depth) {
    if (!plugin) return () => {};
    let target = plugin;
    let configSource = plugin;
    if (typeof plugin === 'object' && ('default' in plugin || 'apply' in plugin)) {
      if (typeof plugin.apply === 'function') {
        target = plugin;
      } else {
        target = plugin.default;
      }
    }
    const config = normalizeConfig(configSource, rawConfig);
    let ctxRef = null;
    const services = createServices(entryId, () => ctxRef, config, depth);
    if (target && typeof target.Config === 'function') {
      try {
        services.config = target.Config(config);
      } catch (error) {
        services.config = config;
      }
    }
    const ctx = createContext(entryId, parentCtx, parentServices ? parentServices : services, depth);
    Object.assign(ctx, services);
    ctxRef = ctx;
    const cleanup = [];
    const recordCleanup = (value) => {
      if (typeof value === 'function') cleanup.push(value);
    };
    if (target && typeof target.apply === 'function' && typeof target === 'object') {
      recordCleanup(target.apply(ctx, services.config));
      return () => {
        for (const fn of cleanup.reverse()) {
          try {
            fn();
          } catch (error) {
            warn(`[dsh:${entryId}] dispose failed: ${error && error.message ? error.message : error}`);
          }
        }
      };
    }
    if (typeof target === 'function') {
      const isClass = /^class\s/.test(Function.prototype.toString.call(target));
      if (isClass) {
        const instance = new target(ctx, services.config);
        if (instance && typeof instance.start === 'function') {
          try {
            recordCleanup(instance.start());
          } catch (error) {
            warn(`[dsh:${entryId}] service start failed: ${error && error.message ? error.message : error}`);
          }
        }
        if (instance && typeof instance.apply === 'function') {
          recordCleanup(instance.apply(ctx, services.config));
        }
        return () => {
          if (instance && typeof instance.stop === 'function') {
            try {
              instance.stop();
            } catch (error) {
              // ignore teardown failure
            }
          }
          for (const fn of cleanup.reverse()) {
            try {
              fn();
            } catch (error) {
              // ignore
            }
          }
        };
      }
      const result = target(ctx, services.config);
      recordCleanup(result);
      return () => {
        for (const fn of cleanup.reverse()) {
          try {
            fn();
          } catch (error) {
            // ignore
          }
        }
      };
    }
    warn(`[dsh:${entryId}] module does not export an apply function or default plugin function`);
    return () => {};
  }

  async function mountEntry(entry, index) {
    const entryId =
      typeof entry.id === 'string' && entry.id !== '' ? entry.id : `entry-${index + 1}`;
    const relative = typeof entry.path === 'string' ? entry.path : '';
    if (relative === '') {
      warn(`[dsh:${entryId}] runtime entry has no module path; skipped`);
      return;
    }
    const absolute = join(root, relative);
    if (!existsSync(absolute) || !statSync(absolute).isFile()) {
      warn(`[dsh:${entryId}] module ${relative} does not exist; skipped`);
      return;
    }
    const inject = [];
    const before = toolLog.length;
    try {
      const url = pathToFileURL(absolute).href;
      const mod = await import(url);
      if (Array.isArray(mod.inject)) inject.push(...mod.inject);
      const pluginForConfig =
        mod && typeof mod.apply === 'function'
          ? mod
          : mod && mod.default && typeof mod.default === 'object'
            ? mod.default
            : mod;
      const config = normalizeConfig(pluginForConfig, entry.config);
      let ctxRef = null;
      const services = createServices(entryId, () => ctxRef, config, 0);
      if (typeof mod.Config === 'function') {
        try {
          services.config = mod.Config(config);
        } catch (error) {
          services.config = config;
        }
      }
      const supported = new Set(['tools', 'workspace', 'config', 'settings', 'approval', 'logger', 'console']);
      for (const dep of inject) {
        if (typeof dep === 'string' && !supported.has(dep)) {
          warn(`[dsh:${entryId}] injected service ${dep} is not provided by the H-Agent adapter`);
        }
      }
      const ctx = createContext(entryId, undefined, services, 0);
      ctxRef = ctx;
      let mounted = null;
      if (typeof mod.apply === 'function') {
        recordPluginDisposer(entryId, mod.apply(ctx, services.config));
        mounted = mod;
      } else {
        const plugin =
          mod.default && typeof mod.default === 'object' && typeof mod.default.apply === 'function'
            ? mod.default
            : mod;
        mounted = mountPlugin(entryId, plugin, entry.config, undefined, services, 0);
        if (typeof mounted === 'function') disposers.push(mounted);
      }
      if (mounted && typeof mounted.Config === 'function' && typeof mod.apply !== 'function') {
        // Config was already normalized in mountPlugin; nothing to do.
      }
    } catch (error) {
      const message = error && error.message ? error.message : String(error);
      warn(`[dsh:${entryId}] failed to load ${relative}: ${message}`);
    }
    const registered = toolLog.slice(before);
    if (registered.length > 0) {
      warn(`[dsh:${entryId}] loaded ${registered.length} tool(s): ${registered.join(', ')}`);
    }
  }

  function recordPluginDisposer(entryId, value) {
    if (typeof value === 'function') {
      disposers.push(value);
      return;
    }
    if (value && typeof value.then === 'function') {
      value.then(
        (resolved) => {
          if (typeof resolved === 'function') disposers.push(resolved);
        },
        (error) => warn(`[dsh:${entryId}] async plugin failed: ${error && error.message ? error.message : error}`),
      );
    }
  }

  for (let index = 0; index < (Array.isArray(entries) ? entries.length : 0); index += 1) {
    await mountEntry(entries[index], index);
  }

  function toolNamesFor(payload) {
    const full = typeof payload.tool === 'string' ? payload.tool : '';
    const short = full.split(/[.:]/).pop() || full;
    const tool = tools.get(full) || tools.get(short);
    return { full, short, tool };
  }

  function makeExec(payload, tool) {
    const args = isObject(payload.args) ? payload.args : {};
    return {
      name: tool ? tool.name : typeof payload.tool === 'string' ? payload.tool : '',
      tool: typeof payload.tool === 'string' ? payload.tool : '',
      arguments: args,
      args,
      callId: typeof payload.callId === 'string' ? payload.callId : '',
      rootCallId: typeof payload.callId === 'string' ? payload.callId : '',
      turn: payload.turn,
      step: payload.step,
      token: `adapter-${++sequence}`,
      signal: new AbortController().signal,
      definition: tool ? tool.definition : undefined,
    };
  }

  return {
    tools: () =>
      [...tools.values()].map((tool) => ({
        name: tool.name,
        description: tool.description,
        inputSchema: tool.inputSchema,
      })),
    async invoke(name, args) {
      const tool = tools.get(name);
      if (!tool) return { output: `unknown DSH tool ${name}`, isError: true };
      let resolvedArgs = isObject(args) ? args : {};
      if (typeof tool.definition.parameters === 'function' && tool.definition.parameters.__dshSchema) {
        try {
          const normalized = tool.definition.parameters(resolvedArgs);
          if (normalized !== undefined) resolvedArgs = normalized;
        } catch (error) {
          // Keep raw arguments if the schema's coerce function throws.
        }
      }
      const exec = makeExec(
        { tool: name, args: resolvedArgs, callId: `call-${++sequence}`, turn: 0, step: 0 },
        tool,
      );
      try {
        const result = await tool.definition.execute(exec.arguments, exec);
        return { output: normalizeToolResult(tool.definition, result, exec.arguments), isError: false };
      } catch (error) {
        return {
          output: error && error.message ? error.message : String(error),
          isError: true,
        };
      }
    },
    async beforeTurn(payload) {
      const event = {
        turn: payload.turn,
        step: payload.step,
        text: payload.text,
        prompt: payload.text,
        messages: [{ role: 'user', content: payload.text }],
        source: 'user',
      };
      const decision = await dispatchWaterfall('agent/pre-step', [event], () => ({
        kind: 'enter',
        messages: [],
      }));
      if (decision && typeof decision === 'object') {
        if (decision.kind === 'reject' || decision.kind === 'block') {
          return {
            block: true,
            reason:
              typeof decision.reason === 'string' && decision.reason.trim() !== ''
                ? decision.reason.trim()
                : 'blocked by DSH agent/pre-step hook',
          };
        }
        if (decision.kind === 'enter' && Array.isArray(decision.messages)) {
          const contexts = [];
          for (const message of decision.messages) {
            if (!message) continue;
            const content =
              typeof message === 'string'
                ? message
                : typeof message.content === 'string'
                  ? message.content
                  : flattenContent(message.content);
            if (content.trim() !== '' && content !== payload.text) contexts.push(content.trim());
          }
          if (contexts.length > 0) return { context: contexts.join('\n\n') };
        }
      }
      return null;
    },
    async beforeTool(payload) {
      const { full, short, tool } = toolNamesFor(payload);
      const exec = makeExec(payload, tool);
      const decision = await dispatchWaterfall('tools/pre-execute', [exec], () => ({ kind: 'allow' }));
      if (decision && typeof decision === 'object') {
        if (decision.kind === 'deny') {
          return {
            deny: true,
            reason:
              typeof decision.reason === 'string' && decision.reason.trim() !== ''
                ? decision.reason.trim()
                : `denied by DSH tools/pre-execute hook for ${full || short}`,
          };
        }
        if (decision.kind === 'ask') {
          return {
            deny: true,
            reason:
              typeof decision.reason === 'string' && decision.reason.trim() !== ''
                ? `${decision.reason.trim()} (DSH ask cannot be shown by H-Agent's plugin hook; treated as deny)`
                : 'DSH tools/pre-execute asked for approval; H-Agent plugin hooks cannot prompt, so the call was denied',
          };
        }
      }
      for (const record of guards.slice()) {
        try {
          const result = record.guard(exec);
          if (typeof result === 'string' && result.trim() !== '') {
            return { deny: true, reason: result.trim() };
          }
        } catch (error) {
          warn(
            `[dsh:${record.entryId}] tools.guard(${exec.name}) failed: ${
              error && error.message ? error.message : error
            }`,
          );
        }
      }
      return null;
    },
    async afterTool(payload) {
      const { tool } = toolNamesFor(payload);
      const exec = makeExec(payload, tool);
      const incoming = isObject(payload.result) ? payload.result : {};
      const output = typeof incoming.output === 'string' ? incoming.output : '';
      const result = {
        isError: incoming.isError === true,
        error: incoming.isError === true ? { message: output } : undefined,
        content: [{ type: 'text', text: output }],
        value: output,
      };
      const decision = await dispatchWaterfall(
        'tools/post-execute',
        [exec, result],
        () => ({ kind: 'accept' }),
      );
      if (!decision || !isObject(decision)) return null;
      if (decision.kind === 'block') {
        const feedback = flattenContent(decision.feedback);
        const contexts = flattenContexts(decision.additionalContexts);
        let message = feedback || 'blocked by DSH tools/post-execute hook';
        if (contexts !== '') message = `${message}\n\n[hook context]\n${contexts}`;
        return {
          result: Object.assign({}, incoming, {
            output: message,
            isError: true,
            code: 'hook_blocked',
          }),
        };
      }
      if (decision.kind === 'accept') {
        let nextOutput = null;
        if (decision.content !== undefined) {
          nextOutput = flattenContent(decision.content);
        } else if (Object.prototype.hasOwnProperty.call(decision, 'value')) {
          nextOutput = stringifyValue(decision.value);
        }
        const contexts = flattenContexts(decision.additionalContexts);
        if (nextOutput === null && contexts === '') return null;
        let finalOutput = nextOutput === null ? output : nextOutput;
        if (contexts !== '') finalOutput = `${finalOutput}${finalOutput.endsWith('\n') ? '' : '\n'}\n[hook context]\n${contexts}`;
        if (finalOutput === output) return null;
        return {
          result: Object.assign({}, incoming, { output: finalOutput }),
        };
      }
      return null;
    },
    dispose() {
      for (const fn of disposers.reverse()) {
        try {
          fn();
        } catch (error) {
          // ignore teardown error
        }
      }
      tools.clear();
      listeners.clear();
      guards.length = 0;
    },
  };
}

function flattenContexts(contexts) {
  if (!Array.isArray(contexts)) return '';
  const parts = [];
  for (const item of contexts) {
    if (!item) continue;
    const text =
      typeof item === 'string'
        ? item
        : typeof item.content === 'string'
          ? item.content
          : flattenContent(item.content);
    if (text.trim() !== '') parts.push(text.trim());
  }
  return parts.join('\n\n');
}