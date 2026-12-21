#!/usr/bin/env node
// Real-browser acceptance for the H web UI.
//
// The repository already has Rust end-to-end tests for the HTTP and WebSocket
// surfaces, but those speak the protocol with a test client. Three defects that
// shipped in the past were invisible to that suite and only appeared in a real
// browser: the HTTP-only token query never became a cookie, the WebSocket
// version header could not be set by a browser, and the padded
// Sec-WebSocket-Accept was required. This gate drives a real Chromium page over
// CDP against the real `h-agent web` binary, so the browser's own cookie and
// WebSocket rules are part of the judgement.
//
// It is deliberately dependency-free. Node 22 has a global WebSocket, and CDP
// is JSON over that socket; adding Playwright would add a browser download and
// a second copy of "how a browser works" to the repository.
//
// Usage:
//   node tests/browser/check.mjs
//   node tests/browser/check.mjs --binary C:\agent-target\agent\debug\h-agent.exe
//   node tests/browser/check.mjs --browser "C:\Program Files\Google\Chrome\Application\chrome.exe"
//
// Exit: 0 every assertion passed, 1 a check or the browser/server failed,
//       2 usage error.

import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..');
const IS_WINDOWS = process.platform === 'win32';
// CDP modifier bits: Alt=1, Ctrl=2, Meta=4, Shift=8. The UI accepts either
// Ctrl+K or Cmd+K; use the platform's own command key so the gate tests the
// gesture a user would actually make.
const COMMAND_MODIFIER = process.platform === 'darwin' ? 4 : 2;
const EXE = IS_WINDOWS ? 'h-agent.exe' : 'h-agent';

const USAGE = `usage: node tests/browser/check.mjs [flags]

Starts a real \`h-agent web\` process with a temporary home and workspace, opens
it in a real headless Chromium browser, and checks the browser-only contracts.

Flags:
  --binary <path>        h executable (default: $H_AGENT_BIN, then cargo target)
  --browser <path>       Chromium executable (default: Edge or Chrome on this host)
  --screenshot-dir <dir> where PNG evidence is written (default: target/browser-gate)
  --timeout-ms <n>       per-step timeout, 1000..120000 (default: 15000)
  --keep                 keep the temporary home, workspace and browser profile
  --json                 print one JSON object on success instead of the human report
  -h, --help             print this message

exit: 0 every assertion passed, 1 a check or the browser/server failed,
      2 usage error
`;

function fail(message) {
  throw new Error(message);
}

class UsageError extends Error {}

function usageFail(message) {
  throw new UsageError(message);
}

function redactToken(text) {
  return String(text).replace(/token=[^&#\s]+/gi, 'token=<redacted>');
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function readText(file) {
  try {
    return fs.readFileSync(file, 'utf8');
  } catch {
    return '';
  }
}

function unquote(value) {
  if (
    (value.startsWith('"') && value.endsWith('"')) ||
    (value.startsWith("'") && value.endsWith("'"))
  ) {
    return value.slice(1, -1);
  }
  return value;
}

function parseArgs(argv) {
  const opts = {
    binary: process.env.H_AGENT_BIN || '',
    browser: process.env.H_AGENT_BROWSER || '',
    screenshotDir: path.join(ROOT, 'target', 'browser-gate'),
    timeoutMs: 15_000,
    keep: false,
    json: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const take = () => {
      if (i + 1 >= argv.length) usageFail(`browser-check: ${arg} needs a value`);
      i += 1;
      return unquote(argv[i]);
    };
    switch (arg) {
      case '-h':
      case '--help':
        opts.help = true;
        return opts;
      case '--binary':
        opts.binary = take();
        break;
      case '--browser':
        opts.browser = take();
        break;
      case '--screenshot-dir':
        opts.screenshotDir = path.resolve(take());
        break;
      case '--timeout-ms': {
        const raw = take();
        if (!/^\d+$/.test(raw)) usageFail(`browser-check: invalid --timeout-ms ${JSON.stringify(raw)}`);
        const value = Number(raw);
        if (value < 1000 || value > 120_000) {
          usageFail('browser-check: --timeout-ms must be 1000..120000');
        }
        opts.timeoutMs = value;
        break;
      }
      case '--keep':
        opts.keep = true;
        break;
      case '--json':
        opts.json = true;
        break;
      default:
        usageFail(`browser-check: unknown argument ${JSON.stringify(arg)}\n${USAGE}`);
    }
  }
  return opts;
}

function hBinary(explicit) {
  if (explicit) {
    if (!fs.existsSync(explicit)) fail(`browser-check: binary not found: ${explicit}`);
    return path.resolve(explicit);
  }
  const candidates = [];
  if (process.env.CARGO_TARGET_DIR) {
    candidates.push(path.join(process.env.CARGO_TARGET_DIR, 'debug', EXE));
    candidates.push(path.join(process.env.CARGO_TARGET_DIR, 'release', EXE));
  }
  candidates.push(path.join(ROOT, 'target', 'debug', EXE));
  candidates.push(path.join(ROOT, 'target', 'release', EXE));
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }
  fail(
    `browser-check: no h binary found (looked at ${candidates.join(', ')}); ` +
      'build it with `cargo build -p h-agent-cli` or pass --binary',
  );
}

function browserBinary(explicit) {
  if (explicit) {
    if (!fs.existsSync(explicit)) fail(`browser-check: browser not found: ${explicit}`);
    return path.resolve(explicit);
  }
  const candidates = [];
  if (IS_WINDOWS) {
    for (const base of [
      process.env['ProgramFiles(x86)'],
      process.env.ProgramFiles,
      process.env.LOCALAPPDATA,
    ]) {
      if (!base) continue;
      candidates.push(
        path.join(base, 'Microsoft', 'Edge', 'Application', 'msedge.exe'),
        path.join(base, 'Google', 'Chrome', 'Application', 'chrome.exe'),
      );
    }
  } else if (process.platform === 'darwin') {
    candidates.push(
      '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
      '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/Applications/Chromium.app/Contents/MacOS/Chromium',
    );
  } else {
    candidates.push(
      '/usr/bin/microsoft-edge',
      '/usr/bin/google-chrome',
      '/usr/bin/google-chrome-stable',
      '/usr/bin/chromium',
      '/usr/bin/chromium-browser',
    );
  }
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }
  fail(
    'browser-check: no Chromium browser found; install Edge/Chrome or pass --browser. ' +
      'A browser gate that cannot run is a failure, not a pass.',
  );
}

function killTree(child) {
  if (!child || child.exitCode !== null) return;
  try {
    child.kill();
  } catch {
    // The process may already be gone.
  }
  if (IS_WINDOWS && child.pid) {
    spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
      stdio: 'ignore',
      windowsHide: true,
    });
  }
}

// ---------------------------------------------------------------------------
// CDP client
// ---------------------------------------------------------------------------

class Cdp {
  constructor(socket, timeoutMs = 15_000) {
    this.socket = socket;
    this.timeoutMs = timeoutMs;
    this.nextId = 1;
    this.pending = new Map();
    this.events = [];
    socket.addEventListener('message', (event) => {
      let message;
      try {
        message = JSON.parse(typeof event.data === 'string' ? event.data : Buffer.from(event.data).toString('utf8'));
      } catch {
        return;
      }
      if (message.id !== undefined && this.pending.has(message.id)) {
        const { resolve, reject, timer } = this.pending.get(message.id);
        this.pending.delete(message.id);
        clearTimeout(timer);
        if (message.error) reject(new Error(JSON.stringify(message.error)));
        else resolve(message.result ?? {});
      } else if (message.method) {
        this.events.push(message);
      }
    });
  }

  send(method, params = {}) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP ${method} timed out after ${this.timeoutMs}ms`));
      }, this.timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.socket.send(JSON.stringify({ id, method, params }));
    });
  }

  async evaluate(expression, { awaitPromise = false } = {}) {
    const result = await this.send('Runtime.evaluate', {
      expression,
      returnByValue: true,
      awaitPromise,
      userGesture: true,
    });
    if (result.exceptionDetails) {
      const text =
        result.exceptionDetails.exception?.description ||
        result.exceptionDetails.text ||
        'evaluation failed';
      fail(`browser-check: page evaluation failed: ${text}`);
    }
    return result.result?.value;
  }

  takeEvents(method) {
    const found = [];
    this.events = this.events.filter((event) => {
      if (event.method === method) {
        found.push(event.params);
        return false;
      }
      return true;
    });
    return found;
  }

  async waitEvent(method, timeoutMs) {
    const started = Date.now();
    while (Date.now() - started < timeoutMs) {
      const found = this.takeEvents(method);
      if (found.length > 0) return found[0];
      await sleep(50);
    }
    fail(`browser-check: timed out waiting for ${method}`);
  }

  close() {
    for (const { timer } of this.pending.values()) clearTimeout(timer);
    this.pending.clear();
    try {
      this.socket.close();
    } catch {
      // Already closed.
    }
  }
}

async function waitHttpJson(url, timeoutMs) {
  const started = Date.now();
  let last = '';
  while (Date.now() - started < timeoutMs) {
    try {
      const response = await fetch(url);
      const text = await response.text();
      if (response.ok) return JSON.parse(text);
      last = `${response.status} ${text.slice(0, 200)}`;
    } catch (error) {
      last = String(error);
    }
    await sleep(100);
  }
  fail(`browser-check: ${url} did not answer: ${last}`);
}

async function waitSelector(cdp, selector, timeoutMs, label = selector) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const found = await cdp.evaluate(`document.querySelector(${JSON.stringify(selector)}) !== null`);
    if (found) return;
    await sleep(100);
  }
  fail(`browser-check: timed out waiting for ${label}`);
}

async function waitText(cdp, selector, timeoutMs) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const text = await cdp.evaluate(
      `(document.querySelector(${JSON.stringify(selector)})?.innerText || '').trim()`,
    );
    if (text) return text;
    await sleep(100);
  }
  fail(`browser-check: ${selector} stayed empty`);
}

/**
 * Click a selector once it exists.
 *
 * A second `querySelector` after `waitSelector` is not the same observation:
 * React may replace the header between the two evaluations, so the node can be
 * gone by the time the click runs. Retrying the click is the honest test of
 * "this control is reachable", not an assertion that a node survives a render.
 */
async function clickSelector(cdp, selector, timeoutMs, label = selector) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const clicked = await cdp.evaluate(
      `(() => {
        const node = document.querySelector(${JSON.stringify(selector)});
        if (!node) return false;
        node.click();
        return true;
      })()`,
    );
    if (clicked) return;
    await sleep(50);
  }
  fail(`browser-check: ${label} never became clickable`);
}

async function waitVisible(cdp, selector, timeoutMs, label = selector) {
  const started = Date.now();
  let last = null;
  while (Date.now() - started < timeoutMs) {
    last = await cdp.evaluate(
      `(() => {
        const element = document.querySelector(${JSON.stringify(selector)});
        if (!element) return null;
        const style = getComputedStyle(element);
        const rect = element.getBoundingClientRect();
        return { display: style.display, visibility: style.visibility, width: rect.width };
      })()`,
    );
    if (last && last.display !== 'none' && last.visibility !== 'hidden' && last.width >= 1) {
      return;
    }
    await sleep(100);
  }
  fail(`browser-check: ${label} is present but not visible: ${JSON.stringify(last)}`);
}

function headerValue(headers, name) {
  for (const [key, value] of Object.entries(headers || {})) {
    if (key.toLowerCase() === name.toLowerCase()) return String(value);
  }
  return '';
}

// ---------------------------------------------------------------------------
// Server and browser processes
// ---------------------------------------------------------------------------

function temporaryRoot() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'agent-browser-gate-'));
}

// A scripted OpenAI-compatible stream. The gate is not judging a model; it is
// judging the browser path from the real composer to a logged assistant turn.
// Keeping the provider in this file means no Playwright, no network, and no
// chance of a configured provider being called by a UI smoke test.
const GATE_REPLY = 'BROWSER GATE TURN OK';
const APPROVAL_PROMPT = 'BROWSER GATE APPROVAL';
const APPROVAL_REPLY = 'BROWSER GATE APPROVAL OK';
const PRESENT_PROMPT = 'BROWSER GATE PRESENT';
const PRESENT_REPLY = 'BROWSER GATE PRESENT OK';
const PRESENT_FILE = 'gate-note.md';
const PRESENT_MARKER = 'Browser Gate Preview';
const GATE_TOOL_CALL = 'call_browser_gate';
const PRESENT_TOOL_CALL = 'call_browser_present';
// The child window test needs a prompt whose text is unique to the child log.
// The scripted provider answers every turn with GATE_REPLY, so the prompt is
// the fact that proves the window read the child's own file and not the parent.
const SUBAGENT_PROMPT = 'BROWSER GATE CHILD';

function lastUserText(request) {
  const messages = request.messages ?? [];
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    if (messages[index].role === 'user') {
      return JSON.stringify(messages[index].content ?? '');
    }
  }
  return '';
}

function startMockProvider() {
  const requests = [];
  const server = http.createServer((req, res) => {
    if (req.method !== 'POST' || !(req.url || '').endsWith('/chat/completions')) {
      res.writeHead(404, { 'content-type': 'text/plain' });
      res.end('not found');
      return;
    }
    let body = '';
    req.on('data', (chunk) => {
      body += chunk;
      if (body.length > 4 << 20) req.destroy();
    });
    req.on('end', () => {
      let parsed;
      try {
        parsed = JSON.parse(body);
      } catch {
        res.writeHead(400, { 'content-type': 'text/plain' });
        res.end('bad json');
        return;
      }
      requests.push(parsed);
      res.writeHead(200, {
        'content-type': 'text/event-stream',
        'cache-control': 'no-cache',
        connection: 'keep-alive',
      });
      const chunk = (delta, finishReason = null) =>
        `data: ${JSON.stringify({
          id: 'chatcmpl-browser-gate',
          object: 'chat.completion.chunk',
          created: 1,
          model: 'browser-gate',
          choices: [{ index: 0, delta, finish_reason: finishReason }],
        })}\n\n`;
      const text = (value) => {
        res.write(chunk({ role: 'assistant', content: '' }));
        res.write(chunk({ content: value }));
        res.write(chunk({}, 'stop'));
        res.write('data: [DONE]\n\n');
        res.end();
      };
      const toolCall = (id, name, args) => {
        res.write(
          chunk({
            role: 'assistant',
            content: null,
            tool_calls: [
              {
                index: 0,
                id,
                type: 'function',
                function: { name, arguments: JSON.stringify(args) },
              },
            ],
          }),
        );
        res.write(chunk({}, 'tool_calls'));
        res.write('data: [DONE]\n\n');
        res.end();
      };
      const lastMessage = (parsed.messages ?? []).at(-1);
      const lastIsToolResult =
        lastMessage?.role === 'tool' || lastMessage?.role === 'function';
      const currentUser = lastUserText(parsed);
      if (lastIsToolResult) {
        // A present result carries the relative path it handed over; the
        // approval result carries the escalated outside path.
        text(JSON.stringify(parsed.messages ?? []).includes(PRESENT_FILE) ? PRESENT_REPLY : APPROVAL_REPLY);
      } else if (currentUser.includes(APPROVAL_PROMPT)) {
        toolCall(GATE_TOOL_CALL, 'fs_write', {
          path: '../outside.txt',
          content: 'browser gate\n',
          escalate: true,
        });
      } else if (currentUser.includes(PRESENT_PROMPT)) {
        toolCall(PRESENT_TOOL_CALL, 'present', {
          path: PRESENT_FILE,
          description: 'Browser gate preview',
        });
      } else {
        text(GATE_REPLY);
      }
    });
  });
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      resolve({
        url: `http://127.0.0.1:${port}/v1`,
        requests,
        close: () =>
          new Promise((done) => {
            server.closeAllConnections?.();
            server.close(done);
          }),
      });
    });
  });
}

