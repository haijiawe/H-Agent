#!/usr/bin/env node

// A deterministic multi-turn tool workload for H-Agent. It drives the real
// `h-agent chat` process against a scripted OpenAI-compatible provider, so the
// measured tool loop, tool_search schema loading and `request/context` prefix
// bytes are exercised end to end without spending gateway tokens or depending
// on a model's mood.
//
// The scripted turn has three model calls:
//   1. tool_search("浏览器会话")   -> loads a long-tail schema
//   2. fs_read("notes.md")         -> runs a real workspace tool
//   3. final text                  -> TOOL_TURN_OK
//
// The second request must carry the loaded tool, and the third tool result
// must contain the file's marker; otherwise the run is recorded as failed.

import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";

import { summarize } from "./lib.mjs";

const USAGE = `agent perf multi-turn tool workload

Usage:
  node scripts/perf/tool_turn.mjs [flags]

Flags:
  --binary <path>      h-agent binary (default $H_AGENT_BIN or "h-agent")
  --workbench <slug>   workbench to run under (default general)
  --sandbox <mode>     sandbox mode (default workspace-write)
  --runs <n>           independent sessions to measure (default 3)
  --out <dir>          write tool-turn.json and tool-turn.md there
  --json               print JSON instead of Markdown
  -h, --help           print this

No network provider is configured: the script starts a loopback provider and
points the child at it via H_AGENT_BASE_URL.
`;

const NOTES = "PERF-NOTES-OK: measured by scripts/perf/tool_turn.mjs\n";
const PROMPT = "PERF TOOL TURN: search a long-tail tool, read notes.md, then answer.";
const FINAL_TEXT = "TOOL_TURN_OK";
const SEARCH_TOOL = "browser_session";

function nextValue(args, index, flag) {
  const value = args[index + 1];
  if (value === undefined || value.startsWith("-")) throw new Error(`${flag} needs a value`);
  return value;
}

function positiveInt(text, flag) {
  const value = Number(text);
  if (!Number.isInteger(value) || value < 1) throw new Error(`${flag} needs a positive integer`);
  return value;
}

function parseArgs(argv) {
  const options = {
    binary: process.env.H_AGENT_BIN || "h-agent",
    workbench: "general",
    sandbox: "workspace-write",
    runs: 3,
    out: "",
    json: false,
    help: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    switch (arg) {
      case "-h":
      case "--help":
        options.help = true;
        break;
      case "--binary":
        options.binary = nextValue(argv, index, arg);
        index += 1;
        break;
      case "--workbench":
        options.workbench = nextValue(argv, index, arg);
        index += 1;
        break;
      case "--sandbox":
        options.sandbox = nextValue(argv, index, arg);
        index += 1;
        break;
      case "--runs":
        options.runs = positiveInt(nextValue(argv, index, arg), arg);
        index += 1;
        break;
      case "--out":
        options.out = nextValue(argv, index, arg);
        index += 1;
        break;
      case "--json":
        options.json = true;
        break;
      default:
        throw new Error(`unknown flag ${JSON.stringify(arg)}`);
    }
  }
  return options;
}

function writeChunk(res, delta, finishReason = null) {
  res.write(
    `data: ${JSON.stringify({
      id: "chatcmpl-perf-tool-turn",
      object: "chat.completion.chunk",
      created: 1,
      model: "perf-tool-turn",
      choices: [{ index: 0, delta, finish_reason: finishReason }],
    })}\n\n`,
  );
}

function respondText(res, text) {
  writeChunk(res, { role: "assistant", content: "" });
  writeChunk(res, { content: text });
  writeChunk(res, {}, "stop");
  res.write("data: [DONE]\n\n");
  res.end();
}

function respondToolCall(res, id, name, args) {
  writeChunk(res, {
    role: "assistant",
    content: null,
    tool_calls: [
      {
        index: 0,
        id,
        type: "function",
        function: { name, arguments: JSON.stringify(args) },
      },
    ],
  });
  writeChunk(res, {}, "tool_calls");
  res.write("data: [DONE]\n\n");
  res.end();
}

function toolMessagesOf(request) {
  return (request.messages ?? []).filter(
    (message) => message.role === "tool" || message.role === "function",
  );
}

