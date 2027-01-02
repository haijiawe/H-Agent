#!/usr/bin/env node
// Headless browser helper for the `browser_check` tool.
//
// This file is embedded into the H binary and written to a temporary
// directory for each call. It intentionally uses only Node's standard library:
// Node 22 has a global `WebSocket`, so the helper can speak Chrome DevTools
// Protocol without adding Playwright, Puppeteer or any npm dependency.
//
// The contract is one JSON object on stdin, one JSON object on stdout. The
// caller (crates/tool/src/builtin/browser.rs) validates URLs and paths before
// this process starts; the checks here are defence in depth, not the policy.

import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const IS_WINDOWS = process.platform === 'win32';
const NODE_MAJOR = Number(process.versions.node.split('.')[0]);
const DEFAULT_TIMEOUT_MS = 15_000;
let workspaceRoot = '';

class ToolFailure extends Error {
  constructor(code, message, details = null) {
    super(message);
    this.code = code;
    this.details = details;
  }
}

function fail(code, message, details = null) {
  throw new ToolFailure(code, message, details);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function readStdin() {
  try {
    return fs.readFileSync(0, 'utf8');
  } catch (error) {
    fail('browser_bad_args', `cannot read request: ${error.message}`);
  }
}

function writeReport(report, done) {
  const text = `${JSON.stringify(report)}\n`;
  process.stdout.write(text, done);
}

function parseRequest() {
  const raw = readStdin().trim();
  if (!raw) fail('browser_bad_args', 'request is empty');
  try {
    return JSON.parse(raw);
  } catch (error) {
    fail('browser_bad_args', `request is not JSON: ${error.message}`);
  }
}

// ---------------------------------------------------------------------------
// Browser launch
// ---------------------------------------------------------------------------

function browserCandidates(explicit) {
  const candidates = [];
  if (explicit) candidates.push(explicit);
  if (process.env.H_AGENT_BROWSER) candidates.push(process.env.H_AGENT_BROWSER);
  if (IS_WINDOWS) {
    for (const root of [
      'C:\\Program Files (x86)',
      'C:\\Program Files',
      process.env['ProgramFiles(x86)'],
      process.env.ProgramFiles,
      process.env.LOCALAPPDATA,
      path.join(os.homedir(), 'AppData', 'Local'),
    ]) {
      if (!root) continue;
      candidates.push(
        path.join(root, 'Microsoft', 'Edge', 'Application', 'msedge.exe'),
        path.join(root, 'Google', 'Chrome', 'Application', 'chrome.exe'),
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
  const seen = new Set();
  return candidates.filter((candidate) => {
    if (!candidate || seen.has(candidate)) return false;
    seen.add(candidate);
    return fs.existsSync(candidate);
  });
}

function findBrowser(explicit) {
  const found = browserCandidates(explicit)[0];
  if (!found) {
    fail(
      'browser_not_found',
      'no Chromium browser found; install Edge/Chrome/Chromium or set H_AGENT_BROWSER',
    );
  }
  return found;
}

function firefoxCandidates(explicit) {
  const candidates = [];
  if (explicit) candidates.push(explicit);
  if (process.env.H_AGENT_FIREFOX) candidates.push(process.env.H_AGENT_FIREFOX);
  if (IS_WINDOWS) {
    for (const root of [
      'C:\\Program Files (x86)',
      'C:\\Program Files',
      process.env['ProgramFiles(x86)'],
      process.env.ProgramFiles,
      process.env.LOCALAPPDATA,
      path.join(os.homedir(), 'AppData', 'Local'),
    ]) {
      if (!root) continue;
      candidates.push(path.join(root, 'Mozilla Firefox', 'firefox.exe'));
    }
  } else if (process.platform === 'darwin') {
    candidates.push('/Applications/Firefox.app/Contents/MacOS/firefox');
  } else {
    candidates.push('/usr/bin/firefox', '/usr/bin/firefox-esr', '/snap/bin/firefox');
  }
  const seen = new Set();
  return candidates.filter((candidate) => {
    if (!candidate || seen.has(candidate)) return false;
    seen.add(candidate);
    return fs.existsSync(candidate);
  });
}

function findFirefox(explicit) {
  const found = firefoxCandidates(explicit)[0];
  if (!found) {
    fail(
      'browser_not_found',
      'no Firefox browser found; install Firefox or set H_AGENT_FIREFOX',
    );
  }
  return found;
}

// Firefox keeps session cookies in `<profile>/cookies.sqlite` (`moz_cookies`).
// Read it only after the browser has exited so the database is not locked and
// pending WAL frames are visible; the Rust side validates and seals the rows.
async function readFirefoxCookies(profileDir) {
  const dbPath = path.join(profileDir, 'cookies.sqlite');
  if (!fs.existsSync(dbPath)) {
    fail(
      'browser_login_failed',
      'Firefox profile has no cookies.sqlite yet; sign in in the browser window first',
    );
  }
  let sqlite;
  try {
    sqlite = await import('node:sqlite');
  } catch (error) {
    fail(
      'browser_runtime_missing',
      `Firefox cookie export needs a Node build with node:sqlite (Node 22.5+): ${error.message}`,
    );
  }
  let db;
  try {
    db = new sqlite.DatabaseSync(dbPath, { readOnly: true });
    const rows = db
      .prepare('SELECT name, value, host, path, isSecure, isHttpOnly, expiry FROM moz_cookies')
      .all();
    return rows.map((row) => ({
      name: String(row.name || ''),
      value: String(row.value || ''),
      domain: String(row.host || ''),
      path: String(row.path || '/'),
      secure: Number(row.isSecure) === 1 || row.isSecure === true,
      httpOnly: Number(row.isHttpOnly) === 1 || row.isHttpOnly === true,
      expires:
        typeof row.expiry === 'number' && Number.isFinite(row.expiry) && row.expiry > 0
          ? row.expiry
          : null,
      sameSite: null,
    }));
  } catch (error) {
    fail('browser_login_failed', `read Firefox cookies: ${error.message || String(error)}`);
  } finally {
    if (db) {
      try {
        db.close();
      } catch {
        // Best effort.
      }
    }
  }
}

function safariCookieCandidates() {
  const candidates = [];
  if (process.env.H_AGENT_SAFARI_COOKIES) candidates.push(process.env.H_AGENT_SAFARI_COOKIES);
  candidates.push(
    path.join(os.homedir(), 'Library', 'Cookies', 'Cookies.binarycookies'),
    path.join(
      os.homedir(),
      'Library',
      'Containers',
      'com.apple.Safari',
      'Data',
      'Library',
      'Cookies',
      'Cookies.binarycookies',
    ),
  );
  return candidates;
}

// Safari stores cookies in Apple's `binarycookies` format: a big-endian page
// table, little-endian page/cookie records and Mac-epoch (2001-01-01) expiry
// doubles. The parser bounds every offset to its page/record so a malformed
// jar fails closed instead of reading unrelated memory.
function readSafariCookies(filePath) {
  const candidates = filePath ? [filePath] : safariCookieCandidates();
  const chosen = candidates.find((candidate) => candidate && fs.existsSync(candidate));
  if (!chosen) {
    fail(
      'browser_login_failed',
      'Safari Cookies.binarycookies was not found; sign in in Safari first or set H_AGENT_SAFARI_COOKIES',
    );
  }
  const buffer = fs.readFileSync(chosen);
  if (buffer.length < 8 || buffer.toString('ascii', 0, 4) !== 'cook') {
    fail('browser_login_failed', 'not a Safari binarycookies file');
  }
  const pages = buffer.readUInt32BE(4);
  if (pages > 10_000) fail('browser_login_failed', 'Safari cookie jar has too many pages');
  let cursor = 8;
  const pageSizes = [];
  for (let index = 0; index < pages; index += 1) {
    if (cursor + 4 > buffer.length) fail('browser_login_failed', 'truncated Safari page table');
    pageSizes.push(buffer.readUInt32BE(cursor));
    cursor += 4;
  }
  const cookies = [];
  const readString = (recordStart, recordEnd, relativeOffset) => {
    if (relativeOffset === 0) return '';
    const start = recordStart + relativeOffset;
    if (start < recordStart || start >= recordEnd) {
      fail('browser_login_failed', 'Safari cookie string offset is out of bounds');
    }
    const end = buffer.indexOf(0, start);
    if (end < 0 || end > recordEnd) {
      fail('browser_login_failed', 'Safari cookie string is unterminated');
    }
    return buffer.toString('utf8', start, end);
  };
  for (const pageSize of pageSizes) {
    const pageStart = cursor;
    const pageEnd = pageStart + pageSize;
    if (pageSize < 12 || pageEnd > buffer.length) {
      fail('browser_login_failed', 'truncated Safari cookie page');
    }
    const header = buffer.subarray(pageStart, pageStart + 4);
    if (!header.equals(Buffer.from([0x00, 0x00, 0x01, 0x00]))) {
      fail('browser_login_failed', 'bad Safari page magic');
    }
    const count = buffer.readUInt32LE(pageStart + 4);
    if (count > 100_000 || pageStart + 8 + count * 4 + 4 > pageEnd) {
      fail('browser_login_failed', 'invalid Safari cookie count');
    }
    for (let index = 0; index < count; index += 1) {
      const cookieOffset = buffer.readUInt32LE(pageStart + 8 + index * 4);
      const recordStart = pageStart + cookieOffset;
      if (recordStart < pageStart || recordStart + 56 > pageEnd) {
        fail('browser_login_failed', 'Safari cookie record is out of bounds');
      }
      const recordSize = buffer.readUInt32LE(recordStart);
      if (recordSize < 56 || recordStart + recordSize > pageEnd) {
        fail('browser_login_failed', 'invalid Safari cookie record size');
      }
      const recordEnd = recordStart + recordSize;
      const flags = buffer.readUInt32LE(recordStart + 8);
      const domainOffset = buffer.readUInt32LE(recordStart + 16);
      const nameOffset = buffer.readUInt32LE(recordStart + 20);
      const pathOffset = buffer.readUInt32LE(recordStart + 24);
      const valueOffset = buffer.readUInt32LE(recordStart + 28);
      const expiresMac = buffer.readDoubleLE(recordStart + 40);
      const expiresUnix =
        Number.isFinite(expiresMac) && expiresMac > 0 ? expiresMac + 978307200 : null;
      cookies.push({
        name: readString(recordStart, recordEnd, nameOffset),
        value: readString(recordStart, recordEnd, valueOffset),
        domain: readString(recordStart, recordEnd, domainOffset),
        path: readString(recordStart, recordEnd, pathOffset) || '/',
        secure: (flags & 0x1) !== 0,
        httpOnly: (flags & 0x4) !== 0,
        expires: expiresUnix,
        sameSite: null,
      });
    }
    cursor = pageEnd;
  }
  return cookies;
}

function killTree(child) {
  if (!child || child.exitCode !== null) return;
  try {
    child.kill();
  } catch {
    // Already gone.
  }
  if (IS_WINDOWS && child.pid) {
    spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
      stdio: 'ignore',
      windowsHide: true,
    });
  }
}

async function startBrowser(browser, temp, timeoutMs) {
  const profile = path.join(temp, 'profile');
  fs.mkdirSync(profile, { recursive: true });
  const child = spawn(
    browser,
    [
      '--headless=new',
      '--disable-gpu',
      '--disable-dev-shm-usage',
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
      fail(
        'browser_not_found',
        `browser exited ${child.exitCode}: ${stderr.trim().slice(-2000)}`,
      );
    }
    await sleep(100);
  }
  if (!fs.existsSync(portFile)) {
    killTree(child);
    fail(
      'browser_not_found',
      `browser did not write DevToolsActivePort: ${stderr.trim().slice(-2000)}`,
    );
  }
  const [portLine] = fs.readFileSync(portFile, 'utf8').trim().split(/\r?\n/);
  const port = Number(portLine);
  if (!Number.isInteger(port) || port <= 0) {
    killTree(child);
    fail('browser_not_found', `bad DevToolsActivePort: ${JSON.stringify(portLine)}`);
  }
  return { child, port, stderr: () => stderr };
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
  fail('browser_not_found', `${url} did not answer: ${last}`);
}

async function pageTarget(port, timeoutMs) {
  const targets = await waitHttpJson(`http://127.0.0.1:${port}/json/list`, timeoutMs);
  const page = targets.find((target) => target.type === 'page' && target.webSocketDebuggerUrl);
  if (!page) fail('browser_not_found', 'no page target in the browser');
  return page;
}

// ---------------------------------------------------------------------------
// A very small CDP client: one request at a time, events kept for assertions.
// ---------------------------------------------------------------------------

class Cdp {
  constructor(socket, timeoutMs = DEFAULT_TIMEOUT_MS) {
    this.socket = socket;
    this.timeoutMs = timeoutMs;
    this.nextId = 1;
    this.pending = new Map();
    this.events = [];
    this.listeners = new Map();
    socket.addEventListener('message', (event) => {
      let message;
      try {
        message = JSON.parse(
          typeof event.data === 'string'
            ? event.data
            : Buffer.from(event.data).toString('utf8'),
        );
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
        for (const handler of this.listeners.get(message.method) || []) {
          try {
            Promise.resolve(handler(message.params || {}, message.sessionId)).catch(() => {});
          } catch {
            // A listener failure must not break the CDP response loop.
          }
        }
      }
    });
  }

  on(method, handler) {
    const handlers = this.listeners.get(method) || [];
    handlers.push(handler);
    this.listeners.set(method, handlers);
  }

  send(method, params = {}, sessionId = null) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP ${method} timed out after ${this.timeoutMs}ms`));
      }, this.timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      const message = { id, method, params };
      if (sessionId) message.sessionId = sessionId;
      try {
        this.socket.send(JSON.stringify(message));
      } catch (error) {
        clearTimeout(timer);
        this.pending.delete(id);
        reject(error);
      }
    });
  }

  async evaluate(expression, { awaitPromise = false, sessionId = null, contextId = null } = {}) {
    const params = {
      expression,
      returnByValue: true,
      awaitPromise,
      userGesture: true,
    };
    if (contextId) params.contextId = contextId;
    const result = await this.send('Runtime.evaluate', params, sessionId);
    if (result.exceptionDetails) {
      const text =
        result.exceptionDetails.exception?.description ||
        result.exceptionDetails.text ||
        'evaluation failed';
      fail('browser_check_failed', `page evaluation failed: ${text}`);
    }
    return result.result?.value;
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

// ---------------------------------------------------------------------------
// Assertions
// ---------------------------------------------------------------------------

async function waitReady(cdp, timeoutMs) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    try {
      const state = await cdp.evaluate('document.readyState');
      if (state === 'complete') return;
    } catch {
      // The execution context may still be swapping after navigation.
    }
    await sleep(100);
  }
  fail('browser_check_failed', 'page did not reach document.readyState=complete');
}

// Find a selector in the top document, open shadow roots and same-origin/srcdoc
// iframe documents, breadth-first. Closed shadow roots and cross-origin frames
// remain outside this traversal.
function deepQueryForAction(root, selector) {
  const queue = [root];
  const seen = new Set();
  while (queue.length > 0) {
    const node = queue.shift();
    if (!node || seen.has(node)) continue;
    seen.add(node);
    let found = null;
    try {
      found = node.querySelector(selector);
    } catch {
      return null;
    }
    if (found) return found;
    let elements = [];
    try {
      elements = node.querySelectorAll('*');
    } catch {
      elements = [];
    }
    for (const element of elements) {
      if (element.shadowRoot) queue.push(element.shadowRoot);
      if (element.tagName === 'IFRAME' || element.tagName === 'FRAME') {
        try {
          if (element.contentDocument) queue.push(element.contentDocument);
        } catch {
          // Cross-origin frame documents are not readable here.
        }
      }
    }
  }
  return null;
}

// Collect innerText from the top document plus open shadow roots and
// same-origin/srcdoc iframe documents for action text waits.
function deepTextForAction(doc) {
  const parts = [];
  const visitRoot = (root) => {
    let elements = [];
    try {
      elements = root.querySelectorAll('*');
    } catch {
      elements = [];
    }
    for (const element of elements) {
      if (element.shadowRoot) {
        try {
          parts.push(element.shadowRoot.textContent || '');
        } catch {
          // Ignore inaccessible shadow roots.
        }
        visitRoot(element.shadowRoot);
      }
      if (element.tagName === 'IFRAME' || element.tagName === 'FRAME') {
        try {
          if (element.contentDocument) visitDoc(element.contentDocument);
        } catch {
          // Cross-origin frame documents are not readable here.
        }
      }
    }
  };
  const visitDoc = (current) => {
    try {
      parts.push(
        (current.body && current.body.innerText) ||
          (current.documentElement && current.documentElement.innerText) ||
          '',
      );
    } catch {
      // Ignore documents without a rendered body.
    }
    visitRoot(current);
  };
  visitDoc(doc);
  return parts.join('\n');
}

async function waitVisible(cdp, selector, timeoutMs) {
  const started = Date.now();
  let last = null;
  while (Date.now() - started < timeoutMs) {
    try {
      last = await cdp.evaluate(
        `(() => {
          const deepQuery = ${deepQueryForAction.toString()};
          const element = deepQuery(document, ${JSON.stringify(selector)});
          if (!element) return null;
          const view = element.ownerDocument && element.ownerDocument.defaultView;
          const style = (view || window).getComputedStyle(element);
          const rect = element.getBoundingClientRect();
          return { display: style.display, visibility: style.visibility, width: rect.width, height: rect.height };
        })()`,
      );
    } catch {
      // The execution context may swap during a navigation triggered by an action.
      last = null;
    }
    if (last && last.display !== 'none' && last.visibility !== 'hidden' && last.width >= 1) {
      return last;
    }
    await sleep(100);
  }
  fail(
    'browser_check_failed',
    `selector ${JSON.stringify(selector)} was not visible: ${JSON.stringify(last)}`,
  );
}

async function waitText(cdp, needle, timeoutMs) {
  const started = Date.now();
  let last = '';
  while (Date.now() - started < timeoutMs) {
    try {
      last =
        (await cdp.evaluate(
          `(() => { const deepText = ${deepTextForAction.toString()}; return deepText(document); })()`,
        )) || '';
    } catch {
      last = '';
    }
    if (String(last).includes(needle)) return;
    await sleep(100);
  }
  fail(
    'browser_check_failed',
    `text ${JSON.stringify(needle)} was not found; last page text: ${JSON.stringify(
      String(last).slice(0, 300),
    )}`,
  );
}

function consoleEntries(cdp) {
  const entries = [];
  for (const event of cdp.events) {
    if (event.method === 'Runtime.exceptionThrown') {
      const details = event.params.exceptionDetails || {};
      entries.push({
        source: 'exception',
        text: details.exception?.description || details.text || 'uncaught exception',
      });
    } else if (event.method === 'Log.entryAdded') {
      const entry = event.params.entry || {};
      if (entry.level !== 'error') continue;
      entries.push({
        source: entry.source || 'log',
        text: entry.text || '',
        url: entry.url || undefined,
      });
    }
  }
  return entries;
}

function filteredConsole(entries, allow) {
  const needles = (allow || []).filter((entry) => typeof entry === 'string' && entry.length > 0);
  if (needles.length === 0) return entries;
  return entries.filter(
    (entry) =>
      !needles.some((needle) => entry.text.includes(needle) || (entry.url || '').includes(needle)),
  );
}

function isWorkspaceFile(parsed) {
  if (!workspaceRoot) return false;
  try {
    const root = path.resolve(workspaceRoot);
    const target = fileURLToPath(parsed);
    const relative = path.relative(root, target);
    return (
      relative === '' ||
      (!path.isAbsolute(relative) && relative !== '..' && !relative.startsWith(`..${path.sep}`))
    );
  } catch {
    return false;
  }
}

function isAllowedNavigation(url, allowRemote) {
  if (allowRemote) {
    try {
      const parsed = new URL(url);
      return (
        (parsed.protocol === 'http:' || parsed.protocol === 'https:') &&
        !parsed.username &&
        !parsed.password &&
        parsed.host !== ''
      );
    } catch {
      return false;
    }
  }
  try {
    const parsed = new URL(url);
    if (parsed.protocol === 'file:') {
      return !parsed.username && !parsed.password && isWorkspaceFile(parsed);
    }
    if (parsed.protocol !== 'data:' && parsed.protocol !== 'about:' && parsed.protocol !== 'blob:') {
      if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return false;
      if (parsed.username || parsed.password) return false;
      const host = parsed.hostname.toLowerCase();
      return host === 'localhost' || host === '127.0.0.1' || host === '::1' || host === '[::1]';
    }
    return true;
  } catch {
    return false;
  }
}

async function ensureAllowedNavigation(cdp, allowRemote) {
  const url = String(await cdp.evaluate('location.href'));
  if (!isAllowedNavigation(url, allowRemote)) {
    fail('browser_check_failed', `page navigated outside the allowed surface: ${url}`);
  }
  return url;
}

async function runAction(cdp, action, defaultTimeoutMs) {  const kind = action?.action;
  const timeoutMs = Number.isInteger(action?.timeoutMs) ? action.timeoutMs : defaultTimeoutMs;
  if (kind === 'wait') {
    const selector = action.selector;
    if (typeof selector !== 'string' || !selector) {
      fail('browser_bad_args', 'wait action needs a selector');
    }
    await waitVisible(cdp, selector, timeoutMs);
    if (typeof action.text === 'string' && action.text) {
      await waitText(cdp, action.text, timeoutMs);
    }
    return { action: 'wait', selector, ok: true };
  }
  if (kind === 'click') {
    const selector = action.selector;
    if (typeof selector !== 'string' || !selector) {
      fail('browser_bad_args', 'click action needs a selector');
    }
    const clicked = await cdp.evaluate(
      `(() => {
        const element = document.querySelector(${JSON.stringify(selector)});
        if (!element) return false;
        element.click();
        return true;
      })()`,
    );
    if (!clicked) fail('browser_check_failed', `click target not found: ${selector}`);
    return { action: 'click', selector, ok: true };
  }
  if (kind === 'type') {
    const selector = action.selector;
    const text = action.text;
    if (typeof selector !== 'string' || !selector || typeof text !== 'string') {
      fail('browser_bad_args', 'type action needs a selector and text');
    }
    const typed = await cdp.evaluate(
      `(() => {
        const element = document.querySelector(${JSON.stringify(selector)});
        if (!element) return false;
        element.focus();
        const prototype = Object.getPrototypeOf(element);
        const setter = Object.getOwnPropertyDescriptor(prototype, 'value')?.set;
        if (!setter) return false;
        setter.call(element, ${JSON.stringify(text)});
        element.dispatchEvent(new Event('input', { bubbles: true }));
        element.dispatchEvent(new Event('change', { bubbles: true }));
        return true;
      })()`,
    );
    if (!typed) fail('browser_check_failed', `type target not found or not a text field: ${selector}`);
    return { action: 'type', selector, ok: true, characters: text.length };
  }
  if (kind === 'press') {
    const key = action.key;
    if (typeof key !== 'string' || !key) fail('browser_bad_args', 'press action needs a key');
    await cdp.send('Input.dispatchKeyEvent', {
      type: 'keyDown',
      key,
      code: key,
      windowsVirtualKeyCode: key === 'Enter' ? 13 : 0,
      nativeVirtualKeyCode: key === 'Enter' ? 13 : 0,
    });
    await cdp.send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key,
      code: key,
      windowsVirtualKeyCode: key === 'Enter' ? 13 : 0,
      nativeVirtualKeyCode: key === 'Enter' ? 13 : 0,
    });
    return { action: 'press', key, ok: true };
  }
  fail('browser_bad_args', `unknown action ${JSON.stringify(kind)} (want wait|click|type|press)`);
}

async function capture(cdp, file) {
  const shot = await cdp.send('Page.captureScreenshot', {
    format: 'png',
    captureBeyondViewport: false,
  });
  if (!shot.data) fail('browser_check_failed', 'screenshot had no data');
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, Buffer.from(shot.data, 'base64'));
  return fs.statSync(file).size;
}

// ---------------------------------------------------------------------------
// Persistent `--serve` mode
// ---------------------------------------------------------------------------

async function openSession(spec) {
  workspaceRoot = typeof spec.workspace === 'string' ? spec.workspace : '';
  const timeoutMs = Number.isInteger(spec.timeoutMs) ? spec.timeoutMs : DEFAULT_TIMEOUT_MS;
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'agent-browser-session-'));
  try {
    const browser = findBrowser(spec.browser);
    const started = await startBrowser(browser, temp, timeoutMs);
    const target = await pageTarget(started.port, timeoutMs);
    const cdp = await connect(target.webSocketDebuggerUrl, timeoutMs);
    await cdp.send('Page.enable');
    await cdp.send('Runtime.enable');
    await cdp.send('Log.enable');
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width: Number.isInteger(spec.width) ? spec.width : 1440,
      height: Number.isInteger(spec.height) ? spec.height : 900,
      deviceScaleFactor: 1,
      mobile: false,
    });
    return { cdp, started, temp, browser, timeoutMs };
  } catch (error) {
    try {
      fs.rmSync(temp, { recursive: true, force: true });
    } catch {
      // Best effort.
    }
    throw error;
  }
}

function closeSession(session) {
  if (!session) return;
  try {
    session.cdp?.send('Browser.close').catch(() => {});
  } catch {
    // Already closed.
  }
  session.cdp?.close();
  killTree(session.started?.child);
  try {
    fs.rmSync(session.temp, { recursive: true, force: true });
  } catch {
    // Best effort.
  }
}

async function snapshot(session, spec) {
  const title = String(await session.cdp.evaluate('document.title || ""'));
  const url = String(await session.cdp.evaluate('location.href'));
  const text = String(await session.cdp.evaluate('(document.body?.innerText || "")'));
  const selectors = [];
  for (const selector of spec.selectors || []) {
    const found = await session.cdp.evaluate(
      `(() => {
        const element = document.querySelector(${JSON.stringify(selector)});
        if (!element) return null;
        const style = getComputedStyle(element);
        const rect = element.getBoundingClientRect();
        return {
          visible: style.display !== 'none' && style.visibility !== 'hidden' && rect.width >= 1,
          width: rect.width,
          height: rect.height,
          text: (element.innerText || '').slice(0, 500),
        };
      })()`,
    );
    selectors.push({ selector, ...(found || { visible: false }) });
  }
  return {
    ok: true,
    title,
    url,
    text: text.slice(0, Number.isInteger(spec.maxText) ? spec.maxText : 20_000),
    selectors,
  };
}

async function handleServeRequest(session, request) {
  const action = request?.action;
  const timeoutMs = Number.isInteger(request?.timeoutMs) ? request.timeoutMs : DEFAULT_TIMEOUT_MS;
  if (action === 'start') {
    if (session) closeSession(session);
    const next = await openSession(request);
    if (request.url) {
      if (!isAllowedNavigation(request.url, request.allowRemote === true)) {
        closeSession(next);
        fail('browser_url_refused', `URL is not allowed: ${request.url}`);
      }
      const navigation = await next.cdp.send('Page.navigate', { url: request.url });
      if (navigation.errorText) fail('browser_check_failed', `navigation failed: ${navigation.errorText}`);
      await waitReady(next.cdp, timeoutMs);
      await ensureAllowedNavigation(next.cdp, request.allowRemote === true);
    }
    return { session: next, response: { ok: true, status: 'started', pid: next.started.child.pid, browser: next.browser } };
  }
  if (!session) fail('browser_session_missing', 'start the browser session before using it');
  if (action === 'navigate') {
    if (typeof request.url !== 'string' || !request.url) fail('browser_bad_args', 'navigate needs url');
    if (!isAllowedNavigation(request.url, request.allowRemote === true)) {
      fail('browser_url_refused', `URL is not allowed: ${request.url}`);
    }
    const navigation = await session.cdp.send('Page.navigate', { url: request.url });
    if (navigation.errorText) fail('browser_check_failed', `navigation failed: ${navigation.errorText}`);
    await waitReady(session.cdp, timeoutMs);
    const finalUrl = await ensureAllowedNavigation(session.cdp, request.allowRemote === true);
    return { session, response: { ok: true, status: 'navigated', url: finalUrl } };
  }
  if (action === 'snapshot') {
    return { session, response: await snapshot(session, request) };
  }
  if (action === 'click' || action === 'type' || action === 'press' || action === 'wait') {
    await runAction(session.cdp, request, timeoutMs);
    await ensureAllowedNavigation(session.cdp, request.allowRemote === true);
    return { session, response: { ok: true, action } };
  }
  if (action === 'screenshot') {
    if (typeof request.path !== 'string' || !request.path) fail('browser_bad_args', 'screenshot needs path');
    // Rust's path resolver may pass a `\\?\C:\...` verbatim path; the helper's
    // workspace root is the ordinary `C:\...` form. Compare after normalizing
    // both, case-insensitively on Windows.
    const normalize = (value) => {
      let resolved = path.resolve(value);
      if (IS_WINDOWS) {
        if (resolved.startsWith('\\\\?\\')) resolved = resolved.slice(4);
        resolved = resolved.toLowerCase();
      }
      return resolved;
    };
    const root = normalize(workspaceRoot);
    const target = normalize(request.path);
    const relative = path.relative(root, target);
    if (relative === '' || path.isAbsolute(relative) || relative.startsWith('..')) {
      fail(
        'browser_check_failed',
        `screenshot path is outside the workspace: ${JSON.stringify(request.path)} (root ${JSON.stringify(workspaceRoot)})`,
      );
    }
    const bytes = await capture(session.cdp, request.path);
    return { session, response: { ok: true, action: 'screenshot', path: request.path, bytes } };
  }
  if (action === 'status') {
    return {
      session,
      response: {
        ok: true,
        pid: session.started.child.pid,
        browser: session.browser,
        title: String(await session.cdp.evaluate('document.title || ""')),
        url: String(await session.cdp.evaluate('location.href')),
      },
    };
  }
  if (action === 'close') {
    closeSession(session);
    return { session: null, response: { ok: true, status: 'closed' } };
  }
  fail('browser_bad_args', `unknown action ${JSON.stringify(action)}`);
}

async function serveMode() {
  const readline = await import('node:readline');
  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  let session = null;
  let idle = null;
  const resetIdle = () => {
    if (idle) clearTimeout(idle);
    idle = setTimeout(() => {
      closeSession(session);
      session = null;
      process.exit(0);
    }, 10 * 60 * 1000);
  };
  process.on('exit', () => closeSession(session));
  process.on('SIGTERM', () => {
    closeSession(session);
    process.exit(0);
  });
  process.on('SIGINT', () => {
    closeSession(session);
    process.exit(0);
  });
  resetIdle();
  for await (const line of rl) {
    resetIdle();
    let request;
    try {
      request = JSON.parse(line);
    } catch (error) {
      process.stdout.write(`${JSON.stringify({ ok: false, code: 'browser_bad_args', message: `bad JSON: ${error.message}` })}\n`);
      continue;
    }
    try {
      const result = await handleServeRequest(session, request);
      session = result.session;
      process.stdout.write(`${JSON.stringify(result.response)}\n`);
      if (request.action === 'close') {
        if (idle) clearTimeout(idle);
        process.exit(0);
      }
    } catch (error) {
      const response = {
        ok: false,
        code: error.code || 'browser_check_failed',
        message: error.message || String(error),
      };
      if (error.details) response.details = error.details;
      process.stdout.write(`${JSON.stringify(response)}\n`);
    }
  }
  closeSession(session);
  process.exit(0);
}

// ---------------------------------------------------------------------------
// Interactive login mode (`--login`)
// ---------------------------------------------------------------------------
//
// Opens a visible Chromium window with a persistent `--user-data-dir` on the
// requested page, reports `ready`, then waits for a `finish` line on stdin.
// On finish it exports all cookies over CDP and closes the browser. The Rust
// side prompts the operator and stores only validated cookies under
// `<dataDir>/web-auth/`.

function writeLine(object) {
  return new Promise((resolve) => {
    process.stdout.write(`${JSON.stringify(object)}\n`, resolve);
  });
}

async function loginMode() {
  const readline = await import('node:readline');
  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  const queued = [];
  let waiter = null;
  rl.on('line', (line) => {
    if (waiter) {
      const resolve = waiter;
      waiter = null;
      resolve(line);
    } else {
      queued.push(line);
    }
  });
  const nextLine = () =>
    new Promise((resolve) => {
      if (queued.length > 0) resolve(queued.shift());
      else waiter = resolve;
    });

  let child = null;
  let cdp = null;
  let portFile = null;
  let stderr = '';
  let closed = false;

  const cleanup = async () => {
    if (closed) return;
    closed = true;
    if (cdp) {
      try {
        await cdp.send('Browser.close');
      } catch {
        // Best effort; killed below if it did not close.
      }
      cdp.close();
      cdp = null;
    }
    if (child) {
      const started = Date.now();
      while (child.exitCode === null && Date.now() - started < 1500) {
        await sleep(50);
      }
      if (child.exitCode === null) killTree(child);
      child = null;
    }
    try {
      if (portFile) fs.rmSync(portFile, { force: true });
    } catch {
      // Best effort.
    }
  };

  try {
    const raw = await nextLine();
    let request;
    try {
      request = JSON.parse(raw);
    } catch (error) {
      fail('browser_login_failed', `bad login request JSON: ${error.message}`);
    }
    if (!request || request.action !== 'login') {
      fail('browser_login_failed', 'login mode expects a login action first');
    }
    const engine =
      request.engine === 'safari' ? 'safari' : request.engine === 'firefox' ? 'firefox' : 'chromium';
    if (engine === 'chromium' && NODE_MAJOR < 22) {
      fail(
        'browser_runtime_missing',
        `Node 22 or newer is required for global WebSocket; this is Node ${process.versions.node}`,
      );
    }
    const profileDir = typeof request.profileDir === 'string' ? request.profileDir : '';
    if (!profileDir) fail('browser_login_failed', 'login needs profileDir');
    const url = typeof request.url === 'string' ? request.url : '';
    if (!url) fail('browser_login_failed', 'login needs url');
    const timeoutMs = Number.isInteger(request.timeoutMs) ? request.timeoutMs : 60_000;
    if (engine === 'safari' && process.platform !== 'darwin') {
      fail('browser_login_failed', 'Safari login is only available on macOS');
    }
    const browser =
      engine === 'safari'
        ? 'Safari'
        : engine === 'firefox'
          ? findFirefox(request.browser)
          : findBrowser(request.browser);
    if (engine === 'safari') {
      // Safari has no per-login profile switch: sign in in the user's real
      // Safari window, then export the shared Cookies.binarycookies jar.
      const opened = spawnSync('open', ['-a', 'Safari', url], { stdio: 'ignore' });
      if (opened.error || opened.status !== 0) {
        fail(
          'browser_login_failed',
          `could not open Safari: ${opened.error ? opened.error.message : `exit ${opened.status}`}`,
        );
      }
      await sleep(500);
      await writeLine({ ok: true, status: 'ready', browser, pid: 0, engine });
    } else {
      fs.mkdirSync(profileDir, { recursive: true });
      if (engine === 'firefox') {
        child = spawn(browser, ['--profile', profileDir, '--no-remote', '--new-instance', url], {
          stdio: ['ignore', 'ignore', 'pipe'],
          windowsHide: false,
        });
      } else {
      portFile = path.join(profileDir, 'DevToolsActivePort');
      // A browser left over from a previous login may still hold the old port.
      try {
        fs.rmSync(portFile, { force: true });
      } catch {
        // Best effort.
      }
      child = spawn(
        browser,
        [
          '--remote-debugging-port=0',
          `--user-data-dir=${profileDir}`,
          '--no-first-run',
          '--no-default-browser-check',
          '--disable-features=Translate,MediaRouter',
          '--window-size=1280,860',
          url,
        ],
        { stdio: ['ignore', 'ignore', 'pipe'], windowsHide: false },
      );
      }
    }
    if (engine !== 'safari') {
    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString();
      if (stderr.length > 16_000) stderr = stderr.slice(-16_000);
    });
    if (engine === 'firefox') {
      await sleep(800);
      if (child.exitCode !== null) {
        fail(
          'browser_login_failed',
          `browser exited ${child.exitCode}: ${stderr.trim().slice(-2000)}`,
        );
      }
      await writeLine({ ok: true, status: 'ready', browser, pid: child.pid, engine });
    } else {
      const started = Date.now();
      while (Date.now() - started < timeoutMs) {
        if (fs.existsSync(portFile)) break;
        if (child.exitCode !== null) {
          fail(
            'browser_login_failed',
            `browser exited ${child.exitCode}: ${stderr.trim().slice(-2000)}`,
          );
        }
        await sleep(100);
      }
      if (!fs.existsSync(portFile)) {
        fail(
          'browser_login_failed',
          `browser did not open a DevTools port: ${stderr.trim().slice(-2000)}`,
        );
      }
      const [portLine] = fs.readFileSync(portFile, 'utf8').trim().split(/\r?\n/);
      const port = Number(portLine);
      if (!Number.isInteger(port) || port <= 0) {
        fail('browser_login_failed', `bad DevToolsActivePort: ${JSON.stringify(portLine)}`);
      }
      const target = await pageTarget(port, timeoutMs);
      cdp = await connect(target.webSocketDebuggerUrl, timeoutMs);
      await cdp.send('Page.enable');
      await cdp.send('Runtime.enable');
      await cdp.send('Page.navigate', { url });
      await sleep(500);
      await writeLine({ ok: true, status: 'ready', browser, pid: child.pid, engine });
    }
    }

    const command = JSON.parse(await nextLine());
    if (!command || command.action === 'close') {
      await cleanup();
      await writeLine({ ok: true, status: 'closed' });
      return 0;
    }
    if (command.action !== 'finish') {
      fail('browser_login_failed', `unknown login action ${JSON.stringify(command.action)}`);
    }
    let pageUrl = url;
    let title = '';
    let exported = [];
    if (engine === 'safari') {
      // Safari writes its shared jar while running; export it without closing
      // the user's browser window.
      exported = readSafariCookies();
      await writeLine({ ok: true, status: 'done', url: pageUrl, title, cookies: exported });
      return 0;
    }
    if (engine === 'firefox') {
      // Closing Firefox flushes cookies.sqlite; read it after the process exits.
      await cleanup();
      await sleep(200);
      exported = await readFirefoxCookies(profileDir);
      await writeLine({ ok: true, status: 'done', url: pageUrl, title, cookies: exported });
      return 0;
    }
    try {
      pageUrl = String(await cdp.evaluate('location.href'));
      title = String(await cdp.evaluate('document.title || ""'));
    } catch {
      // The operator may have closed the window; still try to export cookies.
    }
    let cookies = [];
    try {
      await cdp.send('Network.enable');
      const result = await cdp.send('Network.getAllCookies');
      cookies = Array.isArray(result.cookies) ? result.cookies : [];
    } catch {
      const result = await cdp.send('Storage.getCookies');
      cookies = Array.isArray(result.cookies) ? result.cookies : [];
    }
    exported = cookies.map((cookie) => ({
      name: String(cookie.name || ''),
      value: String(cookie.value || ''),
      domain: String(cookie.domain || ''),
      path: String(cookie.path || '/'),
      secure: cookie.secure === true,
      httpOnly: cookie.httpOnly === true,
      expires:
        typeof cookie.expires === 'number' && Number.isFinite(cookie.expires) && cookie.expires > 0
          ? cookie.expires
          : null,
      sameSite: typeof cookie.sameSite === 'string' ? cookie.sameSite : null,
    }));
    await cleanup();
    await writeLine({ ok: true, status: 'done', url: pageUrl, title, cookies: exported });
    return 0;
  } catch (error) {
    await cleanup();
    await writeLine({
      ok: false,
      code: error.code || 'browser_login_failed',
      message: error.message || String(error),
    });
    return 1;
  }
}

// ---------------------------------------------------------------------------
// Rendered HTML mode (`--render`)
// ---------------------------------------------------------------------------
//
// `research` falls back to this mode when a fetched HTML page is a thin shell
// whose prose only appears after scripts run. The page is loaded in the same
// headless Chromium used by `browser_check`; the serializer below walks the
// live DOM (including open shadow roots and same-origin/srcdoc frames) into a
// synthetic HTML string so the Rust Readability extractor can keep owning the
// prose selection. Closed shadow roots are recorded by a pre-load attachShadow
// hook installed on the top document and on paused cross-origin iframe targets;
// declarative closed roots (`<template shadowrootmode="closed">`) bypass that
// hook and are read through CDP's pierced DOM tree instead. Their content is
// flattened without reopening the root. Cross-origin frames (up to eight, nested
// ones included) are replaced in place by the render helper whenever the page
// snapshot leaves a `data-h-agent-frame` placeholder.

function snapshotDomForExtraction(startRoot = null, boundaryStart = false) {
  const MAX_HTML_CHARS = 2_000_000;
  const MAX_ATTRIBUTE_CHARS = 240;
  const MAX_NODES = 80_000;
  const ESCAPES = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' };
  const escapeHtml = (value) => String(value).replace(/[&<>"]/g, (ch) => ESCAPES[ch]);
  const keepAttributes = ['id', 'class', 'href', 'title', 'datetime', 'role', 'aria-label'];
  const dropped = new Set([
    'script',
    'style',
    'noscript',
    'template',
    'svg',
    'head',
    'meta',
    'link',
    'base',
  ]);
  let nodes = 0;
  let shadowRoots = 0;
  let frames = 0;
  let truncated = false;
  let length = 0;
  const output = [];
  const push = (text) => {
    if (!text) return;
    if (length >= MAX_HTML_CHARS) {
      truncated = true;
      return;
    }
    const piece =
      text.length > MAX_HTML_CHARS - length ? text.slice(0, MAX_HTML_CHARS - length) : text;
    output.push(piece);
    length += piece.length;
    if (piece.length < text.length) truncated = true;
  };
  const walk = (node, inBoundary = false) => {
    if (!node) return;
    if (node.nodeType === 11) {
      for (const child of node.childNodes) walk(child, inBoundary);
      return;
    }
    if (nodes >= MAX_NODES || length >= MAX_HTML_CHARS) {
      truncated = true;
      return;
    }
    if (node.nodeType === 3) {
      push(escapeHtml(node.nodeValue || ''));
      return;
    }
    if (node.nodeType !== 1) return;
    nodes += 1;
    let tag = String(node.tagName || '').toLowerCase();
    if (!tag || dropped.has(tag)) return;
    // Content flattened out of a shadow root or frame keeps its classes, but
    // loses article/main priority so it cannot hide the host page's prose.
    if (inBoundary && (tag === 'article' || tag === 'main')) tag = 'div';
    const isFrame = tag === 'iframe' || tag === 'frame';
    if (isFrame) {
      let frameDocument = null;
      try {
        frameDocument = node.contentDocument;
      } catch {
        frameDocument = null;
      }
      if (frameDocument && frameDocument.documentElement) {
        frames += 1;
        push('<div>');
        walk(frameDocument.documentElement, true);
        push('</div>');
      } else {
        let src = '';
        try {
          src = String(node.src || node.getAttribute('src') || '');
        } catch {
          src = '';
        }
        const escapedSrc = escapeHtml(src.slice(0, 600));
        push(`<div data-h-agent-frame="1" data-src="${escapedSrc}"></div>`);
      }
      return;
    }
    let attributes = '';
    for (const name of keepAttributes) {
      let value = null;
      try {
        value = node.getAttribute(name);
      } catch {
        value = null;
      }
      if (value === null || value === undefined || value === '') continue;
      if (name === 'href' && /^\s*javascript:/i.test(String(value))) continue;
      attributes += ` ${name}="${escapeHtml(String(value).slice(0, MAX_ATTRIBUTE_CHARS))}"`;
    }
    push(`<${tag}${attributes}>`);
    let shadow = null;
    try {
      shadow = node.shadowRoot;
    } catch {
      shadow = null;
    }
    if (!shadow) {
      try {
        const view = node.ownerDocument && node.ownerDocument.defaultView;
        const roots = view && view[Symbol.for('h-agent.closed-shadow-roots')];
        if (roots) shadow = roots.get(node) || null;
      } catch {
        shadow = null;
      }
    }
    if (!shadow) {
      let declarative = null;
      try {
        declarative = node.getAttribute('data-h-agent-closed-shadow');
      } catch {
        declarative = null;
      }
      if (declarative !== null && declarative !== undefined && declarative !== '') {
        push(
          `<div data-h-agent-closed-shadow="${escapeHtml(String(declarative).slice(0, 40))}"></div>`,
        );
        return;
      }
    }
    if (shadow) {
      shadowRoots += 1;
      for (const child of shadow.childNodes) walk(child, true);
    }
    // Light children are unreachable when a shadow root replaces them, except
    // that slotted nodes still render through <slot>; keep them in that case.
    let hasSlot = false;
    if (shadow) {
      try {
        hasSlot = Boolean(shadow.querySelector('slot'));
      } catch {
        hasSlot = false;
      }
    }
    if (!shadow || hasSlot) {
      for (const child of node.childNodes) walk(child, inBoundary);
    }
    push(`</${tag}>`);
  };
  const root = startRoot || document.body || document.documentElement;
  if (root) walk(root, boundaryStart);
  return {
    html: output.join(''),
    truncated,
    nodes,
    shadowRoots,
    frames,
  };
}

const CLOSED_SHADOW_HOOK_SOURCE = `(() => {
  const host = globalThis;
  const key = Symbol.for('h-agent.closed-shadow-roots');
  if (host[key] || typeof Element === 'undefined' || !Element.prototype || typeof Element.prototype.attachShadow !== 'function') return;
  const original = Element.prototype.attachShadow;
  const roots = new WeakMap();
  Object.defineProperty(host, key, { value: roots, enumerable: false, configurable: false, writable: false });
  Element.prototype.attachShadow = function attachShadow(init) {
    const root = original.call(this, init);
    try {
      if (root && root.mode === 'closed') roots.set(this, root);
    } catch {}
    return root;
  };
})();`;

const MAX_RENDER_ACTIONS = 16;
const RENDER_ACTION_BUDGET_MS = 8000;
const RENDER_ACTION_DEFAULT_TIMEOUT_MS = 2500;
const ACTION_CONTROL_RE = /[\u0000-\u001f\u007f]/;

function validateRenderActions(actions) {
  if (!Array.isArray(actions)) fail('browser_bad_args', 'render actions must be an array');
  if (actions.length > MAX_RENDER_ACTIONS) {
    fail('browser_bad_args', `render actions must contain at most ${MAX_RENDER_ACTIONS} steps`);
  }
  actions.forEach((action, index) => {
    const prefix = `render actions[${index}]`;
    if (!action || typeof action !== 'object' || Array.isArray(action)) {
      fail('browser_bad_args', `${prefix} must be an object`);
    }
    if (action.timeoutMs !== undefined) {
      if (
        !Number.isInteger(action.timeoutMs) ||
        action.timeoutMs < 100 ||
        action.timeoutMs > 5000
      ) {
        fail('browser_bad_args', `${prefix}: timeoutMs must be an integer between 100 and 5000`);
      }
    }
    const checkSelector = () => {
      if (
        typeof action.selector !== 'string' ||
        !action.selector.trim() ||
        action.selector.length > 512 ||
        ACTION_CONTROL_RE.test(action.selector)
      ) {
        fail('browser_bad_args', `${prefix}: selector must be 1..=512 non-control characters`);
      }
    };
    if (action.action === 'wait') {
      checkSelector();
      if (
        action.text !== undefined &&
        (typeof action.text !== 'string' || !action.text || [...action.text].length > 512)
      ) {
        fail('browser_bad_args', `${prefix}: wait text must be 1..=512 characters`);
      }
      return;
    }
    if (action.action === 'click') {
      checkSelector();
      return;
    }
    if (action.action === 'type') {
      checkSelector();
      if (typeof action.text !== 'string' || [...action.text].length > 4000) {
        fail('browser_bad_args', `${prefix}: type text must be a string of at most 4000 characters`);
      }
      return;
    }
    if (action.action === 'press') {
      if (
        typeof action.key !== 'string' ||
        !action.key ||
        action.key.length > 32 ||
        ACTION_CONTROL_RE.test(action.key)
      ) {
        fail('browser_bad_args', `${prefix}: press key must be 1..=32 printable characters`);
      }
      return;
    }
    fail('browser_bad_args', `${prefix}: unknown action ${JSON.stringify(action.action)}`);
  });
}

function keyDescriptor(key) {
  const named = {
    Enter: { code: 'Enter', vk: 13, text: '\r' },
    Tab: { code: 'Tab', vk: 9 },
    Escape: { code: 'Escape', vk: 27 },
    Backspace: { code: 'Backspace', vk: 8 },
    Delete: { code: 'Delete', vk: 46 },
    ArrowUp: { code: 'ArrowUp', vk: 38 },
    ArrowDown: { code: 'ArrowDown', vk: 40 },
    ArrowLeft: { code: 'ArrowLeft', vk: 37 },
    ArrowRight: { code: 'ArrowRight', vk: 39 },
    Home: { code: 'Home', vk: 36 },
    End: { code: 'End', vk: 35 },
    PageUp: { code: 'PageUp', vk: 33 },
    PageDown: { code: 'PageDown', vk: 34 },
    Space: { code: 'Space', vk: 32, text: ' ' },
  };
  if (named[key]) return named[key];
  if ([...key].length === 1) {
    const upper = key.toUpperCase();
    const codePoint = upper.codePointAt(0);
    const letter = /[A-Z]/.test(upper);
    const digit = /[0-9]/.test(upper);
    return {
      code: letter ? `Key${upper}` : digit ? `Digit${upper}` : '',
      vk: letter || digit ? codePoint : 0,
      text: key,
    };
  }
  return { code: key, vk: 0 };
}

async function checkAllowedAfterRenderAction(cdp, allowRemote) {
  let lastError = null;
  for (let attempt = 0; attempt < 8; attempt += 1) {
    try {
      return await ensureAllowedNavigation(cdp, allowRemote);
    } catch (error) {
      lastError = error;
      if (
        error?.code === 'browser_check_failed' &&
        String(error.message || '').includes('navigated outside the allowed surface')
      ) {
        throw error;
      }
      await sleep(100);
    }
  }
  throw lastError;
}

async function runRenderAction(cdp, action, deadline, allowRemote) {
  const budgetedTimeout = () => {
    const remaining = deadline - Date.now();
    if (remaining < 50) {
      fail(
        'browser_check_failed',
        `render action ${JSON.stringify(action.action)} could not run: ${RENDER_ACTION_BUDGET_MS}ms action budget exhausted`,
      );
    }
    const requested = Number.isInteger(action.timeoutMs)
      ? action.timeoutMs
      : RENDER_ACTION_DEFAULT_TIMEOUT_MS;
    return Math.max(50, Math.min(requested, remaining));
  };
  if (action.action === 'wait') {
    const timeoutMs = budgetedTimeout();
    await waitVisible(cdp, action.selector, timeoutMs);
    if (typeof action.text === 'string' && action.text) {
      const remaining = deadline - Date.now();
      if (remaining < 50) {
        fail(
          'browser_check_failed',
          `wait for text ${JSON.stringify(action.text)} could not run: ${RENDER_ACTION_BUDGET_MS}ms action budget exhausted`,
        );
      }
      await waitText(cdp, action.text, Math.min(timeoutMs, remaining));
    }
    return;
  }
  if (action.action === 'click') {
    budgetedTimeout();
    await waitVisible(cdp, action.selector, budgetedTimeout());
    const status = await cdp.evaluate(
      `(() => {
        const deepQuery = ${deepQueryForAction.toString()};
        const element = deepQuery(document, ${JSON.stringify(action.selector)});
        if (!element) return 'missing';
        if (element.disabled) return 'disabled';
        element.scrollIntoView({ block: 'center', inline: 'center' });
        element.click();
        return 'ok';
      })()`,
    );
    if (status !== 'ok') {
      fail(
        'browser_check_failed',
        `click target ${JSON.stringify(action.selector)} was ${String(status)}`,
      );
    }
    await sleep(50);
    await checkAllowedAfterRenderAction(cdp, allowRemote);
    return;
  }
  if (action.action === 'type') {
    budgetedTimeout();
    await waitVisible(cdp, action.selector, budgetedTimeout());
    const status = await cdp.evaluate(
      `(() => {
        const deepQuery = ${deepQueryForAction.toString()};
        const element = deepQuery(document, ${JSON.stringify(action.selector)});
        if (!element) return 'missing';
        if (element.disabled || element.readOnly) return 'not-editable';
        element.scrollIntoView({ block: 'center', inline: 'center' });
        element.focus();
        const EventCtor = element.ownerDocument?.defaultView?.Event || window.Event;
        const value = ${JSON.stringify(action.text)};
        if (element.isContentEditable) {
          element.textContent = value;
          element.dispatchEvent(new EventCtor('input', { bubbles: true }));
          element.dispatchEvent(new EventCtor('change', { bubbles: true }));
          return 'ok';
        }
        const prototype = Object.getPrototypeOf(element);
        const setter = Object.getOwnPropertyDescriptor(prototype, 'value')?.set;
        if (!setter) return 'not-a-text-field';
        setter.call(element, value);
        element.dispatchEvent(new EventCtor('input', { bubbles: true }));
        element.dispatchEvent(new EventCtor('change', { bubbles: true }));
        return 'ok';
      })()`,
    );
    if (status !== 'ok') {
      fail(
        'browser_check_failed',
        `type target ${JSON.stringify(action.selector)} was ${String(status)}`,
      );
    }
    return;
  }
  if (action.action === 'press') {
    budgetedTimeout();
    const def = keyDescriptor(action.key);
    const event = {
      key: action.key,
      code: def.code,
      windowsVirtualKeyCode: def.vk,
      nativeVirtualKeyCode: def.vk,
    };
    if (def.text !== undefined) event.text = def.text;
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', ...event });
    await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', ...event });
    await sleep(50);
    await checkAllowedAfterRenderAction(cdp, allowRemote);
    return;
  }
  fail('browser_bad_args', `unknown render action ${JSON.stringify(action.action)}`);
}
async function renderMode() {
  const writeLine = (object) =>
    new Promise((resolve) => {
      process.stdout.write(`${JSON.stringify(object)}\n`, resolve);
    });
  let temp = '';
  let started = null;
  let cdp = null;
  const cleanup = async () => {
    if (cdp) {
      try {
        await cdp.send('Browser.close');
      } catch {
        // Best effort; killed below if it did not close.
      }
      cdp.close();
      cdp = null;
    }
    if (started && started.child) {
      if (started.child.exitCode === null) killTree(started.child);
      started = null;
    }
    if (temp) {
      try {
        fs.rmSync(temp, { recursive: true, force: true });
      } catch {
        // Best effort.
      }
      temp = '';
    }
  };
  try {
    if (NODE_MAJOR < 22) {
      fail(
        'browser_runtime_missing',
        `Node 22 or newer is required for global WebSocket; this is Node ${process.versions.node}`,
      );
    }
    const spec = parseRequest();
    if (typeof spec.url !== 'string' || !spec.url) {
      fail('browser_bad_args', 'url is required');
    }
    const timeoutMs = Number.isInteger(spec.timeoutMs) ? spec.timeoutMs : DEFAULT_TIMEOUT_MS;
    if (timeoutMs < 1000 || timeoutMs > 60_000) {
      fail('browser_bad_args', 'timeoutMs must be between 1000 and 60000');
    }
    const settleMs = Number.isInteger(spec.settleMs)
      ? Math.min(5000, Math.max(0, spec.settleMs))
      : 400;
    const renderActions = spec.actions === undefined ? [] : spec.actions;
    validateRenderActions(renderActions);
    temp = fs.mkdtempSync(path.join(os.tmpdir(), 'agent-page-render-'));
    const browser = findBrowser(spec.browser);
    started = await startBrowser(browser, temp, timeoutMs);
    const target = await pageTarget(started.port, timeoutMs);
    cdp = await connect(target.webSocketDebuggerUrl, timeoutMs);
    await cdp.send('Page.enable');
    await cdp.send('Runtime.enable');
    await cdp.send('Network.enable');
    await cdp.send('Page.addScriptToEvaluateOnNewDocument', {
      source: CLOSED_SHADOW_HOOK_SOURCE,
    });
    // Same-process child frames share this target and inherit the pre-load hook.
    // Cross-origin (out-of-process) iframes are separate targets, so attach to
    // them while they are still paused, install the same hook on the new
    // document, then let them load. State is kept per iframe target.
    const mainContexts = new Map();
    cdp.on('Runtime.executionContextCreated', (params) => {
      const context = params.context || {};
      const aux = context.auxData || {};
      if (context.id && aux.frameId && aux.isDefault && aux.type === 'default') {
        mainContexts.set(aux.frameId, context.id);
      }
    });
    cdp.on('Runtime.executionContextDestroyed', (params) => {
      for (const [frameId, contextId] of mainContexts) {
        if (contextId === params.executionContextId) mainContexts.delete(frameId);
      }
    });
    const attachedFrames = new Map();
    const attachSetups = [];
    cdp.on('Target.attachedToTarget', (params) => {
      const sessionId = params.sessionId;
      const targetInfo = params.targetInfo || {};
      const waiting = params.waitingForDebugger === true;
      if (!sessionId) return;
      if (targetInfo.type !== 'iframe' && targetInfo.type !== 'frame') {
        if (waiting) cdp.send('Runtime.runIfWaitingForDebugger', {}, sessionId).catch(() => {});
        return;
      }
      const setup = (async () => {
        let frameId = '';
        let frameUrl = String(targetInfo.url || '');
        try {
          await cdp.send('Page.enable', {}, sessionId);
          await cdp.send('Runtime.enable', {}, sessionId);
          await cdp.send(
            'Page.addScriptToEvaluateOnNewDocument',
            { source: CLOSED_SHADOW_HOOK_SOURCE },
            sessionId,
          );
          const tree = await cdp.send('Page.getFrameTree', {}, sessionId);
          const frame = tree?.frameTree?.frame || {};
          frameId = String(frame.id || targetInfo.targetId || '');
          frameUrl = String(frame.url || frameUrl);
          // Nested out-of-process iframes are children of this target; attach
          // recursively so they get the same pre-load hook too.
          await cdp
            .send(
              'Target.setAutoAttach',
              { autoAttach: true, waitForDebuggerOnStart: true, flatten: true },
              sessionId,
            )
            .catch(() => {});
        } catch {
          frameId = String(targetInfo.targetId || '');
        } finally {
          if (frameId) {
            attachedFrames.set(frameId, {
              sessionId,
              targetId: String(targetInfo.targetId || ''),
              url: frameUrl,
            });
          }
          if (waiting) {
            await cdp.send('Runtime.runIfWaitingForDebugger', {}, sessionId).catch(() => {});
          }
        }
      })();
      attachSetups.push(setup);
    });
    await cdp.send('Target.setAutoAttach', {
      autoAttach: true,
      waitForDebuggerOnStart: true,
      flatten: true,
    });
    const pendingRequests = new Set();
    cdp.on('Network.requestWillBeSent', (params) => {
      if (params.requestId) pendingRequests.add(params.requestId);
    });
    cdp.on('Network.loadingFinished', (params) => {
      if (params.requestId) pendingRequests.delete(params.requestId);
    });
    cdp.on('Network.loadingFailed', (params) => {
      if (params.requestId) pendingRequests.delete(params.requestId);
    });
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await cdp.send('Target.setDiscoverTargets', { discover: true });
    let targetOrigin = '';
    try {
      targetOrigin = new URL(spec.url).origin;
    } catch {
      fail('browser_bad_args', 'url must be absolute');
    }
    if (spec.headers && typeof spec.headers === 'object' && !Array.isArray(spec.headers)) {
      const headers = {};
      for (const [name, value] of Object.entries(spec.headers)) {
        if (name && typeof value === 'string') headers[name] = value;
      }
      if (Object.keys(headers).length > 0) {
        // Scope caller credentials to the top-level origin: Network.setExtraHTTPHeaders
        // would also send them to third-party scripts, images and iframes.
        await cdp.send('Fetch.enable', {
          patterns: [{ urlPattern: '*', resourceType: 'Document', requestStage: 'Request' }],
        });
        cdp.on('Fetch.requestPaused', async (params, sessionId) => {
          const requestId = params.requestId;
          const continueWithout = () =>
            cdp.send('Fetch.continueRequest', { requestId }, sessionId).catch(() => {});
          try {
            const request = params.request || {};
            let origin = '';
            try {
              origin = new URL(request.url).origin;
            } catch {
              origin = '';
            }
            if (!requestId || origin !== targetOrigin) {
              await continueWithout();
              return;
            }
            const merged = new Map();
            for (const [name, value] of Object.entries(request.headers || {})) {
              const key = String(name).toLowerCase();
              merged.set(key, { name: String(name), value: String(value) });
            }
            for (const [name, value] of Object.entries(headers)) {
              merged.set(name.toLowerCase(), { name, value });
            }
            await cdp.send(
              'Fetch.continueRequest',
              { requestId, headers: Array.from(merged.values()) },
              sessionId,
            );
          } catch {
            await continueWithout();
          }
        });
      }
    }
    const navigation = await cdp.send('Page.navigate', { url: spec.url });
    if (navigation.errorText) {
      fail('browser_check_failed', `navigation failed: ${navigation.errorText}`);
    }
    await waitReady(cdp, timeoutMs);
    // Optional caller-supplied DOM-local actions (wait/click/type/press) run
    // after load and before scrolling, settling and snapshotting. Their total
    // budget is bounded so a stuck selector cannot hold the render forever.
    let actionsExecuted = 0;
    if (renderActions.length > 0) {
      const actionsDeadline = Date.now() + RENDER_ACTION_BUDGET_MS;
      for (const action of renderActions) {
        await runRenderAction(cdp, action, actionsDeadline, spec.allowRemote === true);
        actionsExecuted += 1;
      }
      const readyBudget = Math.max(100, Math.min(2000, actionsDeadline - Date.now()));
      try {
        await waitReady(cdp, readyBudget);
      } catch {
        // Some clicks update the DOM without navigating; settle below still runs.
      }
    }
    // Long pages often mount sections or iframes only when they approach the
    // viewport. Walk down a bounded number of viewport steps, then return to
    // the top; the settle loop below waits for resulting fetches and DOM
    // updates to finish before snapshotting.
    try {
      const viewport = Number(await cdp.evaluate('window.innerHeight || 0'));
      let height = Number(await cdp.evaluate('document.documentElement.scrollHeight || 0'));
      if (
        Number.isFinite(viewport) &&
        viewport > 0 &&
        Number.isFinite(height) &&
        height > viewport + 150
      ) {
        for (let step = 1; step <= 6; step += 1) {
          const target = Math.min(height, Math.round(viewport * 0.85 * step));
          await cdp.evaluate(`window.scrollTo(0, ${target})`);
          await sleep(120);
          try {
            const next = Number(await cdp.evaluate('document.documentElement.scrollHeight || 0'));
            if (Number.isFinite(next) && next > height + 200) height = next;
          } catch {
            // Page navigated or detached while scrolling; stop quietly.
          }
          if (target >= height) break;
        }
        await cdp.evaluate('window.scrollTo(0, 0)');
      }
    } catch {
      // Scrolling is a best-effort enhancement; never fail the render for it.
    }
    // Wait for in-flight subresources and client-side DOM updates instead of a
    // fixed post-load sleep. Pages that fetch content on a short timer need a
    // minimum observation window; persistent connections fall back to DOM
    // stability so analytics beacons or SSE streams cannot stall the render.
    const settleStarted = Date.now();
    const settleBudget = Math.min(5000, Math.max(1200, timeoutMs));
    let lastSignature = '';
    let stablePolls = 0;
    let idlePolls = 0;
    while (Date.now() - settleStarted < settleBudget) {
      await sleep(120);
      let signature = '';
      try {
        signature = String(
          await cdp.evaluate(
            '(() => { const b = document.body; return String(b ? (b.innerText || "").length : 0) + ":" + String(document.getElementsByTagName("*").length); })()',
          ),
        );
      } catch {
        signature = '';
      }
      if (signature && signature === lastSignature) stablePolls += 1;
      else {
        stablePolls = 0;
        lastSignature = signature;
      }
      if (pendingRequests.size === 0) idlePolls += 1;
      else idlePolls = 0;
      const elapsed = Date.now() - settleStarted;
      if (elapsed >= Math.max(settleMs, 800) && stablePolls >= 2 && idlePolls >= 2) break;
      if (elapsed >= Math.max(settleMs, 1200) && stablePolls >= 4) break;
    }
    // Declarative closed shadow roots (`<template shadowrootmode="closed">`) are
    // created by the HTML parser without calling attachShadow, so the JS hook
    // never sees them. Ask CDP's DOM domain for the pierced tree, mark each
    // closed-root host with a temporary attribute, and serialize that closed
    // root object through the same serializer via the main world's CDP handle.
    await Promise.allSettled(attachSetups);
    const closedFragments = new Map();
    let closedSequence = 0;
    const closedAttrName = 'data-h-agent-closed-shadow';
    const collectClosedDeclarativeRoots = async (sessionId) => {
      const send = (method, params = {}) => cdp.send(method, params, sessionId);
      try {
        await send('DOM.enable').catch(() => {});
        const doc = await send('DOM.getDocument', { depth: -1, pierce: true });
        const hosts = [];
        let visited = 0;
        const walkNode = (node) => {
          if (!node || visited > 200_000) return;
          visited += 1;
          for (const shadowRoot of node.shadowRoots || []) {
            if (
              shadowRoot?.shadowRootType === 'closed' &&
              node.nodeId &&
              shadowRoot.nodeId &&
              closedSequence < 64
            ) {
              const id = String(closedSequence);
              closedSequence += 1;
              hosts.push({ id, hostNodeId: node.nodeId, shadowNodeId: shadowRoot.nodeId });
            }
            walkNode(shadowRoot);
          }
          if (node.contentDocument) walkNode(node.contentDocument);
          for (const child of node.children || []) walkNode(child);
        };
        walkNode(doc.root);
        for (const host of hosts) {
          try {
            await send('DOM.setAttributeValue', {
              nodeId: host.hostNodeId,
              name: closedAttrName,
              value: host.id,
            });
            const resolved = await send('DOM.resolveNode', { nodeId: host.shadowNodeId });
            const objectId = resolved?.object?.objectId;
            if (!objectId) continue;
            const evaluated = await send('Runtime.callFunctionOn', {
              objectId,
              functionDeclaration: `function(){ return (${snapshotDomForExtraction.toString()})(this, true); }`,
              returnByValue: true,
              awaitPromise: true,
            });
            const value = evaluated?.result?.value;
            if (value?.html) closedFragments.set(host.id, value);
          } catch {
            // Closed declarative root may detach meanwhile; skip it.
          }
        }
      } catch {
        // DOM piercing is best effort; the JS snapshot still runs.
      }
    };
    await collectClosedDeclarativeRoots(null);
    for (const info of attachedFrames.values()) {
      await collectClosedDeclarativeRoots(info.sessionId);
    }
    const finalUrl = await ensureAllowedNavigation(cdp, spec.allowRemote === true);
    const title = String(await cdp.evaluate('document.title || ""'));
    const snapshot = await cdp.evaluate(`(${snapshotDomForExtraction.toString()})()`);
    let html = String(snapshot?.html || '');
    let truncated = snapshot?.truncated === true;
    let nodes = Number(snapshot?.nodes || 0);
    let shadowRoots = Number(snapshot?.shadowRoots || 0);
    let frames = Number(snapshot?.frames || 0);
    // Cross-origin iframes are transparent to the main frame serializer. Flatten
    // up to eight of them (nested ones included, children first) from their own
    // paused target with the closed-shadow hook, a same-process main world, or
    // an isolated world as a last resort.
    const escapeFrameAttr = (value) =>
      String(value).replace(/[&<>"]/g, (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[ch]);
    const spliceWrapper = (htmlIn, frameUrl, wrapper) => {
      if (frameUrl) {
        const marker = `<div data-h-agent-frame="1" data-src="${escapeFrameAttr(String(frameUrl).slice(0, 600))}"></div>`;
        const at = htmlIn.indexOf(marker);
        if (at >= 0) {
          return htmlIn.slice(0, at) + wrapper + htmlIn.slice(at + marker.length);
        }
      }
      const closing = htmlIn.toLowerCase().lastIndexOf('</body>');
      if (closing >= 0) {
        return htmlIn.slice(0, closing) + wrapper + htmlIn.slice(closing);
      }
      return htmlIn + wrapper;
    };
    const frameRecords = new Map();
    let frameSequence = 0;
    const addFrameRecord = (id, parentId, url) => {
      if (!id || frameRecords.has(id)) return;
      if (!/^https?:/i.test(String(url || ''))) return;
      let origin = '';
      try {
        origin = new URL(url).origin;
      } catch {
        return;
      }
      frameRecords.set(id, { id, parentId, url: String(url), origin, order: frameSequence, snapshot: null });
      frameSequence += 1;
    };
    try {
      const tree = await cdp.send('Page.getFrameTree');
      const walk = (node, nearestFrameId, parentOrigin) => {
        const frame = node.frame || {};
        let currentParent = nearestFrameId;
        let currentOrigin = parentOrigin;
        if (frame.id) {
          let origin = '';
          try {
            origin = /^https?:/i.test(String(frame.url || '')) ? new URL(frame.url).origin : '';
          } catch {
            origin = '';
          }
          const before = frameRecords.size;
          if (origin && origin !== parentOrigin) {
            addFrameRecord(frame.id, nearestFrameId, frame.url);
          }
          if (frameRecords.size > before) {
            currentParent = frame.id;
            currentOrigin = origin;
          }
        }
        for (const child of node.childFrames || []) walk(child, currentParent, currentOrigin);
      };
      // Start at the root's children; the root itself is the main frame.
      for (const child of tree.frameTree?.childFrames || []) walk(child, null, targetOrigin);
    } catch {
      // Fall through to attached targets below.
    }
    for (const [frameId, info] of attachedFrames) {
      if (frameId === target.id || frameRecords.has(frameId)) continue;
      try {
        const ownTree = await cdp.send('Page.getFrameTree', {}, info.sessionId);
        const ownFrame = ownTree?.frameTree?.frame || {};
        if (ownFrame.url) info.url = String(ownFrame.url);
        addFrameRecord(frameId, null, info.url);
      } catch {
        // Session may have gone away; ignore.
      }
    }
    const extractFrame = async (options) => {
      for (let attempt = 0; attempt < 10; attempt += 1) {
        try {
          const ready = await cdp.evaluate('document.readyState', options);
          if (ready === 'complete' || ready === 'interactive') {
            const frameSnapshot = await cdp.evaluate(
              `(${snapshotDomForExtraction.toString()})()`,
              options,
            );
            if (frameSnapshot?.html) return frameSnapshot;
          }
        } catch {
          // Detached or still loading; retry briefly.
        }
        await sleep(100);
      }
      return null;
    };
    const orderedRecords = Array.from(frameRecords.values()).sort((a, b) => a.order - b.order);
    for (const record of orderedRecords.slice(0, 8)) {
      if (html.length >= 2_000_000) {
        truncated = true;
        break;
      }
      try {
        const attached = attachedFrames.get(record.id);
        let options = null;
        if (attached) {
          options = { sessionId: attached.sessionId };
        } else if (mainContexts.has(record.id)) {
          options = { contextId: mainContexts.get(record.id) };
        } else {
          const world = await cdp.send('Page.createIsolatedWorld', {
            frameId: record.id,
            worldName: 'h-agent-extract',
          });
          if (world.executionContextId) options = { contextId: world.executionContextId };
        }
        if (!options) continue;
        const frameSnapshot = await extractFrame(options);
        if (!frameSnapshot?.html) continue;
        record.snapshot = frameSnapshot;
        nodes += Number(frameSnapshot.nodes || 0);
        shadowRoots += Number(frameSnapshot.shadowRoots || 0);
        frames += 1;
        truncated = truncated || frameSnapshot.truncated === true;
      } catch {
        // Frame may be detached or inaccessible; skip it.
      }
    }
    if (orderedRecords.length > 8) truncated = true;
    const materializeFrame = (record, seen = new Set()) => {
      if (!record?.snapshot?.html || seen.has(record.id)) return '';
      seen.add(record.id);
      let content = String(record.snapshot.html);
      for (const child of orderedRecords) {
        if (child.parentId !== record.id || !child.snapshot?.html) continue;
        const childHtml = materializeFrame(child, seen);
        if (!childHtml) continue;
        content = spliceWrapper(
          content,
          child.url,
          `<div class="rendered-cross-origin-frame">${childHtml}</div>`,
        );
      }
      return content
        .replace(/<\/?(?:html|body|head)[^>]*>/gi, '')
        .replace(/<(\/?)article\b/gi, '<$1div')
        .replace(/<(\/?)main\b/gi, '<$1div');
    };
    for (const record of orderedRecords) {
      if (!record.snapshot?.html) continue;
      if (record.parentId && frameRecords.get(record.parentId)?.snapshot?.html) continue;
      if (html.length >= 2_000_000) {
        truncated = true;
        break;
      }
      const fragment = materializeFrame(record);
      if (!fragment) continue;
      const remaining = 2_000_000 - html.length;
      const piece = fragment.slice(0, Math.max(0, remaining - 64));
      if (piece.length < fragment.length) truncated = true;
      html = spliceWrapper(html, record.url, `<div class="rendered-cross-origin-frame">${piece}</div>`);
    }
    // Fill declarative closed-root placeholders with their serialized fragments.
    // Parents were assigned lower ids than nested roots, so replacing in id
    // order also fills closed shadow roots nested inside closed roots.
    for (const [id, fragment] of closedFragments) {
      if (!fragment?.html) continue;
      const marker = `<div ${closedAttrName}="${id}"></div>`;
      const at = html.indexOf(marker);
      if (at < 0) continue;
      const wrapper = `<div class="rendered-closed-shadow">${String(fragment.html)}</div>`;
      html = html.slice(0, at) + wrapper + html.slice(at + marker.length);
      nodes += Number(fragment.nodes || 0);
      shadowRoots += 1 + Number(fragment.shadowRoots || 0);
      frames += Number(fragment.frames || 0);
      truncated = truncated || fragment.truncated === true;
    }
    if (html.length > 2_000_000) {
      html = html.slice(0, 2_000_000);
      truncated = true;
    }
    await writeLine({
      ok: true,
      finalUrl,
      title,
      html,
      truncated,
      nodes,
      shadowRoots,
      frames,
      actionsExecuted,
    });
    await cleanup();
    return 0;
  } catch (error) {
    await cleanup();
    await writeLine({
      ok: false,
      code: error.code || 'browser_check_failed',
      message: error.message || String(error),
    });
    return 1;
  }
}

// Internal helper mode: export `cookies.sqlite` rows as JSON. Used by the
// Firefox login path and by the fixture test for that path.
if (process.argv.includes('--firefox-cookies')) {
  const index = process.argv.indexOf('--firefox-cookies');
  const dir = process.argv[index + 1] || '';
  try {
    if (!dir) fail('browser_login_failed', '--firefox-cookies needs a profile directory');
    const cookies = await readFirefoxCookies(dir);
    process.stdout.write(`${JSON.stringify({ ok: true, cookies })}\n`);
    process.exit(0);
  } catch (error) {
    process.stdout.write(
      `${JSON.stringify({
        ok: false,
        code: error.code || 'browser_login_failed',
        message: error.message || String(error),
      })}\n`,
    );
    process.exit(1);
  }
}

// Internal helper mode: export a Safari `Cookies.binarycookies` file as JSON.
// Used by the Safari login path and by the fixture test for that parser.
if (process.argv.includes('--safari-cookies')) {
  const index = process.argv.indexOf('--safari-cookies');
  const file = process.argv[index + 1] || '';
  try {
    if (!file) fail('browser_login_failed', '--safari-cookies needs a cookie file');
    const cookies = readSafariCookies(file);
    process.stdout.write(`${JSON.stringify({ ok: true, cookies })}\n`);
    process.exit(0);
  } catch (error) {
    process.stdout.write(
      `${JSON.stringify({
        ok: false,
        code: error.code || 'browser_login_failed',
        message: error.message || String(error),
      })}\n`,
    );
    process.exit(1);
  }
}

if (process.argv.includes('--render')) {
  process.exit(await renderMode());
}

if (process.argv.includes('--login')) {
  process.exit(await loginMode());
}

// In `--serve` mode the helper stays alive and answers one JSON line per request.
if (process.argv.includes('--serve')) {
  await serveMode();
  process.exit(0);
}

// ---------------------------------------------------------------------------
// One-shot mode (the original `browser_check` contract)
// ---------------------------------------------------------------------------

const report = { ok: false };
let temp = '';
let started = null;
let cdp = null;

try {
  if (NODE_MAJOR < 22) {
    fail(
      'browser_runtime_missing',
      `Node 22 or newer is required for global WebSocket; this is Node ${process.versions.node}`,
    );
  }
  const spec = parseRequest();
  workspaceRoot = typeof spec.workspace === 'string' ? spec.workspace : '';
  report.url = spec.url;
  report.viewport = { width: spec.width, height: spec.height };
  const timeoutMs = Number.isInteger(spec.timeoutMs) ? spec.timeoutMs : DEFAULT_TIMEOUT_MS;
  if (typeof spec.url !== 'string' || !spec.url) {
    fail('browser_bad_args', 'url is required');
  }
  if (!Number.isInteger(spec.width) || spec.width < 320 || spec.width > 4096) {
    fail('browser_bad_args', 'width must be an integer between 320 and 4096');
  }
  if (!Number.isInteger(spec.height) || spec.height < 320 || spec.height > 4096) {
    fail('browser_bad_args', 'height must be an integer between 320 and 4096');
  }
  if (timeoutMs < 1000 || timeoutMs > 60_000) {
    fail('browser_bad_args', 'timeoutMs must be between 1000 and 60000');
  }

  temp = fs.mkdtempSync(path.join(os.tmpdir(), 'agent-browser-tool-'));
  const browser = findBrowser(spec.browser);
  report.browser = browser;
  started = await startBrowser(browser, temp, timeoutMs);
  const target = await pageTarget(started.port, timeoutMs);
  cdp = await connect(target.webSocketDebuggerUrl, timeoutMs);

  await cdp.send('Page.enable');
  await cdp.send('Runtime.enable');
  await cdp.send('Log.enable');
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: spec.width,
    height: spec.height,
    deviceScaleFactor: 1,
    mobile: false,
  });

  const navigation = await cdp.send('Page.navigate', { url: spec.url });
  if (navigation.errorText) {
    fail('browser_check_failed', `navigation failed: ${navigation.errorText}`);
  }
  await waitReady(cdp, timeoutMs);
  await sleep(100);

  const finalUrl = await ensureAllowedNavigation(cdp, spec.allowRemote === true);
  report.finalUrl = finalUrl;
  report.title = String(await cdp.evaluate('document.title || ""'));
  report.status = 'loaded';
  report.selectors = [];
  for (const selector of spec.selectors || []) {
    const rect = await waitVisible(cdp, selector, timeoutMs);
    report.selectors.push({ selector, visible: true, width: rect.width, height: rect.height });
  }
  report.text = [];
  for (const needle of spec.text || []) {
    await waitText(cdp, needle, timeoutMs);
    report.text.push({ text: needle, found: true });
  }

  report.actions = [];
  for (const action of spec.actions || []) {
    report.actions.push(await runAction(cdp, action, timeoutMs));
    await ensureAllowedNavigation(cdp, spec.allowRemote === true);
  }

  if (spec.screenshot) {
    report.screenshot = { path: spec.screenshot, bytes: await capture(cdp, spec.screenshot) };
  }

  const entries = consoleEntries(cdp);
  report.console = entries;
  if (spec.failOnConsoleError !== false) {
    const failures = filteredConsole(entries, spec.allowConsole);
    if (failures.length > 0) {
      fail(
        'browser_check_failed',
        `browser console reported ${failures.length} error(s): ${failures
          .slice(0, 3)
          .map((entry) => `${entry.source}: ${entry.text}`)
          .join(' | ')}`,
        { console: entries },
      );
    }
  }

  report.ok = true;
  await cdp.send('Browser.close').catch(() => {});
} catch (error) {
  report.ok = false;
  report.code = error.code || 'browser_check_failed';
  report.message = error.message || String(error);
  if (error.details) report.details = error.details;
} finally {
  if (cdp) cdp.close();
  if (started) killTree(started.child);
  if (temp) {
    try {
      fs.rmSync(temp, { recursive: true, force: true });
    } catch {
      // Best effort.
    }
  }
}

writeReport(report, () => process.exit(report.ok ? 0 : 1));