async function startServer(binary, temp, timeoutMs, provider) {
  const home = path.join(temp, 'home');
  const workspace = path.join(temp, 'workspace');
  fs.mkdirSync(home, { recursive: true });
  fs.mkdirSync(workspace, { recursive: true });
  // `--model fake` is a process argument for the server, but a child process
  // started by the subagent route reads the config file instead. Seed the same
  // line there so the browser gate can create a real child; the provider panel
  // later overwrites this file as part of its own write-path check.
  fs.writeFileSync(
    path.join(home, 'config.json'),
    `${JSON.stringify({ model: 'fake' }, null, 2)}\n`,
    'utf8',
  );
  const child = spawn(
    binary,
    ['web', '--model', 'fake', '--no-browser', '--addr', '127.0.0.1:0', '--sandbox', 'workspace-write'],
    {
      cwd: workspace,
      env: {
        ...process.env,
        H_AGENT_HOME: home,
        // The gate sends a real turn; it goes to the scripted provider above,
        // never to a configured provider.
        H_AGENT_BASE_URL: provider.url,
        H_AGENT_API_KEY: 'browser-gate',
      },
      stdio: ['ignore', 'ignore', 'pipe'],
      windowsHide: true,
    },
  );
  let stderr = '';
  child.stderr.on('data', (chunk) => {
    stderr += chunk.toString();
    if (stderr.length > 32_000) stderr = stderr.slice(-32_000);
  });

  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    let match = stderr.match(/h-agent web: open (http:\/\/[^\s]+)/);
    if (!match) {
      const file = stderr.match(/h-agent web: open-url-file ([^\r\n]+)/);
      if (file) {
        try {
          const url = fs.readFileSync(file[1].trim(), 'utf8').trim();
          match = [null, url];
        } catch (error) {
          killTree(child);
          fail(`browser-check: could not read the open-URL file: ${error.message}`);
        }
      }
    }
    if (match) {
      const url = match[1];
      let parsed;
      try {
        parsed = new URL(url);
      } catch {
        killTree(child);
        fail(`browser-check: unreadable open URL: ${redactToken(url)}`);
      }
      const token = parsed.searchParams.get('token') || '';
      const hash = parsed.hash.replace(/^#\/s\//, '');
      if (!token || !hash) {
        killTree(child);
        fail(`browser-check: unreadable open URL: ${redactToken(url)}`);
      }
      return {
        child,
        home,
        workspace,
        url,
        port: Number(parsed.port),
        token,
        sessionId: hash,
        stderr: () => stderr,
      };
    }
    if (child.exitCode !== null) {
      fail(
        `browser-check: h-agent web exited ${child.exitCode}: ` +
          `${redactToken(stderr.trim().slice(-2000))}`,
      );
    }
    await sleep(100);
  }
  killTree(child);
  fail(
    `browser-check: h-agent web did not print its open URL: ` +
      `${redactToken(stderr.trim().slice(-2000))}`,
  );
}

async function startBrowser(browser, temp, timeoutMs) {
  const profile = path.join(temp, 'profile');
  fs.mkdirSync(profile, { recursive: true });
  const child = spawn(
    browser,
    [
      '--headless=new',
      '--disable-gpu',
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-extensions',
      '--remote-debugging-port=0',
      `--user-data-dir=${profile}`,
      '--window-size=1440,900',
      'about:blank',
    ],
    { stdio: ['ignore', 'ignore', 'pipe'], windowsHide: true },
  );
  let stderr = '';
  child.stderr.on('data', (chunk) => {
    stderr += chunk.toString();
    if (stderr.length > 16_000) stderr = stderr.slice(-16_000);
  });

  const portFile = path.join(profile, 'DevToolsActivePort');
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    if (fs.existsSync(portFile)) break;
    if (child.exitCode !== null) {
      fail(`browser-check: browser exited ${child.exitCode}: ${stderr.trim().slice(-2000)}`);
    }
    await sleep(100);
  }
  if (!fs.existsSync(portFile)) {
    killTree(child);
    fail(`browser-check: browser did not write DevToolsActivePort: ${stderr.trim().slice(-2000)}`);
  }
  const [portLine] = readText(portFile).trim().split(/\r?\n/);
  const port = Number(portLine);
  if (!Number.isInteger(port) || port <= 0) {
    killTree(child);
    fail(`browser-check: bad DevToolsActivePort: ${JSON.stringify(readText(portFile))}`);
  }
  return { child, port, stderr: () => stderr };
}

async function pageTarget(port, timeoutMs) {
  const targets = await waitHttpJson(`http://127.0.0.1:${port}/json/list`, timeoutMs);
  const page = targets.find((target) => target.type === 'page' && target.webSocketDebuggerUrl);
  if (!page) fail('browser-check: no page target in the browser');
  return page;
}

async function connect(wsUrl, timeoutMs) {
  const socket = new WebSocket(wsUrl);
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('websocket open timed out')), timeoutMs);
    socket.addEventListener(
      'open',
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true },
    );
    socket.addEventListener(
      'error',
      () => {
        clearTimeout(timer);
        reject(new Error('websocket failed'));
      },
      { once: true },
    );
  });
  return new Cdp(socket, timeoutMs);
}

async function launch(browser, temp, timeoutMs) {
  const started = await startBrowser(browser, temp, timeoutMs);
  try {
    const target = await pageTarget(started.port, timeoutMs);
    const cdp = await connect(target.webSocketDebuggerUrl, timeoutMs);
    return { browser: started, cdp };
  } catch (error) {
    killTree(started.child);
    throw error;
  }
}

// ---------------------------------------------------------------------------
// Assertions
// ---------------------------------------------------------------------------

async function assertCookie(cdp, timeoutMs) {
  const started = Date.now();
  let cookies = [];
  while (Date.now() - started < timeoutMs) {
    const result = await cdp.send('Network.getAllCookies');
    cookies = result.cookies || [];
    if (cookies.some((cookie) => cookie.name === 'h_agent_token')) break;
    await sleep(100);
  }
  const cookie = cookies.find((entry) => entry.name === 'h_agent_token');
  if (!cookie) fail('browser-check: the shell did not set the h_agent_token cookie');
  if (!cookie.httpOnly) fail('browser-check: h_agent_token cookie is not HttpOnly');
  if (cookie.sameSite !== 'Strict') {
    fail(`browser-check: h_agent_token cookie SameSite is ${cookie.sameSite || '(unset)'}, expected Strict`);
  }
  if (cookie.path !== '/') fail(`browser-check: h_agent_token cookie path is ${cookie.path}, expected /`);
  return `cookie h_agent_token HttpOnly SameSite=${cookie.sameSite || '(unset)'} path=${cookie.path}`;
}

async function assertWebSocket(cdp, timeoutMs) {
  const started = Date.now();
  let response = null;
  while (Date.now() - started < timeoutMs) {
    const created = cdp.takeEvents('Network.webSocketCreated');
    const responses = cdp.takeEvents('Network.webSocketHandshakeResponseReceived');
    if (responses.length > 0) {
      response = responses.find((candidate) => candidate.response?.status === 101) || responses[0];
      break;
    }
    if (created.length > 0) {
      // Keep the URL associated with the request for the failure message.
      cdp.events.push(...created.map((params) => ({ method: 'Network.webSocketCreated', params })));
    }
    await sleep(50);
  }
  if (!response) fail('browser-check: the UI never completed a WebSocket handshake');
  if (response.response?.status !== 101) {
    fail(
      `browser-check: WebSocket handshake answered ${response.response?.status}: ` +
        `${response.response?.statusText || ''}`,
    );
  }
  const protocol = headerValue(response.response.headers, 'sec-websocket-protocol');
  if (!protocol.includes('h-agent.v1')) {
    fail(`browser-check: WebSocket subprotocol is ${JSON.stringify(protocol)}, expected h-agent.v1`);
  }
  return `websocket 101 subprotocol=${protocol.trim()}`;
}

async function assertUi(cdp, timeoutMs) {
  const selectors = [
    ['[data-testid="frame-sidebar"]', 'sidebar'],
    ['[data-testid="frame-centre"]', 'centre column'],
    ['[data-testid="session-header"]', 'session header'],
    ['.composer-input', 'composer input'],
  ];
  for (const [selector, label] of selectors) {
    await waitSelector(cdp, selector, timeoutMs, label);
    await waitVisible(cdp, selector, timeoutMs, label);
  }
  await waitSelector(cdp, '[data-testid="frame-right"]', timeoutMs, 'right column');
  // The right dock is opt-in for the general workbench: it must start closed,
  // then open and close from the session header toggle. A zero-width track is
  // the contract, not a missing column.
  const startWidth = await cdp.evaluate(
    `(() => { const el = document.querySelector('[data-testid="frame-right"]'); return el ? el.getBoundingClientRect().width : -1; })()`,
  );
  if (startWidth >= 1) {
    fail(`browser-check: the right dock starts open at ${startWidth}px, expected closed`);
  }
  const toggle = '[data-testid="session-right-toggle"]';
  await waitVisible(cdp, toggle, timeoutMs, 'right toggle');
  await cdp.evaluate(`document.querySelector(${JSON.stringify(toggle)}).click(); true`);
  await waitForExpression(
    cdp,
    `(() => { const el = document.querySelector('[data-testid="frame-right"]'); return el !== null && el.getBoundingClientRect().width >= 300; })()`,
    timeoutMs,
    'the open right dock to reach 300px',
  );
  const openWidth = await cdp.evaluate(
    `(() => { const el = document.querySelector('[data-testid="frame-right"]'); return el ? el.getBoundingClientRect().width : 0; })()`,
  );
  if (openWidth < 300) {
    fail(`browser-check: the open right dock is ${openWidth}px wide, expected at least 300`);
  }
  // The workbench has one view selector, not a second row of tabs. It must be
  // present, start on the editor, and actually switch the centre pane.
  await waitSelector(cdp, '.wb-view-select', timeoutMs, 'workbench view select');
  const viewStart = await cdp.evaluate(
    `document.querySelector('.wb-view-select')?.value || ''`,
  );
  if (viewStart !== 'editor') {
    fail(`browser-check: workbench view starts at ${JSON.stringify(viewStart)}, expected "editor"`);
  }
  await cdp.evaluate(`(() => {
    const el = document.querySelector('.wb-view-select');
    el.value = 'turns';
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return el.value;
  })()`);
  await waitForExpression(
    cdp,
    `document.querySelector('.wb-turn-pane') !== null`,
    timeoutMs,
    'the per-turn changes pane',
  );
  await cdp.evaluate(`(() => {
    const el = document.querySelector('.wb-view-select');
    el.value = 'editor';
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return el.value;
  })()`);
  await waitForExpression(
    cdp,
    `document.querySelector('.wb-view-select')?.value === 'editor'`,
    timeoutMs,
    'the workbench view to return to the editor',
  );
  await cdp.evaluate(`document.querySelector(${JSON.stringify(toggle)}).click(); true`);
  await waitForExpression(
    cdp,
    `(() => { const el = document.querySelector('[data-testid="frame-right"]'); return el !== null && el.getBoundingClientRect().width < 1; })()`,
    timeoutMs,
    'the right dock to close again',
  );
  await waitSelector(cdp, '[data-testid="chatview-no-messages"], [data-testid="transcript-no-messages"]', timeoutMs, 'empty transcript');
  const title = await waitText(cdp, '[data-testid="session-header-title"]', timeoutMs);
  const status = await cdp.evaluate(
    `(document.querySelector('[data-testid="session-status"]')?.innerText || '').trim()`,
  );
  if (!status) fail('browser-check: session status is empty');
  const viewport = await cdp.evaluate('({ width: window.innerWidth, height: window.innerHeight })');
  if (viewport.width !== 1440 || viewport.height !== 900) {
    fail(
      `browser-check: viewport is ${viewport.width}x${viewport.height}, expected 1440x900`,
    );
  }
  const frameCount = await cdp.evaluate(
    'document.querySelectorAll(\'[data-testid="frame-sidebar"]\').length',
  );
  if (frameCount !== 1) fail(`browser-check: found ${frameCount} sidebars, expected 1`);
  return `ui title=${JSON.stringify(title)} status=${JSON.stringify(status)} dock=${openWidth}px`;
}

async function assertEditorLoads(cdp, timeoutMs) {
  const path = await cdp.evaluate(`(() => {
    const row = document.querySelector('.wb-row-file');
    if (!row) return '';
    const label = row.getAttribute('title') || row.textContent || '';
    row.click();
    return label;
  })()`);
  if (!path) fail('browser-check: the workbench file tree has no file to open');
  await waitForExpression(
    cdp,
    `document.querySelector('.monaco-editor') !== null`,
    timeoutMs,
    'the Monaco editor after opening a file',
  );
  const text = await cdp.evaluate(
    `(document.querySelector('.monaco-editor')?.innerText || '').trim()`,
  );
  if (!text) fail('browser-check: the Monaco editor mounted but rendered no text');
  return `editor file=${JSON.stringify(path)} text=${text.length} chars`;
}

async function waitForExpression(cdp, expression, timeoutMs, label) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    if (await cdp.evaluate(expression)) return;
    await sleep(100);
  }
  fail(`browser-check: timed out waiting for ${label}`);
}

/// The Coding preset remounts the right rail, and the first frame can measure
/// the grid before its custom property lands. Wait for a real rail width before
/// using it as the baseline for a resize assertion.
async function waitForRailWidth(cdp, min, timeoutMs) {
  let width = 0;
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    width = await cdp.evaluate(
      `document.querySelector('.mo-host-right')?.getBoundingClientRect().width || 0`,
    );
    if (width >= min) return width;
    await sleep(50);
  }
  fail(`browser-check: the host right rail never reached ${min}px (last ${width}px)`);
}