function startProvider() {
  const requests = [];
  const server = http.createServer((req, res) => {
    if (req.method !== "POST" || !(req.url || "").endsWith("/chat/completions")) {
      res.writeHead(404, { "content-type": "text/plain" });
      res.end("not found");
      return;
    }
    let body = "";
    req.on("data", (chunk) => {
      body += chunk;
      if (body.length > 16 << 20) req.destroy();
    });
    req.on("end", () => {
      let parsed;
      try {
        parsed = JSON.parse(body);
      } catch {
        res.writeHead(400, { "content-type": "text/plain" });
        res.end("bad json");
        return;
      }
      // `connection: close` avoids a stale keep-alive socket turning the
      // second scripted call into a transport error on a loaded machine.
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-cache",
        connection: "close",
      });
      requests.push({
        parsed,
        rawBytes: Buffer.byteLength(body),
      });
      const toolMessages = toolMessagesOf(parsed);
      if (toolMessages.length === 0) {
        respondToolCall(res, "perf-search", "tool_search", { query: "浏览器会话" });
      } else if (toolMessages.length === 1) {
        respondToolCall(res, "perf-read", "fs_read", { path: "notes.md" });
      } else {
        respondText(res, FINAL_TEXT);
      }
    });
  });
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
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

function systemBytesOf(request) {
  return (request.messages ?? [])
    .filter((message) => message.role === "system")
    .reduce((total, message) => total + Buffer.byteLength(String(message.content ?? "")), 0);
}

function toolsOf(request) {
  return Array.isArray(request.tools) ? request.tools : [];
}

function schemaNames(request) {
  return toolsOf(request).map((tool) => tool.function?.name ?? tool.name ?? "");
}

function readSessionPrefix(file) {
  if (!fs.existsSync(file)) return null;
  let toolsBytes = 0;
  let systemBytes = 0;
  let toolCount = 0;
  let requests = 0;
  for (const line of fs.readFileSync(file, "utf8").split("\n")) {
    if (!line.trim()) continue;
    let event;
    try {
      event = JSON.parse(line);
    } catch {
      continue;
    }
    if (event.type !== "request/context") continue;
    requests += 1;
    const payload = event.payload ?? {};
    toolsBytes = Number(payload.toolsBytes ?? toolsBytes) || toolsBytes;
    systemBytes = Number(payload.systemBytes ?? systemBytes) || systemBytes;
    toolCount = Number(payload.tools ?? toolCount) || toolCount;
  }
  return { requests, systemBytes, toolsBytes, toolCount };
}

function runChild(binary, args, env, cwd) {
  return new Promise((resolve) => {
    const started = performance.now();
    const child = spawn(binary, args, {
      cwd,
      env,
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.on("error", (error) => {
      resolve({
        code: null,
        wallMs: performance.now() - started,
        stdout,
        stderr: `${stderr}\nspawn error: ${error.message}`,
      });
    });
    child.on("close", (code) => {
      resolve({
        code,
        wallMs: performance.now() - started,
        stdout,
        stderr,
      });
    });
  });
}

async function measureRun({ binary, workbench, sandbox, run, provider }) {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "h-agent-perf-turn-"));
  const home = path.join(temp, "home");
  const workspace = path.join(temp, "workspace");
  fs.mkdirSync(home, { recursive: true });
  fs.mkdirSync(workspace, { recursive: true });
  fs.writeFileSync(path.join(workspace, "notes.md"), NOTES, "utf8");
  fs.writeFileSync(
    path.join(home, "config.json"),
    `${JSON.stringify({ model: "fake", memory: { autoExtract: false } }, null, 2)}\n`,
    "utf8",
  );
  const sessionId = `perf-tool-turn-${run}`;
  provider.requests.length = 0;
  const result = await runChild(
    binary,
    [
      "chat",
      "--model",
      "fake",
      "--workbench",
      workbench,
      "--sandbox",
      sandbox,
      "--session",
      sessionId,
      "--approve",
      "never",
      PROMPT,
    ],
    {
      ...process.env,
      H_AGENT_HOME: home,
      H_AGENT_BASE_URL: provider.url,
      H_AGENT_API_KEY: "perf-tool-turn",
    },
    workspace,
  );
  const requests = provider.requests.map(({ parsed, rawBytes }) => {
    const tools = toolsOf(parsed);
    return {
      messages: (parsed.messages ?? []).length,
      rawBytes,
      systemBytes: systemBytesOf(parsed),
      tools: tools.length,
      toolsBytes: Buffer.byteLength(JSON.stringify(tools)),
      hasLoadedTool: schemaNames(parsed).includes(SEARCH_TOOL),
    };
  });
  const sessionFile = path.join(home, "sessions", `${sessionId}.jsonl`);
  const sessionPrefix = readSessionPrefix(sessionFile);
  const thirdToolResult =
    provider.requests.length >= 3
      ? JSON.stringify(toolMessagesOf(provider.requests[2].parsed)[1]?.content ?? "")
      : "";
  const checks = {
    exit: result.code === 0,
    answer: result.stdout.includes(FINAL_TEXT),
    threeRequests: requests.length === 3,
    searchLoadedLongTail: requests.length >= 2 && requests[0].hasLoadedTool === false && requests[1].hasLoadedTool,
    toolExecuted: thirdToolResult.includes("PERF-NOTES-OK"),
    loggedPrefix:
      sessionPrefix !== null && sessionPrefix.requests >= 2 && sessionPrefix.toolsBytes > 0,
  };
  fs.rmSync(temp, { recursive: true, force: true });
  return {
    run,
    exit: result.code,
    wallMs: Math.round(result.wallMs * 100) / 100,
    modelCalls: requests.length,
    requests,
    sessionPrefix,
    checks,
    ok: Object.values(checks).every(Boolean),
    stderr: result.stderr.trim().slice(0, 800),
  };
}

