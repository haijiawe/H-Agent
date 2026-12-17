// Smoke test for the reference plugin. The example is documentation first, but
// a sample that stopped speaking the protocol would still look authoritative;
// this gate keeps it runnable and keeps the handshake honest.
const { spawn } = require('node:child_process');
const path = require('node:path');

const entryPath = path.resolve(__dirname, '..', '..', 'examples', 'plugins', 'hello', 'index.js');
const child = spawn(process.execPath, [entryPath], {
  cwd: path.dirname(entryPath),
  stdio: ['pipe', 'pipe', 'pipe'],
});

let buffer = '';
let stderr = '';
let nextId = 1;
const pending = new Map();
const timer = setTimeout(() => {
  child.kill();
  fail('timed out waiting for the reference plugin');
}, 5000);

function send(method, params) {
  const id = nextId++;
  child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
}

function fail(message) {
  clearTimeout(timer);
  console.error(`check-plugin-example: ${message}`);
  if (stderr.trim()) console.error(stderr.trim());
  child.kill();
  process.exit(1);
}

child.on('error', (error) => fail(`cannot start the plugin: ${error.message}`));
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
    let message;
    try {
      message = JSON.parse(line);
    } catch (error) {
      fail(`stdout carried a non-JSON frame: ${error.message}: ${line}`);
      return;
    }
    const waiter = pending.get(message.id);
    if (!waiter) {
      fail(`reply for an unknown id: ${JSON.stringify(message)}`);
      return;
    }
    pending.delete(message.id);
    if (message.error) waiter.reject(new Error(`${message.error.code}: ${message.error.message}`));
    else waiter.resolve(message.result);
  }
});

async function main() {
  const initialized = await send('initialize', { protocolVersion: 1 });
  if (initialized.protocolVersion !== 1 || initialized.name !== 'hello') {
    fail(`wrong handshake: ${JSON.stringify(initialized)}`);
  }
  child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method: 'initialized', params: {} })}\n`);

  const listed = await send('tools/list', {});
  if (!Array.isArray(listed.tools) || listed.tools[0]?.name !== 'greet') {
    fail(`tools/list did not advertise greet: ${JSON.stringify(listed)}`);
  }

  const result = await send('tools/call', { name: 'greet', arguments: { name: 'world' } });
  if (result.isError !== false || result.output !== 'hello, world') {
    fail(`greet returned ${JSON.stringify(result)}`);
  }

  await send('shutdown', {});
  clearTimeout(timer);
  child.stdin.end();
  console.log('check-plugin-example: ok (initialize, tools/list, greet, shutdown)');
  process.exit(0);
}

main().catch((error) => fail(error.message));