/// Wait for the phone slide-over to take focus, and name every fact a failure
/// needs. A bare timeout cannot tell a hidden panel from a panel the browser
/// refused to focus in a headless session.
async function waitForDockFocus(cdp, timeoutMs) {
  const expression = `document.activeElement?.getAttribute('data-testid') === 'dock-close'`;
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    if (await cdp.evaluate(expression)) return;
    await sleep(100);
  }
  const state = await cdp.evaluate(`(() => {
    const right = document.querySelector('[data-testid="frame-right"]');
    const close = document.querySelector('[data-testid="dock-close"]');
    const active = document.activeElement;
    const rect = close ? close.getBoundingClientRect() : null;
    return {
      active: active?.getAttribute('data-testid') || active?.tagName || '',
      hasFocus: document.hasFocus(),
      rightOpen: right?.getAttribute('data-right-open') || '',
      rightVisibility: right ? getComputedStyle(right).visibility : '',
      close: close !== null,
      closeVisibility: close ? getComputedStyle(close).visibility : '',
      closeDisplay: close ? getComputedStyle(close).display : '',
      closeDisabled: close ? close.disabled : null,
      closeRect: rect ? { left: rect.left, top: rect.top, width: rect.width, height: rect.height } : null,
    };
  })()`);
  fail(`browser-check: timed out waiting for focus to move into the phone right slide-over: ${JSON.stringify(state)}`);
}

async function submitComposer(cdp, text, timeoutMs) {
  const input = '.composer-input';
  await waitSelector(cdp, input, timeoutMs, 'composer input');
  await waitVisible(cdp, input, timeoutMs, 'composer input');
  await waitForExpression(
    cdp,
    `(() => { const el = document.querySelector('.composer-input'); return el !== null && !el.disabled; })()`,
    timeoutMs,
    'an enabled composer',
  );
  // While a turn is still winding down the primary button turns into
  // queue/steer (or stop), even though the reply text has already rendered.
  // Every prompt here starts a fresh turn, so wait for the idle send action
  // before typing; otherwise the prompt can be queued or steered into the
  // previous turn and the next approval dialog never appears.
  await waitForExpression(
    cdp,
    `(() => {
      const el = document.querySelector('form.composer button[data-testid="composer-primary"]');
      return el !== null && el.getAttribute('aria-label') === '发送消息';
    })()`,
    timeoutMs,
    'the composer to return to its idle send action',
  );

  const typed = await cdp.evaluate(`(() => {
    const input = document.querySelector('.composer-input');
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    setter.call(input, ${JSON.stringify(text)});
    input.dispatchEvent(new Event('input', { bubbles: true }));
    return input.value;
  })()`);
  if (typed !== text) {
    fail(`browser-check: composer did not accept ${JSON.stringify(text)} (got ${JSON.stringify(typed)})`);
  }

  const submit = 'form.composer button[type="submit"]';
  await waitSelector(cdp, submit, timeoutMs, 'send button');
  await waitForExpression(
    cdp,
    `(() => { const el = document.querySelector('form.composer button[type="submit"]'); return el !== null && !el.disabled; })()`,
    timeoutMs,
    'an enabled send button',
  );
  await cdp.evaluate(`document.querySelector('form.composer button[type="submit"]').click(); true`);
}

async function assertTurn(cdp, provider, timeoutMs) {
  await submitComposer(cdp, 'BROWSER GATE TURN', timeoutMs);
  await waitForExpression(
    cdp,
    `document.body.innerText.includes(${JSON.stringify(GATE_REPLY)})`,
    timeoutMs,
    'the assistant reply in the transcript',
  );
  if (provider.requests.length === 0) {
    fail('browser-check: the UI sent a turn but the scripted provider received no request');
  }
  const request = provider.requests[provider.requests.length - 1];
  if (!JSON.stringify(request).includes('BROWSER GATE TURN')) {
    fail('browser-check: the provider request did not carry the composer text');
  }
  return `turn reply=${JSON.stringify(GATE_REPLY)} requests=${provider.requests.length}`;
}

async function pressKey(cdp, { key, code, windowsVirtualKeyCode, modifiers = 0 }) {
  const base = { key, code, windowsVirtualKeyCode, nativeVirtualKeyCode: windowsVirtualKeyCode, modifiers };
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', ...base });
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', ...base });
}

async function assertTaskControls(cdp, timeoutMs) {
  const search = '.nav-search input';
  await waitSelector(cdp, search, timeoutMs, 'sidebar search');
  await waitVisible(cdp, search, timeoutMs, 'sidebar search');
  const placeholder = await cdp.evaluate(
    `document.querySelector(${JSON.stringify(search)})?.getAttribute('placeholder') || ''`,
  );
  if (!placeholder.includes('搜索')) {
    fail(`browser-check: sidebar search placeholder is ${JSON.stringify(placeholder)}`);
  }

  const filters = await cdp.evaluate(
    `Array.from(document.querySelectorAll('.nav-filter')).map((el) => (el.textContent || '').trim())`,
  );
  for (const label of ['全部', '待批', '固定', '归档']) {
    if (!filters.some((text) => text.startsWith(label))) {
      fail(`browser-check: sidebar filter ${JSON.stringify(label)} is missing (got ${JSON.stringify(filters)})`);
    }
  }
  const pressed = await cdp.evaluate(
    `Array.from(document.querySelectorAll('.nav-filter[aria-pressed="true"]')).map((el) => (el.textContent || '').trim())`,
  );
  if (!pressed.some((text) => text.startsWith('全部'))) {
    fail(`browser-check: the default filter is not 全部 (got ${JSON.stringify(pressed)})`);
  }

  await cdp.evaluate(`(() => {
    const button = Array.from(document.querySelectorAll('.nav-filter')).find((el) => (el.textContent || '').trim().startsWith('待批'));
    button?.click();
    return true;
  })()`);
  await waitForExpression(
    cdp,
    `(() => {
      const button = Array.from(document.querySelectorAll('.nav-filter')).find((el) => (el.textContent || '').trim().startsWith('待批'));
      return button?.getAttribute('aria-pressed') === 'true';
    })()`,
    timeoutMs,
    'the 待批 filter to become active',
  );
  await cdp.evaluate(`(() => {
    const button = Array.from(document.querySelectorAll('.nav-filter')).find((el) => (el.textContent || '').trim().startsWith('全部'));
    button?.click();
    return true;
  })()`);
  await waitForExpression(
    cdp,
    `(() => {
      const button = Array.from(document.querySelectorAll('.nav-filter')).find((el) => (el.textContent || '').trim().startsWith('全部'));
      return button?.getAttribute('aria-pressed') === 'true';
    })()`,
    timeoutMs,
    'the 全部 filter to become active again',
  );

  // An empty result must offer a way out, not just a dead sentence. Type a
  // query no title can carry, then clear it from the empty-state button.
  await cdp.evaluate(`(() => {
    const input = document.querySelector('.nav-search input');
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, 'zz-no-session-matches-zz');
    input.dispatchEvent(new Event('input', { bubbles: true }));
    return input.value;
  })()`);
  await waitForExpression(
    cdp,
    `document.querySelector('.nav-clear-filters') !== null`,
    timeoutMs,
    'the clear-filters button in an empty search',
  );
  await cdp.evaluate(`document.querySelector('.nav-clear-filters').click(); true`);
  await waitForExpression(
    cdp,
    `(() => {
      const input = document.querySelector('.nav-search input');
      return input !== null && input.value === '' && document.querySelector('.nav-clear-filters') === null;
    })()`,
    timeoutMs,
    'the search and filter state to reset',
  );

  return 'console sidebar search filters=4 empty-search reset';
}

async function assertContextLedger(cdp, timeoutMs) {
  await waitSelector(cdp, '.context-ledger', timeoutMs, 'context ledger');
  await waitVisible(cdp, '.context-ledger', timeoutMs, 'context ledger');
  const ledger = await cdp.evaluate(
    `(document.querySelector('.context-ledger')?.innerText || '').trim()`,
  );
  if (!ledger.includes('上下文')) {
    fail(`browser-check: context ledger does not name itself: ${JSON.stringify(ledger)}`);
  }
  return `context ledger ${JSON.stringify(ledger.split('\n')[0])}`;
}

