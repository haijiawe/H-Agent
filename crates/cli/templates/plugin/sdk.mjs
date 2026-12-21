// H-Agent plugin SDK for Node.js (protocol v1, zero dependencies).
//
// The host speaks newline-delimited JSON-RPC 2.0 over stdin/stdout. The SDK owns
// framing, id echo, initialize/tools/list/tools/call dispatch and shutdown so a
// plugin only describes its tools:
//
//   import { startPlugin } from './sdk.mjs';
//
//   startPlugin({
//     name: 'hello',
//     version: '0.1.0',
//     tools: [{
//       name: 'hello',
//       description: 'Greet someone by name.',
//       schema: { type: 'object', properties: { name: { type: 'string' } } },
//       async handler(args, context) {
//         return { output: `hello, ${String(args.name)}`, isError: false };
//       },
//     }],
//   });
//
// Rules that still apply to plugin code:
//   1. stdout is the protocol. Never write to process.stdout yourself; use
//      console.error/process.stderr for diagnostics.
//   2. return `isError: true` for a tool that ran and failed. Throwing from a
//      handler is converted to that same result shape and logged to stderr.
//   3. keep handlers JSON-in/JSON-out. An async handler is awaited before its
//      reply is written; calls are processed in arrival order.

export const PROTOCOL_VERSION = 1;

const INVALID_PARAMS = -32602;
const METHOD_NOT_FOUND = -32601;
const PARSE_ERROR = -32700;
const INTERNAL_ERROR = -32603;
const REFUSED = -32000;

function hasId(message) {
  return Object.prototype.hasOwnProperty.call(message, 'id') && message.id !== null;
}

function isPlainObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function normalizeTools(tools) {
  if (!Array.isArray(tools)) {
    throw new TypeError('definePlugin: tools must be an array');
  }
  const seen = new Set();
  return tools.map((tool) => {
    if (!isPlainObject(tool)) {
      throw new TypeError('definePlugin: every tool must be an object');
    }
    if (typeof tool.name !== 'string' || tool.name.trim() === '') {
      throw new TypeError('definePlugin: every tool needs a non-empty name');
    }
    if (typeof tool.handler !== 'function') {
      throw new TypeError(`definePlugin: tool ${JSON.stringify(tool.name)} needs a handler function`);
    }
    if (seen.has(tool.name)) {
      throw new TypeError(`definePlugin: duplicate tool name ${JSON.stringify(tool.name)}`);
    }
    seen.add(tool.name);
    return {
      name: tool.name,
      description: typeof tool.description === 'string' ? tool.description : '',
      schema: tool.schema === undefined ? { type: 'object', properties: {} } : tool.schema,
      handler: tool.handler,
    };
  });
}

function toolResult(value) {
  if (value === undefined || value === null) {
    return { output: '', isError: false };
  }
  if (typeof value === 'string') {
    return { output: value, isError: false };
  }
  if (isPlainObject(value) && typeof value.output === 'string') {
    return { output: value.output, isError: value.isError === true || value.is_error === true };
  }
  return { output: JSON.stringify(value), isError: false };
}

/**
 * Build the protocol dispatcher for one plugin definition. Returns an async
 * `handleMessage(message)` that yields `{ frame, exit }` actions; `startPlugin`
 * is the stdio driver around it.
 */