function renderMarkdown(report) {
  const lines = [
    `# Multi-turn tool workload — ${report.generatedAt}`,
    "",
    `- Binary: \`${report.binary}\``,
    `- Workbench: \`${report.workbench}\``,
    `- Sandbox: \`${report.sandbox}\``,
    `- Runs: ${report.runs.length}, passed: ${report.runs.filter((run) => run.ok).length}`,
    "",
    "| run | wall ms | model calls | tools first → loaded | tool bytes first → loaded | session prefix | ok |",
    "| --- | --- | --- | --- | --- | --- | --- |",
  ];
  for (const run of report.runs) {
    const first = run.requests[0];
    const second = run.requests[1] ?? first;
    const prefix = run.sessionPrefix
      ? `${run.sessionPrefix.systemBytes}/${run.sessionPrefix.toolsBytes}B · ${run.sessionPrefix.toolCount}t`
      : "—";
    lines.push(
      `| ${run.run} | ${run.wallMs.toFixed(1)} | ${run.modelCalls} | ${first?.tools ?? "—"} → ${second?.tools ?? "—"} | ${first?.toolsBytes ?? "—"} → ${second?.toolsBytes ?? "—"} | ${prefix} | ${run.ok ? "yes" : "NO"} |`,
    );
  }
  lines.push("");
  lines.push(
    `Summary: wall p50 ${report.summary.wallMs.p50.toFixed(1)} ms, p95 ${report.summary.wallMs.p95.toFixed(1)} ms; first request tool bytes p50 ${report.summary.firstToolsBytes.p50}.`,
  );
  lines.push("");
  lines.push(
    "This is a deterministic loopback workload: model latency is near zero and the wall time is dominated by process startup, log I/O and the three-step tool loop. It is for prefix/schema and tool-loop regressions, not a provider latency benchmark.",
  );
  lines.push("");
  return lines.join("\n");
}

async function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`perf: ${error.message}\n`);
    return 2;
  }
  if (options.help) {
    process.stdout.write(USAGE);
    return 0;
  }
  const provider = await startProvider();
  const runs = [];
  try {
    for (let run = 1; run <= options.runs; run += 1) {
      runs.push(await measureRun({ ...options, run, provider }));
    }
  } finally {
    await provider.close();
  }
  const report = {
    version: 1,
    generatedAt: new Date().toISOString(),
    binary: options.binary,
    workbench: options.workbench,
    sandbox: options.sandbox,
    runs,
    summary: {
      wallMs: summarize(runs.map((run) => run.wallMs)),
      modelCalls: summarize(runs.map((run) => run.modelCalls)),
      firstTools: summarize(runs.map((run) => run.requests[0]?.tools ?? 0)),
      firstToolsBytes: summarize(runs.map((run) => run.requests[0]?.toolsBytes ?? 0)),
      loadedTools: summarize(runs.map((run) => run.requests[1]?.tools ?? 0)),
      loadedToolsBytes: summarize(runs.map((run) => run.requests[1]?.toolsBytes ?? 0)),
    },
  };
  const markdown = renderMarkdown(report);
  if (options.out) {
    fs.mkdirSync(options.out, { recursive: true });
    fs.writeFileSync(path.join(options.out, "tool-turn.json"), `${JSON.stringify(report, null, 2)}\n`);
    fs.writeFileSync(path.join(options.out, "tool-turn.md"), `${markdown}\n`);
  }
  process.stdout.write(options.json ? `${JSON.stringify(report, null, 2)}\n` : `${markdown}\n`);
  const failed = runs.some((run) => !run.ok);
  if (failed) {
    for (const run of runs.filter((candidate) => !candidate.ok)) {
      process.stderr.write(`perf: run ${run.run} failed checks ${JSON.stringify(run.checks)}\n`);
      if (run.stderr) process.stderr.write(`${run.stderr}\n`);
    }
  }
  return failed ? 1 : 0;
}

main()
  .then((code) => {
    process.exitCode = code;
  })
  .catch((error) => {
    process.stderr.write(`perf: ${error?.message ?? String(error)}\n`);
    process.exitCode = 1;
  });