async function assertCommandPalette(cdp, timeoutMs) {
  await pressKey(cdp, { key: 'k', code: 'KeyK', windowsVirtualKeyCode: 75, modifiers: COMMAND_MODIFIER });
  await waitSelector(cdp, '.cmdk-dialog', timeoutMs, 'command palette');
  await waitVisible(cdp, '.cmdk-dialog', timeoutMs, 'command palette');
  const label = await cdp.evaluate(
    `document.querySelector('.cmdk-dialog')?.getAttribute('aria-label') || ''`,
  );
  if (label !== '命令面板') {
    fail(`browser-check: command palette is labelled ${JSON.stringify(label)}, expected 命令面板`);
  }
  await pressKey(cdp, { key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
  await waitForExpression(
    cdp,
    `document.querySelector('.cmdk-dialog') === null`,
    timeoutMs,
    'the command palette to close',
  );
  return 'command palette Ctrl+K open Escape close';
}

async function assertInboxPanel(cdp, timeoutMs) {
  const opener = '[data-testid="session-open-inbox"]';
  await waitSelector(cdp, opener, timeoutMs, 'inbox opener');
  await clickSelector(cdp, opener, timeoutMs, 'inbox opener');
  await waitSelector(cdp, '.hs-inbox-queue', timeoutMs, 'inbox panel');
  await waitVisible(cdp, '.hs-inbox-queue', timeoutMs, 'inbox panel');
  const text = await cdp.evaluate(
    `(document.querySelector('.hs-utility')?.innerText || '').trim()`,
  );
  for (const expected of ['输入队列', '下一轮', '下一步', '没有待处理的消息', '已被领取的消息不在这里']) {
    if (!text.includes(expected)) {
      fail(`browser-check: inbox panel did not show ${JSON.stringify(expected)}: ${JSON.stringify(text)}`);
    }
  }
  await clickSelector(cdp, '.hs-utility [data-testid="inbox-pause"]', timeoutMs, 'the inbox pause button');
  await waitForExpression(
    cdp,
    `(document.querySelector('.hs-utility')?.innerText || '').includes('队列已暂停')`,
    timeoutMs,
    'the paused banner',
  );
  await clickSelector(cdp, '.hs-utility [data-testid="inbox-pause"]', timeoutMs, 'the inbox resume button');
  await waitForExpression(
    cdp,
    `!(document.querySelector('.hs-utility')?.innerText || '').includes('队列已暂停')`,
    timeoutMs,
    'the paused banner to clear',
  );
  await clickSelector(
    cdp,
    '.hs-utility [data-testid="inbox-close"]',
    timeoutMs,
    'the inbox close button',
  );
  await waitForExpression(
    cdp,
    `document.querySelector('.hs-utility') === null`,
    timeoutMs,
    'the inbox panel to close',
  );
  return 'inbox panel open close';
}

async function assertProviderPanel(cdp, timeoutMs) {
  await clickSelector(cdp, '.nav-foot button.nav-action', timeoutMs, 'the settings opener');
  await waitSelector(cdp, '[data-testid="settings-page"]', timeoutMs, 'settings page');
  await clickSelector(
    cdp,
    '[data-testid="settings-nav-models"]',
    timeoutMs,
    'the model-line tab',
  );
  await waitSelector(cdp, '[data-testid="settings-provider"]', timeoutMs, 'provider panel');
  // The custom-platform tab fetches its list asynchronously; wait for the
  // loaded add button before reading the panel copy.
  await waitSelector(cdp, '[data-testid="settings-custom-add"]', timeoutMs, 'the custom platform list');
  const text = await cdp.evaluate(
    `(document.querySelector('[data-testid="settings-provider"]')?.innerText || '').trim()`,
  );
  for (const expected of ['第三方模型提供商', '自定义模型 API', '添加平台']) {
    if (!text.includes(expected)) {
      fail(`browser-check: provider panel did not show ${JSON.stringify(expected)}: ${JSON.stringify(text)}`);
    }
  }
  const providerTabs = await cdp.evaluate(
    `document.querySelectorAll('.settings-model-tab').length`,
  );
  if (providerTabs !== 2) {
    fail(`browser-check: provider panel has ${providerTabs} tabs, expected the DSH provider/custom pair`);
  }
  for (const removed of ['Claude subscription', 'ChatGPT / Codex', '内置线路']) {
    if (text.includes(removed)) {
      fail(`browser-check: provider panel still lists a subscription line ${JSON.stringify(removed)}`);
    }
  }

  // The model page is now custom-platform only. Opening the add panel proves
  // the form renders without any subscription cards; the gate does not save a
  // platform, because saving a key would make it the current line and the turn
  // later in this gate still expects the scripted provider.
  await clickSelector(
    cdp,
    '[data-testid="settings-custom-add"]',
    timeoutMs,
    'the custom platform add button',
  );
  await waitSelector(cdp, '[data-testid="settings-provider-setup"]', timeoutMs, 'provider setup panel');
  for (const field of [
    'settings-custom-id',
    'settings-custom-label',
    'settings-custom-base-url',
    'settings-custom-api',
    'settings-custom-key',
    'settings-custom-key-toggle',
    'settings-custom-discover',
  ]) {
    await waitSelector(cdp, `[data-testid="${field}"]`, timeoutMs, `provider field ${field}`);
  }
  const keyBefore = await cdp.evaluate(
    `document.querySelector('[data-testid="settings-custom-key"]')?.type ?? null`,
  );
  await cdp.evaluate(
    `document.querySelector('[data-testid="settings-custom-key-toggle"]')?.click(); true`,
  );
  await waitForExpression(
    cdp,
    `document.querySelector('[data-testid="settings-custom-key"]')?.type === 'text'`,
    timeoutMs,
    'the provider key to be revealed',
  );
  if (keyBefore !== 'password') {
    fail(`browser-check: provider key started as ${JSON.stringify(keyBefore)}, expected password`);
  }
  const panelGeometry = await cdp.evaluate(`(() => {
    const panel = document.querySelector('[data-testid="settings-provider-setup"]');
    const rect = panel?.getBoundingClientRect();
    return {
      width: rect?.width ?? 0,
      overflow: document.documentElement.scrollWidth > window.innerWidth,
    };
  })()`);
  if (panelGeometry.width > 700) {
    fail(`browser-check: provider form is ${panelGeometry.width}px wide, expected the DSH single column`);
  }
  if (panelGeometry.overflow) {
    fail('browser-check: provider form caused horizontal overflow');
  }
  await clickSelector(
    cdp,
    '[data-testid="settings-provider-setup-back"]',
    timeoutMs,
    'the provider setup back button',
  );
  await waitSelector(cdp, '[data-testid="settings-custom-add"]', timeoutMs, 'the custom platform list');

  // Skills and MCP are dedicated settings sections now. Each auto-loads from
  // the CLI process when its tab opens, so proving the populated list and the
  // refresh control also proves the browser -> server -> CLI seam without
  // mutating the temporary home.
  const openAdminSection = async (section, title, loadedSelector, refreshLabel) => {
    await clickSelector(
      cdp,
      `[data-testid="settings-nav-${section}"]`,
      timeoutMs,
      `the ${section} tab`,
    );
    await waitForExpression(
      cdp,
      `document.querySelector('#settings-${section}')?.hidden === false`,
      timeoutMs,
      `the ${section} section to become active`,
    );
    await waitSelector(
      cdp,
      `#settings-${section} .settings-capability-admin[aria-busy="false"]`,
      timeoutMs,
      `the ${section} capability admin panel`,
    );
    await waitSelector(
      cdp,
      `#settings-${section} ${loadedSelector}`,
      timeoutMs,
      `the ${section} loaded capability list`,
    );
    const labels = await cdp.evaluate(
      `(document.querySelector('#settings-${section} .settings-capability-admin')?.innerText || '')`,
    );
    if (!labels.includes(title)) {
      fail(`browser-check: ${section} capability panel is missing ${title}`);
    }
    const clicked = await cdp.evaluate(`(() => {
      const button = Array.from(document.querySelectorAll('#settings-${section} .settings-capability-admin button'))
        .find((node) => (node.textContent || '').trim() === ${JSON.stringify(refreshLabel)});
      if (!button) return false;
      button.click();
      return true;
    })()`);
    if (!clicked) {
      const available = await cdp.evaluate(
        `Array.from(document.querySelectorAll('#settings-${section} .settings-capability-admin button')).map((node) => (node.textContent || '').trim()).join(' | ')`,
      );
      fail(`browser-check: capability button ${refreshLabel} is missing (have: ${available})`);
    }
    await sleep(100);
    await waitForExpression(
      cdp,
      `document.querySelector('#settings-${section} .settings-capability-admin')?.getAttribute('aria-busy') === 'false'`,
      timeoutMs,
      `the ${section} refresh to finish`,
    );
    const error = await cdp.evaluate(
      `(document.querySelector('#settings-${section} .settings-capability-admin .banner-error')?.textContent || '').trim()`,
    );
    if (error !== '') fail(`browser-check: ${refreshLabel} failed: ${error}`);
    return labels;
  };
  const skillsLabels = await openAdminSection(
    'skills',
    '本地技能',
    '[data-testid="settings-skills-summary"]',
    '刷新技能列表',
  );
  if (!skillsLabels.includes('browser-gate-skill')) {
    fail('browser-check: the skills panel did not show the temporary fixture skill');
  }
  await openAdminSection(
    'mcp',
    'MCP 服务器',
    '[data-testid="settings-mcp-summary"]',
    '刷新 MCP 列表',
  );
  await clickSelector(cdp, '[data-testid="settings-close"]', timeoutMs, 'the settings close button');
  await waitForExpression(
    cdp,
    `document.querySelector('[data-testid="settings-page"]') === null`,
    timeoutMs,
    'the settings page to close',
  );
  return 'provider panel custom form only';
}

async function assertGoalPanel(cdp, timeoutMs) {
  const opener = '[data-testid="session-open-goal"]';
  await waitSelector(cdp, opener, timeoutMs, 'goal opener');
  await clickSelector(cdp, opener, timeoutMs, 'goal opener');
  await waitSelector(cdp, '.goal-panel', timeoutMs, 'goal panel');
  await waitVisible(cdp, '.goal-panel', timeoutMs, 'goal panel');
  const text = await cdp.evaluate(
    `(document.querySelector('.goal-panel')?.innerText || '').trim()`,
  );
  for (const expected of ['这个会话还没有目标', '要持续做什么', '记录目标']) {
    if (!text.includes(expected)) {
      fail(`browser-check: goal panel did not show ${JSON.stringify(expected)}: ${JSON.stringify(text)}`);
    }
  }
  // The Morrow root resets every button to bare text. The goal submit button
  // must still be a real button, not a 20px label that looks like a heading.
  const submit = await cdp.evaluate(`(() => {
    const button = document.querySelector('.goal-primary');
    if (button === null) return null;
    const style = getComputedStyle(button);
    const rect = button.getBoundingClientRect();
    return {
      height: rect.height,
      paddingLeft: parseFloat(style.paddingLeft),
      borderWidth: parseFloat(style.borderTopWidth),
      background: style.backgroundColor,
    };
  })()`);
  if (
    submit === null ||
    submit.height < 28 ||
    submit.paddingLeft < 8 ||
    submit.borderWidth < 1 ||
    submit.background === 'rgba(0, 0, 0, 0)'
  ) {
    fail(`browser-check: the goal submit button lost its button treatment: ${JSON.stringify(submit)}`);
  }
  await cdp.evaluate(
    `document.querySelector('.hs-utility .mo-canvas-close').click(); true`,
  );
  await waitForExpression(
    cdp,
    `document.querySelector('.hs-utility') === null`,
    timeoutMs,
    'the goal panel to close',
  );
  return 'goal panel open close';
}

async function assertDrawerButtonTreatment(cdp, timeoutMs) {
  const opener = '[data-testid="session-open-schedules"]';
  await waitSelector(cdp, opener, timeoutMs, 'schedules opener');
  await clickSelector(cdp, opener, timeoutMs, 'schedules opener');
  await waitSelector(cdp, '.hs-sched-primary', timeoutMs, 'schedules primary button');
  const schedule = await cdp.evaluate(`(() => {
    const button = document.querySelector('.hs-sched-primary');
    if (button === null) return null;
    const style = getComputedStyle(button);
    const rect = button.getBoundingClientRect();
    return {
      height: rect.height,
      paddingLeft: parseFloat(style.paddingLeft),
      borderWidth: parseFloat(style.borderTopWidth),
    };
  })()`);
  if (
    schedule === null ||
    schedule.height < 28 ||
    schedule.paddingLeft < 8 ||
    schedule.borderWidth < 1
  ) {
    fail(`browser-check: the schedules primary button lost its button treatment: ${JSON.stringify(schedule)}`);
  }
  await cdp.evaluate(`document.querySelector('.hs-utility-scrim').click(); true`);
  await waitForExpression(
    cdp,
    `document.querySelector('.hs-utility') === null`,
    timeoutMs,
    'the schedules panel to close',
  );
  return 'drawer buttons schedules';
}

async function assertApprovalTurn(cdp, provider, timeoutMs) {
  await submitComposer(cdp, APPROVAL_PROMPT, timeoutMs);

  const dialog = '.approval-dialog';
  await waitSelector(cdp, dialog, timeoutMs, 'approval dialog');
  await waitVisible(cdp, dialog, timeoutMs, 'approval dialog');
  const text = await cdp.evaluate(
    `(document.querySelector(${JSON.stringify(dialog)})?.innerText || '').trim()`,
  );
  for (const expected of ['工作区外访问', 'fs_write', GATE_TOOL_CALL, '范围：工作区外', '只对这一次调用生效']) {
    if (!text.includes(expected)) {
      fail(`browser-check: approval dialog did not show ${JSON.stringify(expected)}`);
    }
  }

  const allow = '.approval-actions .button-primary';
  await cdp.evaluate(`document.querySelector(${JSON.stringify(allow)}).click(); true`);
  await waitForExpression(
    cdp,
    `document.body.innerText.includes(${JSON.stringify(APPROVAL_REPLY)})`,
    timeoutMs,
    'the reply after the approval',
  );
  await waitForExpression(
    cdp,
    `document.querySelector(${JSON.stringify(dialog)}) === null`,
    timeoutMs,
    'the approval dialog to close',
  );
  if (provider.requests.length < 3) {
    fail(`browser-check: expected a request after the tool result, got ${provider.requests.length}`);
  }
  if (
    !provider.requests.some((request) =>
      (request.messages ?? []).some(
        (message) => message.role === 'tool' || message.role === 'function',
      ),
    )
  ) {
    fail('browser-check: the provider never received the tool result after the approval');
  }
  return `approval tool=${GATE_TOOL_CALL} reply=${JSON.stringify(APPROVAL_REPLY)} requests=${provider.requests.length}`;
}

async function assertPresentPreview(cdp, timeoutMs) {
  await submitComposer(cdp, PRESENT_PROMPT, timeoutMs);
  await waitForExpression(
    cdp,
    `document.body.innerText.includes(${JSON.stringify(PRESENT_REPLY)})`,
    timeoutMs,
    'the reply after presenting a file',
  );

  const tab = '[data-testid="dock-tab-presents"]';
  await waitSelector(cdp, tab, timeoutMs, 'presents tab');
  const tabWidth = await cdp.evaluate(
    `(() => { const el = document.querySelector(${JSON.stringify(tab)}); return el ? el.getBoundingClientRect().width : 0; })()`,
  );
  if (tabWidth < 1) {
    // The general workbench opens with the dock closed; a delivery event is
    // not a reason to force a column over the conversation.
    const toggle = '[data-testid="session-right-toggle"]';
    await waitVisible(cdp, toggle, timeoutMs, 'right toggle');
    await cdp.evaluate(`document.querySelector(${JSON.stringify(toggle)}).click(); true`);
  }
  await waitVisible(cdp, tab, timeoutMs, 'presents tab');
  await cdp.evaluate(`document.querySelector(${JSON.stringify(tab)}).click(); true`);
  await waitSelector(cdp, '.present-row .present-select', timeoutMs, 'present row');
  await cdp.evaluate(`document.querySelector('.present-row .present-select').click(); true`);

  const preview = '[data-artifact-preview]';
  await waitSelector(cdp, preview, timeoutMs, 'artifact preview');
  await waitVisible(cdp, preview, timeoutMs, 'artifact preview');
  await waitForExpression(
    cdp,
    `(document.querySelector(${JSON.stringify(preview)} + ' .artifact-markdown')?.innerText || '').includes(${JSON.stringify(PRESENT_MARKER)})`,
    timeoutMs,
    'the markdown preview to finish loading',
  );
  const text = await cdp.evaluate(
    `(document.querySelector(${JSON.stringify(preview)})?.innerText || '').trim()`,
  );
  const label = await cdp.evaluate(
    `document.querySelector(${JSON.stringify(preview)})?.getAttribute('aria-label') || ''`,
  );
  if (label !== '交付预览') {
    fail(`browser-check: artifact preview label is ${JSON.stringify(label)}`);
  }
  for (const expected of [PRESENT_FILE, PRESENT_MARKER]) {
    if (!text.includes(expected)) {
      fail(`browser-check: artifact preview did not show ${JSON.stringify(expected)}: ${JSON.stringify(text.slice(0, 300))}`);
    }
  }
  return `present preview ${PRESENT_FILE} markdown`;
}

/**
 * The five detail panels live in the right dock now, behind one tab. Open the
 * dock page first; every assertion below starts from this shared entry so a
 * closed dock is not mistaken for a missing control.
 */
async function openSessionDetails(cdp, timeoutMs) {
  const opened = await cdp.evaluate(`(() => {
    const button = document.querySelector('[data-testid="session-open-details"]');
    if (!button) return false;
    button.click();
    return true;
  })()`);
  if (!opened) {
    const state = await cdp.evaluate(`(() => ({
      hash: window.location.hash,
      header: document.querySelector('[data-testid="session-header"]') !== null,
      frame: document.querySelector('[data-testid="frame-centre"]') !== null,
      sessionTestIds: [...document.querySelectorAll('[data-testid^="session-"]')]
        .map((node) => node.getAttribute('data-testid')).slice(0, 40),
      text: (document.body.innerText || '').slice(0, 500),
    }))()`);
    fail(`browser-check: the session details button is missing: ${JSON.stringify(state)}`);
  }
  await waitSelector(cdp, '[data-testid="session-details-tab-tools"]', timeoutMs, 'session details tabs');
  await waitForExpression(
    cdp,
    `document.querySelector('.session-details-page') !== null`,
    timeoutMs,
    'the session details page',
  );
}

async function openDetailSection(cdp, section, timeoutMs) {
  const selector = `[data-testid="session-details-tab-${section}"]`;
  await waitSelector(cdp, selector, timeoutMs, `the ${section} details tab`);
  const selected = await cdp.evaluate(
    `document.querySelector(${JSON.stringify(selector)})?.getAttribute('aria-selected') === 'true'`,
  );
  if (!selected) {
    await cdp.evaluate(`document.querySelector(${JSON.stringify(selector)}).click(); true`);
  }
  await waitForExpression(
    cdp,
    `document.querySelector(${JSON.stringify(selector)})?.getAttribute('aria-selected') === 'true'`,
    timeoutMs,
    `the ${section} details tab to be selected`,
  );
  const panel = `[data-testid="session-details-panel-${section}"]`;
  await waitSelector(cdp, panel, timeoutMs, `the ${section} details panel`);
  await waitVisible(cdp, panel, timeoutMs, `the ${section} details panel`);
}

async function assertDeliveryAndTeams(cdp, timeoutMs) {
  await openSessionDetails(cdp, timeoutMs);
  const tabs = await cdp.evaluate(`(() => {
    const list = document.querySelector('.session-details-page [role="tablist"]');
    if (!list) return { ok: false, why: 'no details tablist' };
    const names = Array.from(list.querySelectorAll('[role="tab"]')).map((node) =>
      (node.textContent || '').trim(),
    );
    const selected = list.querySelector('[role="tab"][aria-selected="true"]');
    return { ok: names.length === 5 && selected !== null, names };
  })()`);
  if (!tabs.ok) {
    fail(`browser-check: session details tabs: ${JSON.stringify(tabs)}`);
  }

  await openDetailSection(cdp, 'delivery', timeoutMs);
  const delivery = '[data-testid="delivery-panel"]';
  await waitSelector(cdp, delivery, timeoutMs, 'delivery panel');
  const opened = await cdp.evaluate(
    `document.querySelector(${JSON.stringify(delivery)})?.hasAttribute('open') === true`,
  );
  if (!opened) {
    await cdp.evaluate(`document.querySelector(${JSON.stringify(delivery)} + ' > summary').click(); true`);
  }
  await waitForExpression(
    cdp,
    `document.querySelector(${JSON.stringify(delivery)})?.hasAttribute('open') === true`,
    timeoutMs,
    'the delivery panel to be open',
  );
  await waitForExpression(
    cdp,
    `(document.querySelector(${JSON.stringify(delivery)})?.innerText || '').includes('还没有记录')`,
    timeoutMs,
    'the empty delivery report',
  );
  const deliveryText = await cdp.evaluate(
    `(document.querySelector(${JSON.stringify(delivery)})?.innerText || '').trim()`,
  );
  for (const expected of [
    'verify 仍由命令行运行',
    '创建 PR',
    'h-agent verify --session',
    'h-agent pr --session',
    'GitHub 系统凭据',
  ]) {
    if (!deliveryText.includes(expected)) {
      fail(`browser-check: delivery panel did not show ${JSON.stringify(expected)}: ${JSON.stringify(deliveryText.slice(0, 300))}`);
    }
  }
  await waitForExpression(
    cdp,
    `/^(已保存|未保存) · windows-credential-manager$/.test((document.querySelector('[data-testid="github-credential-status"]')?.innerText || '').trim())`,
    timeoutMs,
    'the credential status',
  );
  const credentialStatus = await cdp.evaluate(
    `(document.querySelector('[data-testid="github-credential-status"]')?.innerText || '').trim()`,
  );
  if (!/^(已保存|未保存) · windows-credential-manager$/.test(credentialStatus)) {
    fail(`browser-check: credential status is ${JSON.stringify(credentialStatus)}`);
  }
  const credentialInput = await cdp.evaluate(
    `document.querySelector('[data-testid="github-token-input"]') !== null`,
  );
  if (!credentialInput) {
    fail('browser-check: the saved-credential input is not rendered beside the PR form');
  }

  await openDetailSection(cdp, 'teams', timeoutMs);
  await waitSelector(cdp, '.teams-dispatch', timeoutMs, 'team dispatch form');
  const teamsText = await cdp.evaluate(
    `(document.querySelector('.teams')?.innerText || '').trim()`,
  );
  for (const expected of ['团队任务板', '队伍', '派工']) {
    if (!teamsText.includes(expected)) {
      fail(`browser-check: team boards did not show ${JSON.stringify(expected)}: ${JSON.stringify(teamsText.slice(0, 300))}`);
    }
  }
  await waitSelector(cdp, '.teams-dispatch-team + datalist', timeoutMs, 'team roster datalist');
  const rosterWired = await cdp.evaluate(
    `(() => { const input = document.querySelector('.teams-dispatch-team'); return input instanceof HTMLInputElement && input.list !== null && input.list.options.length >= 0; })()`,
  );
  if (!rosterWired) {
    fail('browser-check: the team dispatch input is not wired to the roster datalist');
  }
  return `details tabs ${tabs.names.join(' / ')}; delivery empty read-only panel; team boards roster datalist and dispatch form`;
}

/**
 * The subagent window is the one surface where the browser must read a second
 * session log without replacing the first. Create a real child through the
 * details panel, open its transcript from the row, and pin both facts: the child
 * prompt is visible in the window, and the parent transcript still has width
 * behind it. jsdom can prove neither the second log read nor the geometry.
 */
async function assertSubagentWindow(cdp, timeoutMs, screenshotDir) {
  await openSessionDetails(cdp, timeoutMs);
  await openDetailSection(cdp, 'subagents', timeoutMs);
  const spawn = await cdp.evaluate(`(() => {
    const button = Array.from(document.querySelectorAll('.subagents button'))
      .find((node) => (node.textContent || '').trim() === '新建子代理');
    if (!button) return false;
    button.click();
    return true;
  })()`);
  if (!spawn) {
    fail('browser-check: the subagent create button is missing');
  }
  await waitSelector(cdp, '.subagents-spawn-form .subagent-prompt-text', timeoutMs, 'subagent prompt box');
  const typed = await cdp.evaluate(`(() => {
    const input = document.querySelector('.subagents-spawn-form .subagent-prompt-text');
    if (!(input instanceof HTMLTextAreaElement)) return '';
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    setter.call(input, ${JSON.stringify(SUBAGENT_PROMPT)});
    input.dispatchEvent(new Event('input', { bubbles: true }));
    return input.value;
  })()`);
  if (typed !== SUBAGENT_PROMPT) {
    fail(`browser-check: the subagent prompt box kept ${JSON.stringify(typed)}`);
  }
  const submitted = await cdp.evaluate(`(() => {
    const form = document.querySelector('.subagents-spawn-form');
    if (!form) return false;
    const button = Array.from(form.querySelectorAll('button'))
      .find((node) => (node.textContent || '').trim() === '创建');
    if (!button || button.disabled) return false;
    button.click();
    return true;
  })()`);
  if (!submitted) {
    fail('browser-check: the subagent create button never became clickable');
  }

  // The row reaches the catalogue before the child's model turn finishes; the
  // window then pages the child log until the prompt is there.
  await waitSelector(cdp, '.subagent-open', timeoutMs, 'the subagent conversation button');
  const childLabel = await cdp.evaluate(
    `(document.querySelector('.subagent-name')?.textContent || '').trim()`,
  );
  await clickSelector(cdp, '.subagent-open', timeoutMs, 'the subagent conversation button');
  await waitVisible(cdp, '[data-testid="subagent-window"]', timeoutMs, 'the subagent window');
  await waitForExpression(
    cdp,
    `(document.querySelector('[data-testid="subagent-window"]')?.innerText || '').includes(${JSON.stringify(SUBAGENT_PROMPT)})`,
    30_000,
    'the child prompt in the subagent window',
  );

  // The window slides in over 160ms. Measuring mid-animation reads the offset
  // transform (`translateX(14px)`) as if the window were outside the viewport.
  await new Promise((resolve) => setTimeout(resolve, 220));

  const geometry = await cdp.evaluate(`(() => {
    const win = document.querySelector('[data-testid="subagent-window"]');
    const parent = document.querySelector('.screen-session .chatview-host, .screen-session .transcript');
    if (!win || !parent) return { ok: false, why: 'window or parent transcript missing' };
    const w = win.getBoundingClientRect();
    const p = parent.getBoundingClientRect();
    return {
      ok: true,
      windowWidth: Math.round(w.width),
      rightGap: Math.round(window.innerWidth - w.right),
      parentWidth: Math.round(p.width),
      parentHeight: Math.round(p.height),
    };
  })()`);
  if (!geometry.ok) {
    fail(`browser-check: subagent window geometry: ${JSON.stringify(geometry)}`);
  }
  if (geometry.windowWidth < 360 || geometry.windowWidth > 480) {
    fail(`browser-check: subagent window width is ${String(geometry.windowWidth)}px`);
  }
  if (geometry.rightGap !== 0) {
    fail(`browser-check: subagent window is ${String(geometry.rightGap)}px from the right edge`);
  }
  // The window may cover the dock, never the whole centre column: the parent
  // conversation is the context the reader opened the child to understand.
  if (geometry.parentWidth < 200 || geometry.parentHeight < 200) {
    fail(`browser-check: parent transcript is not still visible: ${JSON.stringify(geometry)}`);
  }

  const label = await cdp.evaluate(
    `(document.querySelector('.subagent-window-title')?.textContent || '').trim()`,
  );
  if (label === '' || (childLabel !== '' && label !== childLabel)) {
    fail(`browser-check: subagent window title is ${JSON.stringify(label)}, row name ${JSON.stringify(childLabel)}`);
  }

  // Keep visual evidence of the one surface the DOM tests cannot see: the
  // window over the parent, with the child transcript inside it.
  if (screenshotDir) {
    await capture(cdp, path.join(screenshotDir, 'subagent-window-1440.png'));
  }

  await clickSelector(cdp, '[data-testid="subagent-window-close"]', timeoutMs, 'the subagent window close button');
  await waitForExpression(
    cdp,
    `document.querySelector('[data-testid="subagent-window"]') === null`,
    timeoutMs,
    'the subagent window to close',
  );
  const parentAfter = await cdp.evaluate(`(() => {
    const parent = document.querySelector('.screen-session .chatview-host, .screen-session .transcript');
    return parent ? Math.round(parent.getBoundingClientRect().width) : 0;
  })()`);
  if (parentAfter !== geometry.parentWidth) {
    fail(`browser-check: closing the child window changed the parent width from ${String(geometry.parentWidth)} to ${String(parentAfter)}`);
  }
  return `subagent window child=${JSON.stringify(label)} parent=${String(geometry.parentWidth)}px`;
}

/// Checks that the shell is usable without seeing it: every visible control has
/// a name a screen reader can announce, form fields have a label, and there is
/// exactly one main landmark. This is deliberately a page-wide gate rather than
/// a per-component test — a control that loses its label in an unfamiliar panel
/// is exactly the regression a component test would miss.
async function assertAccessibility(cdp) {
  const audit = await cdp.evaluate(`(() => {
    const visible = (el) => {
      const style = getComputedStyle(el);
      return el.getClientRects().length > 0 && style.visibility !== 'hidden' && style.display !== 'none';
    };
    const byId = (id) => document.getElementById(id);
    const nameOf = (el) => {
      const labelledBy = (el.getAttribute('aria-labelledby') || '')
        .split(/\\s+/)
        .filter(Boolean)
        .map((id) => byId(id)?.textContent || '')
        .join(' ')
        .trim();
      return (
        (el.getAttribute('aria-label') || '').trim() ||
        labelledBy ||
        (el.getAttribute('title') || '').trim() ||
        (el.innerText || el.textContent || '').trim()
      );
    };
    const labelled = (el) => {
      if ((el.getAttribute('aria-label') || '').trim()) return true;
      if ((el.getAttribute('aria-labelledby') || '').trim()) return true;
      if (el.closest('label')) return true;
      const id = el.getAttribute('id');
      return Boolean(id && document.querySelector('label[for="' + CSS.escape(id) + '"]'));
    };
    const buttons = [...document.querySelectorAll('button')].filter(visible);
    const unnamedButtons = buttons
      .filter((el) => !nameOf(el))
      .map((el) => el.outerHTML.slice(0, 160));
    const fields = [...document.querySelectorAll('input, select, textarea')]
      .filter(visible)
      .filter((el) => !['hidden', 'submit', 'button', 'reset'].includes((el.getAttribute('type') || '').toLowerCase()));
    const unlabeledFields = fields
      .filter((el) => !labelled(el))
      .map((el) => el.outerHTML.slice(0, 160));
    const ids = [...document.querySelectorAll('[id]')].map((el) => el.id);
    const duplicateIds = [...new Set(ids.filter((id, index) => ids.indexOf(id) !== index))];
    const mains = [...document.querySelectorAll('main, [role="main"]')].filter(visible);
    return {
      buttons: buttons.length,
      unnamedButtons,
      fields: fields.length,
      unlabeledFields,
      duplicateIds,
      mains: mains.length,
    };
  })()`);

  const problems = [];
  if (audit.unnamedButtons.length) {
    problems.push(`${audit.unnamedButtons.length} unnamed button(s): ${audit.unnamedButtons.join(' | ')}`);
  }
  if (audit.unlabeledFields.length) {
    problems.push(`${audit.unlabeledFields.length} unlabeled field(s): ${audit.unlabeledFields.join(' | ')}`);
  }
  if (audit.duplicateIds.length) {
    problems.push(`duplicate id(s): ${audit.duplicateIds.join(', ')}`);
  }
  if (audit.mains !== 1) {
    problems.push(`expected one main landmark, found ${audit.mains}`);
  }
  if (problems.length) fail(`browser-check: accessibility: ${problems.join('; ')}`);
  return `a11y ${audit.buttons} buttons named, ${audit.fields} fields labelled, one main landmark`;
}

async function assertDiagnostics(cdp, timeoutMs) {
  const before = await cdp.evaluate('location.hash');
  await cdp.evaluate("location.hash = '#/settings'");
  await waitSelector(cdp, '[data-testid="settings-page"]', timeoutMs, 'settings page');
  await clickSelector(cdp, '[data-testid="settings-nav-maintenance"]', timeoutMs, 'maintenance tab');
  await waitSelector(
    cdp,
    '[data-testid="settings-doctor-checks"], [data-testid="settings-doctor-error"]',
    timeoutMs,
    'doctor report',
  );

  const result = await cdp.evaluate(`(() => {
    const error = document.querySelector('[data-testid="settings-doctor-error"]');
    const rows = [...document.querySelectorAll('[data-testid="settings-doctor-check"]')];
    return {
      error: error ? (error.innerText || '').trim() : '',
      rows: rows.length,
      ok: rows.filter((row) => row.dataset.status === 'ok').length,
      skip: rows.filter((row) => row.dataset.status === 'skip').length,
      empty: document.querySelector('[data-testid="settings-doctor-empty"]') !== null,
    };
  })()`);
  if (result.error) fail(`browser-check: diagnostics failed: ${result.error}`);
  if (result.rows < 8) fail(`browser-check: diagnostics returned ${result.rows} checks`);
  if (result.empty) fail('browser-check: diagnostics painted an empty report as a report');

  await cdp.evaluate(`location.hash = ${JSON.stringify(before)}`);
  await waitSelector(cdp, '[data-testid="frame-centre"]', timeoutMs, 'session frame after diagnostics');
  return `diagnostics ${result.rows} checks (${result.ok} ok, ${result.skip} skip)`;
}

/// The index panel is the one settings section that writes. The gate exercises
/// both halves against the real CLI-installed handle: the initial read must
/// distinguish "missing" from "zero rows", and the rebuild must return totals
/// from the new index. The gate's temp home makes the rebuild disposable.
async function assertIndex(cdp, timeoutMs) {
  const before = await cdp.evaluate('location.hash');
  await cdp.evaluate("location.hash = '#/settings'");
  await waitSelector(cdp, '[data-testid="settings-page"]', timeoutMs, 'settings page for index');
  await clickSelector(cdp, '[data-testid="settings-nav-maintenance"]', timeoutMs, 'maintenance tab for index');
  await waitSelector(
    cdp,
    '[data-testid="settings-index-summary"], [data-testid="settings-index-missing"], [data-testid="settings-index-error"]',
    timeoutMs,
    'index status',
  );

  const initial = await cdp.evaluate(`(() => {
    const error = document.querySelector('[data-testid="settings-index-error"]');
    return {
      error: error ? (error.innerText || '').trim() : '',
      missing: document.querySelector('[data-testid="settings-index-missing"]') !== null,
      summary: (document.querySelector('[data-testid="settings-index-summary"]')?.innerText || '').trim(),
    };
  })()`);
  if (initial.error) fail(`browser-check: index read failed: ${initial.error}`);
  if (!initial.missing && initial.summary === '') {
    fail('browser-check: index panel showed neither totals nor a missing-index state');
  }

  await clickSelector(cdp, '[data-testid="settings-index-rebuild"]', timeoutMs, 'rebuild index button');
  await waitSelector(
    cdp,
    '[data-testid="settings-index-rebuilt"], [data-testid="settings-index-error"]',
    timeoutMs,
    'index rebuild result',
  );
  const rebuilt = await cdp.evaluate(`(() => {
    const error = document.querySelector('[data-testid="settings-index-error"]');
    return {
      error: error ? (error.innerText || '').trim() : '',
      summary: (document.querySelector('[data-testid="settings-index-summary"]')?.innerText || '').trim(),
      mode: (document.querySelector('[data-testid="settings-index-mode"]')?.innerText || '').trim(),
      confirmed: document.querySelector('[data-testid="settings-index-rebuilt"]') !== null,
    };
  })()`);
  if (rebuilt.error) fail(`browser-check: index rebuild failed: ${rebuilt.error}`);
  if (!rebuilt.confirmed) fail('browser-check: rebuild finished without a confirmation');
  if (!/[0-9]+/.test(rebuilt.summary)) fail('browser-check: rebuilt index reported no totals');

  await cdp.evaluate(`location.hash = ${JSON.stringify(before)}`);
  await waitSelector(cdp, '[data-testid="frame-centre"]', timeoutMs, 'session frame after index');
  return `index ${rebuilt.summary} (${rebuilt.mode})`;
}

async function assertWideLayout(cdp) {
  const layout = await cdp.evaluate(
    `(() => {
      const screen = document.querySelector('.screen-session');
      if (screen === null) return null;
      const right = screen.getBoundingClientRect().right;
      const head = screen.querySelector('.hs-head');
      const delivery = screen.querySelector('.delivery-publish-form');
      const teams = screen.querySelector('.teams-dispatch');
      return {
        screen: { scrollWidth: screen.scrollWidth, clientWidth: screen.clientWidth },
        header: head === null ? null : { scrollWidth: head.scrollWidth, clientWidth: head.clientWidth },
        deliveryRight: delivery === null ? null : Math.round(delivery.getBoundingClientRect().right),
        teamsRight: teams === null ? null : Math.round(teams.getBoundingClientRect().right),
        right: Math.round(right),
      };
    })()`,
  );
  if (layout === null) return 'wide 1440px session column not mounted';
  if (layout.screen.scrollWidth > layout.screen.clientWidth + 1) {
    fail(`browser-check: wide session column scrolls horizontally: ${JSON.stringify(layout)}`);
  }
  if (layout.header !== null && layout.header.scrollWidth > layout.header.clientWidth + 1) {
    fail(`browser-check: wide session header overflows its column: ${JSON.stringify(layout)}`);
  }
  if (layout.deliveryRight !== null && layout.deliveryRight > layout.right + 1) {
    fail(`browser-check: wide PR form is clipped: ${JSON.stringify(layout)}`);
  }
  if (layout.teamsRight !== null && layout.teamsRight > layout.right + 1) {
    fail(`browser-check: wide team dispatch form is clipped: ${JSON.stringify(layout)}`);
  }
  return 'wide 1440px session column, header and forms fit';
}

async function assertNarrow(cdp, timeoutMs) {
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 700,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await waitSelector(cdp, '[data-testid="frame-drawer-open"]', timeoutMs, 'narrow drawer button');
  const drawerOpen = await cdp.evaluate(
    `getComputedStyle(document.querySelector('[data-testid="frame-drawer-open"]')).display !== 'none'`,
  );
  if (!drawerOpen) fail('browser-check: the narrow drawer button exists but is not displayed');
  const sidebarMode = await cdp.evaluate(
    `document.querySelector('[data-testid="frame-sidebar"]')?.className || ''`,
  );
  if (!sidebarMode.includes('frame-sidebar-drawer')) {
    fail(`browser-check: at 700px the sidebar is not in drawer mode: ${JSON.stringify(sidebarMode)}`);
  }
  const overflow = await cdp.evaluate(
    `(() => {
      const doc = document.documentElement;
      const form = document.querySelector('.delivery-publish-form');
      return {
        scrollWidth: doc.scrollWidth,
        clientWidth: doc.clientWidth,
        formRight: form === null ? null : Math.round(form.getBoundingClientRect().right),
        viewport: window.innerWidth,
      };
    })()`,
  );
  if (overflow.scrollWidth > overflow.clientWidth + 1) {
    fail(`browser-check: the 700px page scrolls horizontally: ${JSON.stringify(overflow)}`);
  }
  if (overflow.formRight !== null && overflow.formRight > overflow.viewport + 1) {
    fail(`browser-check: the PR form is clipped at 700px: ${JSON.stringify(overflow)}`);
  }
  // Below 1024px the right dock becomes a slide-over instead of a track, but
  // it must remain reachable from the header. The mask is the only way back
  // out that does not depend on a keyboard.
  await waitVisible(cdp, '[data-testid="session-right-toggle"]', timeoutMs, '700 right toggle');
  await cdp.evaluate(
    `document.querySelector('[data-testid="session-right-toggle"]').click(); true`,
  );
  await waitForExpression(
    cdp,
    `(() => {
      const el = document.querySelector('[data-testid="frame-right"]');
      return el !== null && el.classList.contains('frame-right-overlay')
        && el.getAttribute('data-right-open') === 'true'
        && el.getBoundingClientRect().width >= 500;
    })()`,
    timeoutMs,
    'the 700px right slide-over',
  );
  const overlay = await cdp.evaluate(`(() => {
    const panel = document.querySelector('[data-testid="frame-right"]');
    const mask = document.querySelector('[data-testid="frame-right-mask"]');
    return {
      dialog: panel?.getAttribute('role') || '',
      modal: panel?.getAttribute('aria-modal') || '',
      mask: mask !== null && getComputedStyle(mask).display !== 'none',
    };
  })()`);
  if (overlay.dialog !== 'dialog' || overlay.modal !== 'true' || !overlay.mask) {
    fail(`browser-check: the 700px right overlay is not modal: ${JSON.stringify(overlay)}`);
  }
  await cdp.evaluate(`document.querySelector('[data-testid="frame-right-mask"]').click(); true`);
  await waitForExpression(
    cdp,
    `(() => {
      const el = document.querySelector('[data-testid="frame-right"]');
      return el !== null && el.getAttribute('data-right-open') === 'false'
        && getComputedStyle(el).visibility === 'hidden';
    })()`,
    timeoutMs,
    'the 700px right slide-over to close from its mask',
  );
  return 'narrow 700px drawer button visible; right slide-over opens and closes; forms fit';
}

/// A phone-width chat column is where the session tools stop fitting on one
/// row and the reading-mode segment used to squeeze "Detailed" out of its own
/// overflow box. Both are layout contracts, not cosmetic preferences: every
/// control must stay inside the viewport and every reading mode must be whole.
async function assertPhone(cdp, timeoutMs) {
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 320,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false,
  });
  // The 700px checks above scroll the transcript to the delivery form. Return
  // the reading surface to its top before judging the phone header, so the
  // screenshot shows the header and the first rows instead of a mid-scroll
  // frame with the task bar covering the reading-mode bar.
  await cdp.evaluate(`(() => {
    // The 700px slide-over returns focus to its toggle. If that focus survives
    // the resize, the browser scrolls the session column sideways to reveal a
    // control that is now off-screen, which shifts every header rect.
    document.activeElement?.blur();
    document.querySelector('.chatview-stage')?.scrollTo(0, 0);
    document.querySelector('.screen-session')?.scrollTo(0, 0);
  })()`);
  // The header height changes as the tool rail wraps; let the layout settle
  // before measuring, or the screenshot catches the row half-way through it.
  await sleep(250);
  await waitSelector(cdp, '[data-testid="session-header"]', timeoutMs, 'phone session header');
  const layout = await cdp.evaluate(`(() => {
    const head = document.querySelector('[data-testid="session-header"]');
    const tools = [...document.querySelectorAll('.hs-tool')];
    const modes = [...document.querySelectorAll('.transcript-detail-option')];
    const bar = document.querySelector('.transcript-detail');
    const rect = (el) => el.getBoundingClientRect();
    const headRect = head === null ? null : rect(head);
    const headStyle = head === null ? null : getComputedStyle(head);
    return {
      tools: tools.length,
      head: headRect === null ? null : { left: Math.round(headRect.left), right: Math.round(headRect.right), top: Math.round(headRect.top), bottom: Math.round(headRect.bottom), height: Math.round(headRect.height), cssHeight: headStyle.height, minHeight: headStyle.minHeight, flexWrap: headStyle.flexWrap, inline: head.getAttribute('style'), scrollLeft: head.scrollLeft },
      toolRects: tools.map((el) => {
        const r = rect(el);
        return { text: (el.textContent || '').trim(), top: Math.round(r.top), bottom: Math.round(r.bottom), left: Math.round(r.left), right: Math.round(r.right) };
      }),
      toolsClipped: tools.filter((el) => {
        const r = rect(el);
        return r.left < -1 || r.right > window.innerWidth + 1
          || (headRect !== null && (r.top < headRect.top - 1 || r.bottom > headRect.bottom + 1));
      }).map((el) => (el.textContent || '').trim()),
      modes: modes.map((el) => (el.textContent || '').trim()),
      modesClipped: modes.filter((el) => {
        const r = rect(el);
        return bar === null || r.left < rect(bar).left - 1 || r.right > rect(bar).right + 1;
      }).map((el) => (el.textContent || '').trim()),
      scrollWidth: document.documentElement.scrollWidth,
      clientWidth: document.documentElement.clientWidth,
      viewportHeight: window.innerHeight,
      composer: (() => {
        const el = document.querySelector('.composer');
        if (el === null) return null;
        const r = rect(el);
        return { top: Math.round(r.top), bottom: Math.round(r.bottom), height: Math.round(r.height), position: getComputedStyle(el).position };
      })(),
      bars: (() => {
        const one = (sel) => {
          const el = document.querySelector(sel);
          if (el === null) return null;
          const r = rect(el);
          const s = getComputedStyle(el);
          return { top: Math.round(r.top), bottom: Math.round(r.bottom), height: Math.round(r.height), flex: s.flex, minH: s.minHeight };
        };
        return { task: one('.task-bar'), detail: one('.transcript-detail-bar'), host: one('.chatview-host'), status: one('.status-bar') };
      })(),
    };
  })()`);
  if (layout.tools !== 10) {
    fail(`browser-check: phone header rendered ${layout.tools} of 10 session tools: ${JSON.stringify(layout)}`);
  }
  if (layout.toolsClipped.length > 0) {
    fail(`browser-check: phone header clips session tools: ${JSON.stringify(layout)}`);
  }
  if (layout.modes.length !== 3 || layout.modesClipped.length > 0) {
    fail(`browser-check: phone reading-mode control clips an option: ${JSON.stringify(layout)}`);
  }
  if (layout.scrollWidth > layout.clientWidth + 1) {
    fail(`browser-check: the 320px page scrolls horizontally: ${JSON.stringify(layout)}`);
  }
  const bars = layout.bars;
  if (bars.host === null || bars.host.height < 200) {
    fail(`browser-check: phone chat host collapsed under the utility panels: ${JSON.stringify(layout)}`);
  }
  if (bars.task !== null && bars.detail !== null && bars.detail.top < bars.task.bottom - 1) {
    fail(`browser-check: phone task bar covers the reading-mode bar: ${JSON.stringify(layout)}`);
  }
  if (bars.detail !== null && bars.host !== null && bars.detail.bottom > bars.host.bottom + 1) {
    fail(`browser-check: phone reading-mode bar overflows the chat host: ${JSON.stringify(layout)}`);
  }
  if (layout.composer === null || layout.composer.position !== 'sticky') {
    fail(`browser-check: phone composer is not pinned while the page scrolls: ${JSON.stringify(layout)}`);
  }
  if (layout.composer.top < layout.head.bottom - 1) {
    fail(`browser-check: phone composer covers the session header: ${JSON.stringify(layout)}`);
  }
  if (layout.composer.bottom > layout.viewportHeight + 1) {
    fail(`browser-check: phone composer overflows the viewport: ${JSON.stringify(layout)}`);
  }
  if (bars.status === null) {
    fail(`browser-check: phone status bar is missing: ${JSON.stringify(layout)}`);
  } else {
    if (bars.status.bottom < layout.viewportHeight - 2 || bars.status.bottom > layout.viewportHeight + 1) {
      fail(`browser-check: phone status bar is not sitting on the viewport edge: ${JSON.stringify(layout)}`);
    }
    // The composer card keeps a small breathing gap above the status bar; it
    // must not float halfway up the page nor overlap the bar.
    if (layout.composer.bottom > bars.status.top + 1 || layout.composer.bottom < bars.status.top - 16) {
      fail(`browser-check: phone composer is not sitting on the status bar: ${JSON.stringify(layout)}`);
    }
  }
  // The phone header keeps one visible entry to the slide-over; inside it the
  // seven tabs lose their glyphs, so each tab must still carry a readable label
  // and an accessible name, and the close button must return focus to the toggle.
  await waitVisible(cdp, '[data-testid="session-right-toggle"]', timeoutMs, 'phone right toggle');
  await cdp.evaluate(`(() => {
    const el = document.querySelector('[data-testid="session-right-toggle"]');
    el.focus();
    el.click();
    return true;
  })()`);
  await waitForExpression(
    cdp,
    `(() => {
      const el = document.querySelector('[data-testid="frame-right"]');
      return el !== null && el.getAttribute('data-right-open') === 'true'
        && el.getBoundingClientRect().left <= 1
        && el.getBoundingClientRect().width >= window.innerWidth - 1;
    })()`,
    timeoutMs,
    'the phone right slide-over',
  );
  // The panel moves focus after the open state lands. A fast desktop browser
  // wins that race; the retry loop in AppFrame is what makes a slower hosted
  // runner reach the same state, and the wait below reports the DOM if it does
  // not.
  await waitForDockFocus(cdp, timeoutMs);
  const dock = await cdp.evaluate(`(() => {
    const panel = document.querySelector('[data-testid="dock-panel"]');
    const tabs = [...document.querySelectorAll('[data-testid^="dock-tab-"]')];
    const close = document.querySelector('[data-testid="dock-close"]');
    return {
      tabs: tabs.length,
      unnamed: tabs.filter((el) => !(el.getAttribute('aria-label') || '').trim()).length,
      clipped: tabs.filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width < 1 || r.left < -1 || r.right > window.innerWidth + 1;
      }).length,
      close: close !== null && close.getBoundingClientRect().width > 0,
      focus: document.activeElement?.getAttribute('data-testid') || '',
      rects: tabs.map((el) => {
        const r = el.getBoundingClientRect();
        return { testid: el.getAttribute('data-testid'), label: (el.getAttribute('aria-label') || '').trim(), left: Math.round(r.left), right: Math.round(r.right), width: Math.round(r.width) };
      }),
    };
  })()`);
  if (dock.tabs !== 7 || dock.unnamed > 0 || dock.clipped > 0 || !dock.close) {
    fail(`browser-check: the phone right slide-over is not usable: ${JSON.stringify(dock)}`);
  }
  if (dock.focus !== 'dock-close') {
    fail(`browser-check: opening the phone right slide-over did not move focus: ${JSON.stringify(dock)}`);
  }
  await cdp.evaluate(`document.querySelector('[data-testid="dock-close"]').click(); true`);
  await waitForExpression(
    cdp,
    `(() => {
      const el = document.querySelector('[data-testid="frame-right"]');
      return el !== null && el.getAttribute('data-right-open') === 'false'
        && getComputedStyle(el).visibility === 'hidden'
        && document.activeElement?.getAttribute('data-testid') === 'session-right-toggle';
    })()`,
    timeoutMs,
    'the phone right slide-over to close and return focus',
  );
  return 'phone 320px header wraps all ten tools; right slide-over opens and closes; composer holds the floor';
}