export function definePlugin(definition) {
  if (!isPlainObject(definition)) {
    throw new TypeError('definePlugin: expected a definition object');
  }
  const name = definition.name;
  if (typeof name !== 'string' || name.trim() === '') {
    throw new TypeError('definePlugin: name must be a non-empty string');
  }
  const version = typeof definition.version === 'string' && definition.version !== ''
    ? definition.version
    : '0.1.0';
  const tools = normalizeTools(definition.tools ?? []);
  const byName = new Map(tools.map((tool) => [tool.name, tool]));
  const publicTools = tools.map((tool) => ({
    name: tool.name,
    description: tool.description,
    schema: tool.schema,
  }));

  function reply(id, result) {
    return { frame: { jsonrpc: '2.0', id, result }, exit: false };
  }
  function fail(id, code, message) {
    return { frame: { jsonrpc: '2.0', id, error: { code, message } }, exit: false };
  }
  function ignore() {
    return { frame: null, exit: false };
  }

  async function handleMessage(message) {
    if (!isPlainObject(message)) {
      return fail(null, INVALID_PARAMS, 'request must be a JSON object');
    }
    const id = message.id;
    const method = message.method;

    if (method === 'initialize') {
      const params = message.params;
      if (!isPlainObject(params) || params.protocolVersion !== PROTOCOL_VERSION) {
        return fail(id, REFUSED, `this plugin speaks protocol version ${PROTOCOL_VERSION}`);
      }
      return reply(id, {
        protocolVersion: PROTOCOL_VERSION,
        name,
        version,
        capabilities: { tools: tools.length > 0, prompts: false, hooks: [] },
      });
    }

    if (method === 'tools/list') {
      return reply(id, { tools: publicTools });
    }

    if (method === 'tools/call') {
      const params = isPlainObject(message.params) ? message.params : {};
      if (typeof params.name !== 'string' || params.name === '') {
        return fail(id, INVALID_PARAMS, 'tools/call needs a tool name');
      }
      const tool = byName.get(params.name);
      if (tool === undefined) {
        return fail(id, INVALID_PARAMS, `no tool named ${JSON.stringify(params.name)}`);
      }
      const args = isPlainObject(params.arguments) ? params.arguments : {};
      try {
        const value = await tool.handler(args, { plugin: { name, version }, tool: tool.name });
        return reply(id, toolResult(value));
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        process.stderr.write(`${name}: tool ${tool.name} failed: ${detail}\n`);
        return reply(id, { output: `tool ${tool.name} failed: ${detail}`, isError: true });
      }
    }

    if (method === 'initialized') {
      return ignore();
    }

    if (method === 'shutdown') {
      return { frame: { jsonrpc: '2.0', id, result: {} }, exit: true };
    }

    if (hasId(message)) {
      return fail(id, METHOD_NOT_FOUND, `no method named ${JSON.stringify(method)}`);
    }
    return ignore();
  }

  return { name, version, tools: publicTools, handleMessage };
}

function writeFrame(frame, callback) {
  if (frame === null) {
    if (callback) callback();
    return;
  }
  process.stdout.write(`${JSON.stringify(frame)}\n`, callback);
}

/** Run a plugin on stdin/stdout until shutdown or EOF. */
export function startPlugin(definition) {
  const plugin = definePlugin(definition);
  let buffer = '';
  let queue = Promise.resolve();

  function enqueue(line) {
    queue = queue.then(async () => {
      let message;
      try {
        message = JSON.parse(line);
      } catch (error) {
        writeFrame({
          jsonrpc: '2.0',
          id: null,
          error: { code: PARSE_ERROR, message: `the line is not JSON: ${error.message}` },
        });
        return;
      }
      try {
        const action = await plugin.handleMessage(message);
        if (action.exit) {
          writeFrame(action.frame, () => process.exit(0));
          return;
        }
        writeFrame(action.frame);
      } catch (error) {
        const detail = error instanceof Error ? error.stack || error.message : String(error);
        process.stderr.write(`${plugin.name}: handler threw: ${detail}\n`);
        if (hasId(message)) {
          writeFrame({
            jsonrpc: '2.0',
            id: message.id,
            error: { code: INTERNAL_ERROR, message: `the plugin failed inside ${String(message.method)}` },
          });
        }
      }
    });
  }

  process.stdin.setEncoding('utf8');
  process.stdin.on('data', (chunk) => {
    buffer += chunk;
    let index = buffer.indexOf('\n');
    while (index >= 0) {
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      index = buffer.indexOf('\n');
      if (line !== '') enqueue(line);
    }
  });
  process.stdin.on('end', () => {
    queue.finally(() => process.exit(0));
  });
  return plugin;
}