/**
 * The dedicated skills admin at phone width. The desktop check above proves
 * the read path; this one proves the panel is operable after the two-column
 * settings layout collapses. It reads (never writes) and uses the search box
 * against the fixture skill the temporary home always has.
 */
async function assertSettingsAdminPhone(cdp, timeoutMs, screenshotDir) {
  const previousHash = await cdp.evaluate(`window.location.hash`);
  await cdp.evaluate(`window.location.hash = '#/settings'; true`);
  await waitSelector(cdp, '[data-testid="settings-page"]', timeoutMs, 'the phone settings page');
  await clickSelector(cdp, '[data-testid="settings-nav-skills"]', timeoutMs, 'the phone skills tab');
  await waitForExpression(
    cdp,
    `document.querySelector('#settings-skills')?.hidden === false`,
    timeoutMs,
    'the phone skills section',
  );
  await waitSelector(
    cdp,
    '#settings-skills .settings-capability-admin[aria-busy="false"]',
    timeoutMs,
    'the phone capability admin',
  );
  await waitSelector(
    cdp,
    '#settings-skills [data-testid="settings-skills-summary"]',
    timeoutMs,
    'the phone skills summary',
  );

  const refreshed = await cdp.evaluate(`(() => {
    const button = Array.from(document.querySelectorAll('#settings-skills .settings-capability-admin button'))
      .find((node) => (node.textContent || '').trim() === '刷新技能列表');
    if (!button) return false;
    button.click();
    return true;
  })()`);
  if (!refreshed) fail('browser-check: phone capability button 刷新技能列表 is missing');
  await sleep(100);
  await waitForExpression(
    cdp,
    `document.querySelector('#settings-skills .settings-capability-admin')?.getAttribute('aria-busy') === 'false'`,
    timeoutMs,
    'the phone skills refresh to finish',
  );
  const refreshError = await cdp.evaluate(
    `(document.querySelector('#settings-skills .settings-capability-admin .banner-error')?.textContent || '').trim()`,
  );
  if (refreshError !== '') fail(`browser-check: phone 刷新技能列表 failed: ${refreshError}`);

  const measure = async () => cdp.evaluate(`(() => {
    const admin = document.querySelector('.settings-capability-admin');
    const blocks = [...document.querySelectorAll('.settings-capability-admin .settings-capability-block')];
    const cards = [...document.querySelectorAll('.settings-capability-admin .settings-admin-card')];
    const search = document.querySelector('.settings-capability-admin .settings-admin-search input');
    const rect = (el) => el.getBoundingClientRect();
    return {
      viewport: window.innerWidth,
      docScroll: document.documentElement.scrollWidth,
      adminRight: admin === null ? null : Math.round(rect(admin).right),
      blockOverflow: blocks.filter((el) => el.scrollWidth > el.clientWidth + 1).length,
      blockRight: blocks.map((el) => Math.round(rect(el).right)),
      cards: cards.length,
      cardsOutside: cards.filter((el) => rect(el).right > window.innerWidth + 1 || rect(el).left < -1).length,
      search: search === null ? null : {
        width: Math.round(rect(search).width),
        right: Math.round(rect(search).right),
      },
    };
  })()`);

  let layout = await measure();
  if (layout.docScroll > layout.viewport + 1) {
    fail(`browser-check: phone settings scroll horizontally at the admin panel: ${JSON.stringify(layout)}`);
  }
  if (layout.blockOverflow > 0 || layout.blockRight.some((right) => right > layout.viewport + 1)) {
    fail(`browser-check: phone capability blocks overflow their column: ${JSON.stringify(layout)}`);
  }
  if (layout.cardsOutside > 0) {
    fail(`browser-check: phone capability cards are clipped: ${JSON.stringify(layout)}`);
  }
  if (layout.cards < 1) {
    fail(`browser-check: the phone capability admin has no cards to judge: ${JSON.stringify(layout)}`);
  }

  if (layout.search === null) {
    fail('browser-check: phone capability admin is missing the fixture skill search box');
  }
  if (layout.search.width < 120 || layout.search.right > layout.viewport + 1) {
    fail(`browser-check: phone capability search is unusable: ${JSON.stringify(layout)}`);
  }
  // Search is a real control, not a decorative input: typing narrows the list
  // and the no-match state offers a way back.
  const typed = await cdp.evaluate(`(() => {
    const input = document.querySelector('#settings-skills .settings-admin-search input');
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(input, 'no-such-capability-xyz');
    input.dispatchEvent(new Event('input', { bubbles: true }));
    return input.value;
  })()`);
  if (typed !== 'no-such-capability-xyz') {
    fail('browser-check: phone capability search did not accept input');
  }
  await waitSelector(
    cdp,
    '#settings-skills [data-testid="settings-skills-nomatch"]',
    timeoutMs,
    'a phone capability no-match state',
  );
  const cleared = await cdp.evaluate(`(() => {
    const button = Array.from(document.querySelectorAll('#settings-skills .settings-capability-admin button'))
      .find((node) => (node.textContent || '').trim() === '清除搜索');
    if (!button) return false;
    button.click();
    return true;
  })()`);
  if (!cleared) fail('browser-check: phone capability search has no clear action');
  await waitForExpression(
    cdp,
    `!document.querySelector('#settings-skills [data-testid="settings-skills-nomatch"]')`,
    timeoutMs,
    'the phone capability search to clear',
  );
  layout = await measure();

  if (screenshotDir) {
    await cdp.evaluate(
      `document.querySelector('.settings-capability-admin')?.scrollIntoView({ block: 'start' }); true`,
    );
    await sleep(250);
    await capture(cdp, path.join(screenshotDir, 'settings-admin-320.png'));
  }
  await clickSelector(cdp, '[data-testid="settings-close"]', timeoutMs, 'the phone settings close button');
  await waitForExpression(
    cdp,
    `document.querySelector('[data-testid="settings-page"]') === null`,
    timeoutMs,
    'the phone settings page to close',
  );
  // Closing Settings may land on the new-session page. The phone checks after
  // this one need the session they were reading, so restore exactly the hash
  // the reader came from instead of assuming a route.
  if (previousHash !== '' && previousHash !== '#/settings') {
    const currentHash = await cdp.evaluate(`window.location.hash`);
    if (currentHash !== previousHash) {
      await cdp.evaluate(`window.location.hash = ${JSON.stringify(previousHash)}; true`);
      await waitSelector(cdp, '[data-testid="session-header"]', timeoutMs, 'the restored phone session');
    }
  }
  return `phone settings admin blocks=${layout.blockRight.length} cards=${layout.cards} search=${layout.search === null ? 'empty' : layout.search.width + 'px'} no horizontal overflow`;
}

/**
 * The phone form of the same window: full width, with a scrim, and a header
 * that still has room for the title and both actions. A desktop-only window
 * that clips its close button on a phone is not a window, it is a trap.
 */
async function assertSubagentWindowPhone(cdp, timeoutMs, screenshotDir) {
  await openSessionDetails(cdp, timeoutMs);
  await openDetailSection(cdp, 'subagents', timeoutMs);
  // The details panel mounts before the subagent tree finishes its REST read
  // (SubagentPanel returns null while tree is null), so querying the row now
  // races the response. Wait for the row itself, not just the panel.
  await waitSelector(cdp, '.subagent-open', timeoutMs, 'the phone subagent conversation button');
  const opened = await cdp.evaluate(`(() => {
    const button = document.querySelector('.subagent-open');
    if (!button) return false;
    button.click();
    return true;
  })()`);
  if (!opened) fail('browser-check: the phone subagent conversation button is missing');
  await waitVisible(cdp, '[data-testid="subagent-window"]', timeoutMs, 'the phone subagent window');
  await waitForExpression(
    cdp,
    `(document.querySelector('[data-testid="subagent-window"]')?.innerText || '').includes(${JSON.stringify(SUBAGENT_PROMPT)})`,
    30_000,
    'the child prompt in the phone subagent window',
  );
  await new Promise((resolve) => setTimeout(resolve, 220));
  const geometry = await cdp.evaluate(`(() => {
    const win = document.querySelector('[data-testid="subagent-window"]');
    const title = document.querySelector('.subagent-window-title');
    const actions = document.querySelector('.subagent-window-actions');
    const close = document.querySelector('[data-testid="subagent-window-close"]');
    if (!win || !title || !actions || !close) return { ok: false };
    const w = win.getBoundingClientRect();
    const t = title.getBoundingClientRect();
    const a = actions.getBoundingClientRect();
    const c = close.getBoundingClientRect();
    return {
      ok: true,
      width: Math.round(w.width),
      left: Math.round(w.left),
      titleRight: Math.round(t.right),
      actionsLeft: Math.round(a.left),
      closeVisible: c.width > 0 && c.right <= window.innerWidth + 1,
    };
  })()`);
  if (!geometry.ok) fail('browser-check: the phone subagent window lost its header parts');
  if (geometry.width < 300 || geometry.left > 1) {
    fail(`browser-check: the phone subagent window is not full width: ${JSON.stringify(geometry)}`);
  }
  if (geometry.titleRight > geometry.actionsLeft + 1 || !geometry.closeVisible) {
    fail(`browser-check: the phone subagent header overlaps its actions: ${JSON.stringify(geometry)}`);
  }
  if (screenshotDir) {
    await capture(cdp, path.join(screenshotDir, 'subagent-window-320.png'));
  }
  await clickSelector(cdp, '[data-testid="subagent-window-close"]', timeoutMs, 'the phone subagent window close button');
  await waitForExpression(
    cdp,
    `document.querySelector('[data-testid="subagent-window"]') === null`,
    timeoutMs,
    'the phone subagent window to close',
  );
  return `phone subagent window ${String(geometry.width)}px full-width, header intact`;
}

/**
 * The host shell is its own product surface: the classic checks above never
 * mount it. This drives the real thing at 1440px — preset switch, tabs, and a
 * pointer drag that produces the live width hint — so a DOM-only test cannot
 * pass while the shipped layout is broken.
 */
async function assertHostPanels(cdp, timeoutMs, screenshotDir) {
  await cdp.evaluate(`window.location.hash = '#/host'; true`);
  await waitSelector(cdp, '[data-testid="host-shell"]', timeoutMs, 'the host shell');
  // The host opens in the board variant; the dockable panel layout this check
  // drives is one menu action away. Switch explicitly instead of assuming the
  // old default shell.
  const isBoard = await cdp.evaluate(
    `document.querySelector('[data-testid="host-shell"][data-variant="board"]') !== null`,
  );
  if (isBoard) {
    const menuOpened = await cdp.evaluate(`(() => {
      const button = Array.from(document.querySelectorAll('.bd-chat-head .bd-btn'))
        .find((node) => (node.textContent || '').trim() === '面板');
      if (!button) return false;
      button.click();
      return true;
    })()`);
    if (!menuOpened) fail('browser-check: the board host has no panel menu');
    await waitSelector(cdp, '.mo-host-menu', timeoutMs, 'the board panel menu');
    const workbench = await cdp.evaluate(`(() => {
      const button = Array.from(document.querySelectorAll('.bd-menu-actions button'))
        .find((node) => (node.textContent || '').trim() === '可停靠工作台');
      if (!button) return false;
      button.click();
      return true;
    })()`);
    if (!workbench) fail('browser-check: the board menu has no dockable workbench action');
    await waitSelector(cdp, '.mo-host-preset', timeoutMs, 'the dockable workbench presets');
  }
  const switched = await cdp.evaluate(`(() => {
    const button = Array.from(document.querySelectorAll('.mo-host-preset'))
      .find((node) => (node.textContent || '').trim() === '编程');
    if (!button) return false;
    button.click();
    return true;
  })()`);
  if (!switched) fail('browser-check: the host has no Coding preset');
  await waitSelector(cdp, '.mo-host-right', timeoutMs, 'the host right rail');
  await waitVisible(cdp, '.mo-host-right', timeoutMs, 'the host right rail');

  const tabs = await cdp.evaluate(
    `Array.from(document.querySelectorAll('.mo-host-right .mo-host-tab-label'))
      .map((node) => (node.textContent || '').trim())`,
  );
  if (!tabs.includes('文件') || !tabs.includes('改动') || !tabs.includes('浏览器')) {
    fail(`browser-check: Coding right rail tabs are ${JSON.stringify(tabs)}`);
  }
  const bottomTabs = await cdp.evaluate(
    `Array.from(document.querySelectorAll('.mo-host-bottom .mo-host-tab-label'))
      .map((node) => (node.textContent || '').trim())`,
  );
  if (!bottomTabs.includes('终端')) {
    fail(`browser-check: Coding bottom tabs are ${JSON.stringify(bottomTabs)}`);
  }

  const grip = await cdp.evaluate(`(() => {
    const node = document.querySelector('.mo-host-resize-left');
    if (!node) return null;
    node.focus();
    const rect = node.getBoundingClientRect();
    return {
      focused: document.activeElement === node,
      x: rect.left + rect.width / 2,
      y: rect.top + Math.min(rect.height / 2, 240),
    };
  })()`);
  if (grip === null) fail('browser-check: the host right rail has no resize grip');
  if (!grip.focused) fail('browser-check: the host resize grip cannot take keyboard focus');
  const before = await waitForRailWidth(cdp, 420, timeoutMs);
  // Keyboard, not synthetic pointer drags: CDP mouse events are flaky on the
  // Windows runner, and the keyboard path is the accessible one users need.
  await cdp.send('Input.dispatchKeyEvent', {
    type: 'keyDown',
    key: 'ArrowRight',
    code: 'ArrowRight',
    windowsVirtualKeyCode: 39,
    nativeVirtualKeyCode: 39,
  });
  await cdp.send('Input.dispatchKeyEvent', {
    type: 'keyUp',
    key: 'ArrowRight',
    code: 'ArrowRight',
    windowsVirtualKeyCode: 39,
    nativeVirtualKeyCode: 39,
  });

  let after = before;
  const widthStarted = Date.now();
  while (Date.now() - widthStarted < 2_000) {
    after = await cdp.evaluate(
      `document.querySelector('.mo-host-right').getBoundingClientRect().width`,
    );
    if (Math.abs(after - before) > 0.5) break;
    await sleep(50);
  }
  if (!(after < before)) {
    const state = await cdp.evaluate(`(() => {
      const body = document.querySelector('.mo-host-body');
      return {
        viewport: window.innerWidth + 'x' + window.innerHeight,
        bodyStyle: body?.getAttribute('style') || '',
        rightVar: body ? getComputedStyle(body).getPropertyValue('--mo-host-right') : '',
        panels: document.querySelectorAll('.mo-host-right').length,
      };
    })()`);
    fail(
      `browser-check: ArrowRight did not shrink the right rail (${before} -> ${after}, ${JSON.stringify(state)})`,
    );
  }

  await cdp.evaluate(
    `document.querySelector('.mo-host-resize-left').dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); true`,
  );
  let reset = after;
  const resetStarted = Date.now();
  while (Date.now() - resetStarted < 2_000) {
    reset = await cdp.evaluate(
      `document.querySelector('.mo-host-right').getBoundingClientRect().width`,
    );
    if (Math.abs(reset - before) < 0.5) break;
    await sleep(50);
  }
  if (Math.abs(reset - before) > 0.5) {
    fail(`browser-check: double-click did not restore the right rail (${after} -> ${reset})`);
  }
  if (screenshotDir) {
    await capture(cdp, path.join(screenshotDir, 'host-coding-1440.png'));
  }

  const presetLabels = await cdp.evaluate(
    `Array.from(document.querySelectorAll('.mo-host-preset'))
      .map((node) => (node.textContent || '').trim())`,
  );
  // Four presets in the host bar; resizing the rail above switches the
  // layout to `custom`, which appends a read-only current-preset badge.
  if (
    JSON.stringify(presetLabels) !==
    JSON.stringify(['通用', '编程', '专注', '审阅', '自定义'])
  ) {
    fail(`browser-check: host presets are ${JSON.stringify(presetLabels)}`);
  }

  const menuOpened = await cdp.evaluate(`(() => {
    const button = Array.from(document.querySelectorAll('.mo-host-action.mo-host-desktop-only'))
      .find((node) => (node.textContent || '').trim().startsWith('面板'));
    if (!button) return false;
    button.click();
    return true;
  })()`);
  if (!menuOpened) fail('browser-check: the host has no panel menu');
  await waitSelector(cdp, '.mo-host-menu', timeoutMs, 'the host panel menu');
  const panelLabels = await cdp.evaluate(
    `Array.from(document.querySelectorAll('.mo-host-menu-label'))
      .map((node) => (node.textContent || '').trim())`,
  );
  if (
    JSON.stringify(panelLabels) !==
    JSON.stringify(['文件工作台', '运行', '计划', '手稿', '目标与定时', '轨迹', '后台任务', '改动', '浏览器预览', '桌面投屏', '终端'])
  ) {
    fail(`browser-check: host panel menu is ${JSON.stringify(panelLabels)}`);
  }
  const runClicked = await cdp.evaluate(`(() => {
    const label = Array.from(document.querySelectorAll('.mo-host-menu-label'))
      .find((node) => (node.textContent || '').trim() === '运行');
    const row = label?.closest('.mo-host-menu-row');
    if (!row) return false;
    row.click();
    return true;
  })()`);
  if (!runClicked) fail('browser-check: the host has no run panel');
  await waitSelector(cdp, '[data-testid="host-team-panel"]', timeoutMs, 'the run detail panel');
  const teamTabs = await cdp.evaluate(
    `Array.from(document.querySelectorAll('[data-testid^="session-details-tab-"]'))
      .map((node) => (node.textContent || '').trim())`,
  );
  const teamRailTabs = await cdp.evaluate(
    `Array.from(document.querySelectorAll('.mo-host-right .mo-host-tab-label'))
      .map((node) => (node.textContent || '').trim())`,
  );
  for (const label of ['工具', '子代理', '交付', '成本', '团队']) {
    if (!teamTabs.includes(label)) {
      fail(`browser-check: Run panel tabs are ${JSON.stringify(teamTabs)}`);
    }
  }
  if (!teamRailTabs.includes('详情')) {
    fail(`browser-check: Run rail tabs are ${JSON.stringify(teamRailTabs)}`);
  }
  if (teamRailTabs.includes('交付清单')) {
    fail(`browser-check: delivery is still a top-level panel: ${JSON.stringify(teamRailTabs)}`);
  }
  const teamSelected = await cdp.evaluate(
    `document.querySelector('[data-testid="session-details-tab-subagents"]')?.getAttribute('aria-selected') === 'true'`,
  );
  if (!teamSelected) fail('browser-check: the Run panel did not open on the team section');
  if (screenshotDir) {
    await capture(cdp, path.join(screenshotDir, 'host-run-1440.png'));
  }

  // Folder-first entry: the rail is not a list of decorative chips. Its active
  // row must be able to start the next conversation in that exact folder, and
  // the composer that follows must carry the same path rather than the old
  // global workspace.
  // The shipped default is the flat session list; switch to the workspace
  // tree through the visible view-options menu before checking the
  // folder-first entry points it owns.
  await waitSelector(cdp, '.sb-workspaces', timeoutMs, 'the host workspace rail');
  await clickSelector(
    cdp,
    '.sb-workspaces .sb-workspace-icon[aria-label="视图选项"]',
    timeoutMs,
    'the host sidebar view options',
  );
  await waitSelector(cdp, '.sb-view-menu', timeoutMs, 'the host sidebar view menu');
  const grouped = await cdp.evaluate(`(() => {
    const item = Array.from(document.querySelectorAll('.sb-view-menu .sb-ctx-item'))
      .find((node) => (node.textContent || '').trim() === '按工作区');
    if (!item) return false;
    item.click();
    return true;
  })()`);
  if (!grouped) fail('browser-check: the host sidebar view menu has no workspace grouping option');
  await waitForExpression(
    cdp,
    `document.querySelectorAll('.sb-workspace-group').length > 0`,
    timeoutMs,
    'the host workspace tree to render',
  );
  const rail = await cdp.evaluate(`(() => {
    const rows = [...document.querySelectorAll('.sb-workspace')];
    const target = document.querySelector('.sb-workspace.is-active') || rows[0] || null;
    const main = target === null ? null : target.querySelector('.sb-workspace-main');
    const plus = target === null ? null : target.querySelector('.sb-workspace-new');
    const group = target === null ? null : target.closest('.sb-workspace-group');
    return {
      rows: rows.length,
      groups: document.querySelectorAll('.sb-workspace-group').length,
      nested: group === null ? 0 : group.querySelectorAll('.sb-session').length,
      expanded: main?.getAttribute('aria-expanded') || '',
      label: (target?.querySelector('.sb-workspace-name')?.textContent || '').trim(),
      path: main?.getAttribute('title') || '',
      plus: plus !== null,
    };
  })()`);
  if (rail.rows < 1 || rail.path === '' || !rail.plus) {
    fail(`browser-check: the host workspace rail has no usable folder: ${JSON.stringify(rail)}`);
  }
  if (rail.groups < 1 || rail.nested < 1 || rail.expanded !== 'true') {
    fail(`browser-check: the host workspace tree did not nest its sessions: ${JSON.stringify(rail)}`);
  }
  if (screenshotDir) {
    await capture(cdp, path.join(screenshotDir, 'host-workspace-rail-1440.png'));
  }
  await clickSelector(
    cdp,
    '.sb-workspace.is-active .sb-workspace-new, .sb-workspace .sb-workspace-new',
    timeoutMs,
    'the host new-conversation-in-folder button',
  );
  await waitSelector(cdp, '[data-testid="new-workspace-pick"]', timeoutMs, 'the folder-first composer');
  const carried = await cdp.evaluate(`(() => {
    const pick = document.querySelector('[data-testid="new-workspace-pick"]');
    return { title: pick?.getAttribute('title') || '', text: (pick?.textContent || '').trim() };
  })()`);
  if (carried.title !== rail.path) {
    fail(`browser-check: the new composer dropped the folder: ${JSON.stringify({ rail, carried })}`);
  }
  if (!carried.text.includes(rail.label)) {
    fail(`browser-check: the new composer does not name ${rail.label}: ${JSON.stringify(carried)}`);
  }
  if (screenshotDir) {
    await capture(cdp, path.join(screenshotDir, 'host-new-session-1440.png'));
  }

  return `host coding tabs=${tabs.join(',')} bottom=${bottomTabs.join(',')} keyboard=${before}->${after} reset=${reset} run=${teamTabs.join(',')} workspace=${rail.path}`;
}

async function capture(cdp, file) {
  const shot = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
  if (!shot.data) fail(`browser-check: screenshot ${file} had no data`);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, Buffer.from(shot.data, 'base64'));
  return fs.statSync(file).size;
}

function consoleFailures(cdp, { allowAbortedWebSocket = false, after = [] } = {}) {
  const failures = [];
  for (const event of cdp.events) {
    if (event.method === 'Runtime.exceptionThrown') {
      const details = event.params.exceptionDetails || {};
      failures.push(details.exception?.description || details.text || 'uncaught exception');
    } else if (event.method === 'Log.entryAdded') {
      const entry = event.params.entry || {};
      if (entry.level !== 'error') continue;
      // React StrictMode mounts an effect, tears it down and mounts it again.
      // The first session socket is closed before its handshake completes, and
      // Chromium reports that as a network error. The successful 101 asserted
      // above is the contract; the aborted twin is a mount artifact.
      if (
        allowAbortedWebSocket &&
        entry.source === 'network' &&
        entry.text?.includes('ERR_CONNECTION_ABORTED') &&
        (entry.text.includes('WebSocket connection') || /^wss?:/i.test(entry.url || ''))
      ) {
        continue;
      }
      failures.push(`${entry.source || 'log'}: ${entry.text || ''}${entry.url ? ` (${entry.url})` : ''}`);
    }
  }
  if (failures.length > 0) {
    const trailing = after.length === 0 ? '' : ` (after: ${after.slice(-3).join(' | ')})`;
    fail(
      `browser-check: browser console reported: ${failures.slice(0, 5).join(' | ')}${trailing}`,
    );
  }
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    process.stdout.write(USAGE);
    return 0;
  }
  if (typeof WebSocket !== 'function') {
    fail('browser-check: Node 22+ is required (global WebSocket is missing)');
  }

  const binary = hBinary(opts.binary);
  const browser = browserBinary(opts.browser);
  const temp = temporaryRoot();
  const workspace = path.join(temp, 'workspace');
  fs.mkdirSync(workspace, { recursive: true });
  fs.writeFileSync(
    path.join(workspace, PRESENT_FILE),
    `# ${PRESENT_MARKER}\n\nDelivered from the real browser gate.\n`,
  );
  // One local skill keeps the capability admin non-empty in the temporary
  // home. The mobile check can then exercise its search and card layout, not
  // just the empty read state, while still touching nothing outside `temp`.
  const fixtureSkill = path.join(temp, 'home', 'skills', 'browser-gate-skill');
  fs.mkdirSync(fixtureSkill, { recursive: true });
  fs.writeFileSync(
    path.join(fixtureSkill, 'SKILL.md'),
    '---\nname: browser-gate-skill\ndescription: Temporary skill used by the browser gate to exercise the capability admin.\n---\n\n# Browser Gate Skill\n\nThis file exists only inside the gate temporary home.\n',
  );
  const evidenceDir = opts.screenshotDir;
  const checks = [];
  let provider = null;
  let server = null;
  let launched = null;
  let cdp = null;

  const cleanup = () => {
    if (cdp) cdp.close();
    if (launched?.browser?.child) killTree(launched.browser.child);
    if (server) killTree(server.child);
    if (provider) void provider.close();
    if (!opts.keep) {
      try {
        fs.rmSync(temp, { recursive: true, force: true });
      } catch {
        // Windows may still hold a file; the gate already reported its result.
      }
    }
  };

  try {
    provider = await startMockProvider();
    server = await startServer(binary, temp, opts.timeoutMs, provider);
    launched = await launch(browser, temp, opts.timeoutMs);
    cdp = launched.cdp;

    await cdp.send('Page.enable');
    await cdp.send('Runtime.enable');
    await cdp.send('Log.enable');
    await cdp.send('Network.enable');
    // The OS window includes browser chrome, so `--window-size=1440,900`
    // produces a smaller viewport. Pin the layout size explicitly; the
    // screenshots then carry the dimensions their names claim.
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false,
    });

    const load = cdp.waitEvent('Page.loadEventFired', opts.timeoutMs);
    const navigation = await cdp.send('Page.navigate', { url: server.url });
    if (navigation.errorText) fail(`browser-check: navigation failed: ${navigation.errorText}`);
    await load;
    // `#/s/<id>` is the host shell now; the classic three-column frame is
    // still reachable at `#/classic/<id>`, and the rest of this gate asserts
    // that frame. Accept either on load so the check follows the entry route
    // instead of pinning it, then move to the classic frame for the detailed
    // workbench, dock and editor assertions below.
    await waitForExpression(
      cdp,
      `document.querySelector('[data-testid="host-shell"], [data-testid="frame-centre"]') !== null`,
      opts.timeoutMs,
      'app shell',
    );
    if (await cdp.evaluate(`document.querySelector('[data-testid="host-shell"]') !== null`)) {
      await cdp.evaluate(
        `location.hash = '#/classic/' + ${JSON.stringify(server.sessionId)}; true`,
      );
      await waitSelector(cdp, '[data-testid="frame-centre"]', opts.timeoutMs, 'classic app shell');
    }

    checks.push(await assertCookie(cdp, opts.timeoutMs));
    checks.push(await assertWebSocket(cdp, opts.timeoutMs));
    checks.push(await assertUi(cdp, opts.timeoutMs));
    checks.push(await assertEditorLoads(cdp, opts.timeoutMs));
    checks.push(await assertSubagentWindow(cdp, opts.timeoutMs, evidenceDir));
    checks.push(await assertAccessibility(cdp));
    checks.push(await assertDiagnostics(cdp, opts.timeoutMs));
    checks.push(await assertIndex(cdp, opts.timeoutMs));
    checks.push(await assertTaskControls(cdp, opts.timeoutMs));
    checks.push(await assertCommandPalette(cdp, opts.timeoutMs));
    checks.push(await assertGoalPanel(cdp, opts.timeoutMs));
    checks.push(await assertInboxPanel(cdp, opts.timeoutMs));
    checks.push(await assertDrawerButtonTreatment(cdp, opts.timeoutMs));
    checks.push(await assertProviderPanel(cdp, opts.timeoutMs));
    checks.push(await assertTurn(cdp, provider, opts.timeoutMs));
    checks.push(await assertContextLedger(cdp, opts.timeoutMs));
    checks.push(await assertApprovalTurn(cdp, provider, opts.timeoutMs));
    checks.push(await assertPresentPreview(cdp, opts.timeoutMs));
    checks.push(await assertDeliveryAndTeams(cdp, opts.timeoutMs));
    checks.push(await assertWideLayout(cdp));
    consoleFailures(cdp, { allowAbortedWebSocket: true, after: checks });

    const stamp = new Date().toISOString().replace(/[:.]/g, '-').replace('T', '_').replace('Z', '');
    const wideFile = path.join(evidenceDir, `browser-gate-${stamp}-1440.png`);
    checks.push(`screenshot 1440x900 ${wideFile} (${await capture(cdp, wideFile)} bytes)`);

    checks.push(await assertNarrow(cdp, opts.timeoutMs));
    const narrowFile = path.join(evidenceDir, `browser-gate-${stamp}-700.png`);
    checks.push(`screenshot 700x900 ${narrowFile} (${await capture(cdp, narrowFile)} bytes)`);
    checks.push(await assertPhone(cdp, opts.timeoutMs));
    checks.push(await assertSettingsAdminPhone(cdp, opts.timeoutMs, evidenceDir));
    checks.push(await assertSubagentWindowPhone(cdp, opts.timeoutMs, evidenceDir));
    const phoneFile = path.join(evidenceDir, `browser-gate-${stamp}-320.png`);
    checks.push(`screenshot 320x900 ${phoneFile} (${await capture(cdp, phoneFile)} bytes)`);
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false,
    });
    checks.push(await assertHostPanels(cdp, opts.timeoutMs, evidenceDir));
    consoleFailures(cdp, { allowAbortedWebSocket: true, after: checks });

    await cdp.send('Browser.close').catch(() => {});
    cdp.close();
    cdp = null;

    if (opts.json) {
      process.stdout.write(
        `${JSON.stringify(
          {
            ok: true,
            binary,
            browser,
            url: redactToken(server.url),
            session: server.sessionId,
            checks,
            screenshots: [wideFile, narrowFile],
          },
          null,
          2,
        )}\n`,
      );
    } else {
      process.stdout.write(`browser-check: binary=${binary}\n`);
      process.stdout.write(`browser-check: browser=${browser}\n`);
      for (const check of checks) process.stdout.write(`PASS ${check}\n`);
      process.stdout.write(`browser-check: ok (${checks.length} checks)\n`);
    }
    return 0;
  } finally {
    cleanup();
    if (opts.keep) process.stderr.write(`browser-check: kept ${temp}\n`);
  }
}

let exitCode = 0;
try {
  exitCode = await main();
} catch (error) {
  process.stderr.write(`${error.message}\n`);
  exitCode = error instanceof UsageError ? 2 : 1;
}
process.exit(exitCode);
