// Performance collection for H and reference traces.
//
// This file deliberately uses only Node's standard library. It is a
// development tool, not a runtime dependency: the agent binary never imports
// it, and the Rust crates do not gain a compression or HTTP dependency.

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import zlib from "node:zlib";

const ZSTD_MAGIC = Buffer.from([0x28, 0xb5, 0x2f, 0xfd]);

export function percentile(values, percent) {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = Math.ceil((sorted.length * percent) / 100);
  return sorted[Math.min(Math.max(rank, 1), sorted.length) - 1];
}

export function summarize(values) {
  if (values.length === 0) {
    return { count: 0, min: 0, max: 0, mean: 0, p50: 0, p95: 0 };
  }
  const sorted = [...values].sort((a, b) => a - b);
  const sum = sorted.reduce((total, value) => total + value, 0);
  return {
    count: sorted.length,
    min: sorted[0],
    max: sorted[sorted.length - 1],
    mean: sum / sorted.length,
    p50: percentile(sorted, 50),
    p95: percentile(sorted, 95),
  };
}

function parseLine(line, bucket, label) {
  const text = line.trim();
  if (!text) return;
  try {
    bucket.push(JSON.parse(text));
  } catch {
    // A truncated tail is evidence of a crash, not a reason to discard the
    // whole file. The caller reports how many lines were skipped.
    label.skipped += 1;
  }
}

// DSH appends one zstd frame per write. Node's zstd decoder stops at the first
// frame, so a log with hundreds of appends decodes to only its session header
// unless the frames are split before decoding.
export function readDshFile(filePath) {
  const bytes = fs.readFileSync(filePath);
  const starts = [];
  let pos = 0;
  while ((pos = bytes.indexOf(ZSTD_MAGIC, pos)) !== -1) {
    starts.push(pos);
    pos += ZSTD_MAGIC.length;
  }
  starts.push(bytes.length);

  const events = [];
  const label = { skipped: 0 };
  let carry = "";
  let frames = 0;
  let skippedFrames = 0;
  for (let i = 0; i < starts.length - 1; i += 1) {
    let text;
    try {
      text = zlib.zstdDecompressSync(bytes.subarray(starts[i], starts[i + 1])).toString();
      frames += 1;
    } catch {
      skippedFrames += 1;
      continue;
    }
    const combined = carry + text.toString();
    const lines = combined.split("\n");
    carry = lines.pop() ?? "";
    for (const line of lines) parseLine(line, events, label);
  }
  if (carry.trim()) parseLine(carry, events, label);
  return { events, frames, skippedFrames, skippedLines: label.skipped };
}

export function readAgentFile(filePath) {
  const text = fs.readFileSync(filePath, "utf8");
  const events = [];
  const label = { skipped: 0 };
  for (const line of text.split("\n")) parseLine(line, events, label);
  return { events, skippedLines: label.skipped };
}

function eventTime(event) {
  const value = Number(event?.ts ?? event?.time ?? 0);
  return Number.isFinite(value) ? value : 0;
}

function payloadNumber(payload, key) {
  const value = Number(payload?.[key] ?? 0);
  return Number.isFinite(value) ? value : 0;
}

export function foldAgentEvents(events, meta = {}) {
  let turns = 0;
  let turnStart = null;
  let wallMs = 0;
  let first = null;
  let last = null;
  let modelCalls = 0;
  let modelMs = 0;
  let toolCalls = 0;
  let toolErrors = 0;
  let toolMs = 0;
  let inputTokens = 0;
  let outputTokens = 0;
  let cacheReadTokens = 0;
  let cacheWriteTokens = 0;
  let approvals = 0;
  let firstTokenMs = 0;
  const firstTokens = [];
  let systemBytes = 0;
  let toolsBytes = 0;
  let toolCount = 0;

  for (const event of events) {
    const time = eventTime(event);
    if (time > 0) {
      if (first === null) first = time;
      last = time;
    }
    switch (event.type) {
      case "turn/start":
        turns += 1;
        turnStart = time;
        break;
      case "turn/end":
        if (turnStart !== null) {
          wallMs += Math.max(0, time - turnStart);
          turnStart = null;
        }
        break;
      case "request/context": {
        const payload = event.payload ?? {};
        systemBytes = payloadNumber(payload, "systemBytes");
        toolsBytes = payloadNumber(payload, "toolsBytes");
        toolCount = payloadNumber(payload, "tools");
        break;
      }
      case "assistant/message": {
        modelCalls += 1;
        const payload = event.payload ?? {};
        modelMs += payloadNumber(payload, "durationMs");
        const usage = payload.usage ?? {};
        inputTokens += payloadNumber(usage, "inputTokens");
        outputTokens += payloadNumber(usage, "outputTokens");
        cacheReadTokens += payloadNumber(usage, "cacheReadTokens");
        cacheWriteTokens += payloadNumber(usage, "cacheWriteTokens");
        const first = payloadNumber(payload, "firstTokenMs");
        if (first > 0) {
          firstTokenMs += first;
          firstTokens.push(first);
        }
        break;
      }
      case "tool/result": {
        toolCalls += 1;
        const payload = event.payload ?? {};
        if (payload.ok === false) toolErrors += 1;
        toolMs += payloadNumber(payload.meta ?? {}, "durationMs");
        break;
      }
      case "approval/request":
        approvals += 1;
        break;
      default:
        break;
    }
  }
  if (wallMs === 0 && first !== null && last !== null) wallMs = Math.max(0, last - first);
  const otherMs = Math.max(0, wallMs - modelMs - toolMs);
  return {
    name: meta.name ?? path.basename(meta.path ?? "session"),
    path: meta.path ?? "",
    turns,
    steps: modelCalls,
    modelCalls,
    modelMs,
    toolCalls,
    toolErrors,
    toolMs,
    otherMs,
    wallMs,
    inputTokens,
    outputTokens,
    cacheReadTokens,
    cacheWriteTokens,
    approvals,
    firstTokenMs,
    firstTokenP50: percentile(firstTokens, 50),
    systemBytes,
    toolsBytes,
    toolCount,
    events: events.length,
    skippedLines: meta.skippedLines ?? 0,
  };
}

function dshToolCallId(data) {
  return data?.message?.toolCallId ?? data?.toolCallId ?? data?.callId ?? null;
}

export function foldDshEvents(events, meta = {}) {
  const stepStarts = new Map();
  const callStarts = new Map();
  let turns = 0;
  let steps = 0;
  let turnStart = null;
  let wallMs = 0;
  let first = null;
  let last = null;
  let modelCalls = 0;
  let modelMs = 0;
  let toolCalls = 0;
  let toolErrors = 0;
  let toolMs = 0;
  let toolSuspect = 0;
  let retries = 0;
  let inputTokens = 0;
  let outputTokens = 0;
  let cacheReadTokens = 0;
  const modelNames = new Set();

  for (const event of events) {
    const time = eventTime(event);
    if (time > 0) {
      if (first === null) first = time;
      last = time;
    }
    const data = event.data ?? {};
    switch (event.type) {
      case "turn/start":
        turns += 1;
        turnStart = time;
        break;
      case "step/start":
        steps += 1;
        stepStarts.set(`${data.turn}:${data.step}`, time);
        break;
      case "assistant/message": {
        modelCalls += 1;
        const key = `${data.turn}:${data.step}`;
        const started = stepStarts.get(key);
        if (started !== undefined) modelMs += Math.max(0, time - started);
        const source = data.message?.source ?? {};
        if (source.model) modelNames.add(String(source.model));
        const usage = data.usage ?? {};
        inputTokens += payloadNumber(usage, "inputTokens");
        outputTokens += payloadNumber(usage, "outputTokens");
        cacheReadTokens += payloadNumber(usage, "cacheReadTokens");
        break;
      }
      case "tool/call":
        toolCalls += 1;
        if (data.callId) callStarts.set(data.callId, time);
        break;
      case "tool/result": {
        const callId = dshToolCallId(data);
        const started = callId ? callStarts.get(callId) : undefined;
        if (started !== undefined && started > 0 && time >= started) {
          const delta = time - started;
          // DSH can flush queued tool results long after the call. A delta of
          // hours measures the logger's write batch, not the tool. Keep it out
          // of the total and expose the count instead of inventing a number.
          if (delta > 3_600_000) toolSuspect += 1;
          else toolMs += delta;
        }
        if (data.error || data.message?.isError === true) toolErrors += 1;
        break;
      }
      case "llm/retry":
        retries += 1;
        break;
      case "turn/end":
        if (turnStart !== null) {
          wallMs += Math.max(0, time - turnStart);
          turnStart = null;
        }
        break;
      default:
        break;
    }
  }
  if (wallMs === 0 && first !== null && last !== null) wallMs = Math.max(0, last - first);
  const otherMs = Math.max(0, wallMs - modelMs - toolMs);
  return {
    name: meta.name ?? path.basename(meta.path ?? "session"),
    path: meta.path ?? "",
    turns,
    steps,
    modelCalls,
    modelMs,
    toolCalls,
    toolErrors,
    toolMs,
    toolSuspect,
    nonModelMs: Math.max(0, wallMs - modelMs),
    otherMs,
    wallMs,
    retries,
    inputTokens,
    outputTokens,
    cacheReadTokens,
    models: [...modelNames],
    events: events.length,
    skippedLines: meta.skippedLines ?? 0,
    skippedFrames: meta.skippedFrames ?? 0,
  };
}

export function listSessionFiles(dir, suffix) {
  const out = [];
  const walk = (current) => {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith(suffix)) out.push(full);
    }
  };
  walk(dir);
  return out.sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
}

export function collectAgentSessions(dir, limit) {
  const files = listSessionFiles(dir, ".jsonl").slice(0, limit);
  const sessions = [];
  for (const file of files) {
    const read = readAgentFile(file);
    sessions.push(foldAgentEvents(read.events, { path: file, skippedLines: read.skippedLines }));
  }
  return { dir, files: files.length, sessions };
}

export function collectDshSessions(dir, limit) {
  const files = listSessionFiles(dir, ".jsonl.zstd").slice(0, limit);
  const sessions = [];
  let frames = 0;
  let skippedFrames = 0;
  for (const file of files) {
    const read = readDshFile(file);
    frames += read.frames;
    skippedFrames += read.skippedFrames;
    sessions.push(
      foldDshEvents(read.events, {
        path: file,
        skippedLines: read.skippedLines,
        skippedFrames: read.skippedFrames,
      }),
    );
  }
  return { dir, files: files.length, frames, skippedFrames, sessions };
}

export function loadConfig(configPath) {
  const body = JSON.parse(fs.readFileSync(configPath, "utf8"));
  const model = String(body.model ?? "");
  const defaults = Array.isArray(body.modelDefaults) ? body.modelDefaults : [];
  const selected = defaults.find((entry) => String(entry.model ?? "") === model) ?? {};
  return {
    path: configPath,
    baseUrl: String(body.baseUrl ?? "https://api.openai.com/v1"),
    model,
    apiKey: String(body.apiKey ?? ""),
    reasoningEffort: String(selected.reasoningEffort ?? body.reasoningEffort ?? ""),
    maxOutputTokens: Number(selected.maxOutputTokens ?? 0),
  };
}

export function defaultConfigPath() {
  return path.join(os.homedir(), ".h-agent", "config.json");
}

export function defaultAgentSessionsDir() {
  return path.join(os.homedir(), ".h-agent", "sessions");
}

export function defaultDshSessionsDir() {
  return path.join(os.homedir(), ".dsh", "sessions");
}

function normalizeUsage(usage) {
  if (!usage) return null;
  const input = Number(usage.prompt_tokens ?? usage.input_tokens ?? 0);
  const output = Number(usage.completion_tokens ?? usage.output_tokens ?? 0);
  const cacheRead = Number(
    usage.prompt_tokens_details?.cached_tokens ?? usage.input_tokens_details?.cached_tokens ?? 0,
  );
  const reasoning = Number(
    usage.completion_tokens_details?.reasoning_tokens ??
      usage.output_tokens_details?.reasoning_tokens ??
      0,
  );
  return { inputTokens: input, outputTokens: output, cacheReadTokens: cacheRead, reasoningTokens: reasoning };
}

function buildPrompt(words) {
  return `Write one plain paragraph of about ${words} words explaining why a measured latency is more useful than a guessed one.`;
}

async function postStream({ url, headers, body, timeoutMs }) {
  const started = performance.now();
  const response = await fetch(url, {
    method: "POST",
    headers,
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(timeoutMs),
  });
  if (!response.ok) {
    const text = await response.text();
    throw new Error(`HTTP ${response.status}: ${text.slice(0, 400)}`);
  }
  if (!response.body) throw new Error("provider returned no response body");

  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let firstTokenAt = null;
  let firstKind = "";
  let textChars = 0;
  let reasoningChars = 0;
  let usage = null;
  let done = false;

  const consumeLine = (line) => {
    const trimmed = line.trim();
    if (!trimmed.startsWith("data:")) return;
    const data = trimmed.slice(5).trim();
    if (data === "[DONE]") {
      done = true;
      return;
    }
    let json;
    try {
      json = JSON.parse(data);
    } catch {
      return;
    }
    const choice = json.choices?.[0];
    const delta = choice?.delta ?? {};
    const content = String(delta.content ?? "");
    const reasoning = String(delta.reasoning_content ?? delta.reasoning ?? "");
    if (content || reasoning) {
      if (firstTokenAt === null) {
        firstTokenAt = performance.now();
        firstKind = content ? "content" : "reasoning";
      }
      textChars += content.length;
      reasoningChars += reasoning.length;
    }
    if (json.usage) usage = json.usage;
    if (choice?.usage) usage = choice.usage;
    if (choice?.finish_reason) done = true;
  };

  while (!done) {
    const chunk = await reader.read();
    if (chunk.done) break;
    buffer += decoder.decode(chunk.value, { stream: true });
    let newline = buffer.indexOf("\n");
    while (newline !== -1) {
      consumeLine(buffer.slice(0, newline));
      buffer = buffer.slice(newline + 1);
      if (done) break;
      newline = buffer.indexOf("\n");
    }
  }
  if (buffer.trim()) consumeLine(buffer);
  const totalMs = performance.now() - started;
  const normalized = normalizeUsage(usage);
  const ttftMs = firstTokenAt === null ? null : firstTokenAt - started;
  const decodeMs = ttftMs === null ? null : Math.max(0, totalMs - ttftMs);
  const outputTokens = normalized?.outputTokens ?? null;
  const tokPerSec =
    outputTokens !== null && decodeMs !== null && decodeMs > 0
      ? outputTokens / (decodeMs / 1000)
      : null;
  return {
    ttftMs,
    firstKind,
    totalMs,
    decodeMs,
    textChars,
    reasoningChars,
    outputTokens,
    inputTokens: normalized?.inputTokens ?? null,
    cacheReadTokens: normalized?.cacheReadTokens ?? null,
    reasoningTokens: normalized?.reasoningTokens ?? null,
    tokPerSec,
  };
}

export async function probeModel(options) {
  const {
    config,
    samples = 5,
    promptWords = 40,
    maxTokens = 96,
    effort = config.reasoningEffort,
    timeoutMs = 120_000,
  } = options;
  if (!config.model) throw new Error("config has no model");
  if (!config.baseUrl) throw new Error("config has no baseUrl");
  const url = `${config.baseUrl.replace(/\/+$/, "")}/chat/completions`;
  const headers = { "content-type": "application/json" };
  if (config.apiKey) headers.authorization = `Bearer ${config.apiKey}`;
  const body = {
    model: config.model,
    messages: [{ role: "user", content: buildPrompt(promptWords) }],
    max_tokens: maxTokens,
    temperature: 0,
    stream: true,
  };
  if (effort) body.reasoning_effort = effort;

  const results = [];
  const errors = [];
  for (let i = 0; i < samples; i += 1) {
    try {
      const sample = await postStream({ url, headers, body, timeoutMs });
      results.push({ sample: i + 1, ...sample });
    } catch (error) {
      errors.push({ sample: i + 1, message: error.message });
    }
  }
  const successful = results.filter((sample) => sample.ttftMs !== null);
  return {
    url,
    model: config.model,
    effort: effort || "provider-default",
    promptWords,
    maxTokens,
    samples: results,
    errors,
    summary: {
      ttftMs: summarize(successful.map((sample) => sample.ttftMs)),
      totalMs: summarize(results.map((sample) => sample.totalMs)),
      decodeMs: summarize(successful.filter((sample) => sample.decodeMs !== null).map((sample) => sample.decodeMs)),
      tokPerSec: summarize(
        successful.filter((sample) => sample.tokPerSec !== null).map((sample) => sample.tokPerSec),
      ),
      outputTokens: summarize(
        successful.filter((sample) => sample.outputTokens !== null).map((sample) => sample.outputTokens),
      ),
    },
  };
}

export function measureCommand(command, args, samples = 3, timeoutMs = 60_000) {
  const runs = [];
  for (let i = 0; i < samples; i += 1) {
    const started = performance.now();
    const result = spawnSync(command, args, {
      encoding: "utf8",
      shell: true,
      timeout: timeoutMs,
      windowsHide: true,
    });
    const ms = performance.now() - started;
    runs.push({
      sample: i + 1,
      ms,
      status: result.status,
      signal: result.signal ?? null,
      error: result.error?.message ?? null,
      stderr: (result.stderr ?? "").slice(0, 400),
    });
  }
  return {
    command,
    args,
    runs,
    summary: summarize(runs.map((run) => run.ms)),
  };
}

function milliseconds(value) {
  if (value === null || value === undefined) return "—";
  return `${Number(value).toFixed(1)} ms`;
}

function rate(value) {
  if (value === null || value === undefined) return "—";
  return `${Number(value).toFixed(1)} tok/s`;
}

function table(headers, rows) {
  const lines = [
    `| ${headers.join(" | ")} |`,
    `| ${headers.map(() => "---").join(" | ")} |`,
  ];
  for (const row of rows) lines.push(`| ${row.join(" | ")} |`);
  return lines.join("\n");
}

function pct(part, total) {
  if (!total) return "0.0%";
  return `${((part / total) * 100).toFixed(1)}%`;
}

export function renderMarkdown(report) {
  const out = [];
  out.push(`# Performance collection — ${report.generatedAt}`);
  out.push("");
  out.push(`- Host: \`${report.host}\``);
  out.push(`- Node: \`${report.node}\``);
  out.push("");
  if (report.warnings?.length) {
    for (const warning of report.warnings) out.push(`- Warning: ${warning}`);
    out.push("");
  }

  if (report.modelProbe) {
    const probe = report.modelProbe;
    out.push("## Model probe");
    out.push("");
    out.push(`- Endpoint: \`${probe.url}\``);
    out.push(`- Model: \`${probe.model}\``);
    out.push(`- Reasoning effort: \`${probe.effort}\``);
    out.push(`- Samples: ${probe.samples.length} ok, ${probe.errors.length} failed`);
    out.push("");
    if (probe.samples.length) {
      out.push(
        table(
          ["#", "TTFT", "total", "decode", "output", "tok/s", "cacheRead", "first"],
          probe.samples.map((sample) => [
            sample.sample,
            milliseconds(sample.ttftMs),
            milliseconds(sample.totalMs),
            milliseconds(sample.decodeMs),
            sample.outputTokens ?? "—",
            rate(sample.tokPerSec),
            sample.cacheReadTokens ?? "—",
            sample.firstKind || "—",
          ]),
        ),
      );
      out.push("");
    }
    for (const error of probe.errors) out.push(`- sample ${error.sample} failed: \`${error.message}\``);
    if (probe.errors.length) out.push("");
    out.push(
      `Summary: TTFT p50 ${milliseconds(probe.summary.ttftMs.p50)}, p95 ${milliseconds(
        probe.summary.ttftMs.p95,
      )}; total p50 ${milliseconds(probe.summary.totalMs.p50)}; decode ${rate(
        probe.summary.tokPerSec.p50,
      )}.`,
    );
    out.push("");
  }

  if (report.agentSessions) {
    const section = report.agentSessions;
    out.push("## H sessions");
    out.push("");
    out.push(`- Directory: \`${section.dir}\``);
    out.push(`- Files scanned: ${section.files}`);
    out.push("");
    const rows = section.sessions.map((session) => [
      session.name,
      session.turns,
      session.modelCalls,
      milliseconds(session.modelMs),
      milliseconds(session.firstTokenP50),
      milliseconds(session.toolMs),
      milliseconds(session.otherMs),
      milliseconds(session.wallMs),
      session.toolErrors,
      `${session.inputTokens}/${session.outputTokens}`,
      `${session.systemBytes}/${session.toolsBytes}B · ${session.toolCount}t`,
    ]);
    out.push(
      table(
        [
          "session",
          "turns",
          "models",
          "model time",
          "TTFT p50",
          "tool time",
          "other",
          "wall",
          "tool errors",
          "tokens",
          "prefix sys/tools",
        ],
        rows,
      ),
    );
    out.push("");
    const model = section.sessions.reduce((sum, session) => sum + session.modelMs, 0);
    const tool = section.sessions.reduce((sum, session) => sum + session.toolMs, 0);
    const wall = section.sessions.reduce((sum, session) => sum + session.wallMs, 0);
    out.push(
      `Aggregate: model ${milliseconds(model)} (${pct(model, wall)}), tools ${milliseconds(tool)} (${pct(
        tool,
        wall,
      )}), other ${milliseconds(Math.max(0, wall - model - tool))}.`,
    );
    const calls = section.sessions.reduce((sum, session) => sum + session.modelCalls, 0);
    if (calls > 0) {
      out.push(
        `Per model call: ${milliseconds(model / calls)} across ${calls} calls; TTFT ${milliseconds(
          section.sessions.reduce((sum, session) => sum + session.firstTokenMs, 0) / calls,
        )} average.`,
      );
    }
    out.push("");
  }

  if (report.dshSessions) {
    const section = report.dshSessions;
    out.push("## DSH sessions (reference traces)");
    out.push("");
    out.push(`- Directory: \`${section.dir}\``);
    out.push(`- Files scanned: ${section.files}; zstd frames decoded: ${section.frames}`);
    out.push("");
    const rows = section.sessions.map((session) => [
      session.name,
      session.turns,
      session.steps,
      session.modelCalls,
      milliseconds(session.modelMs),
      milliseconds(session.nonModelMs),
      milliseconds(session.wallMs),
      `${session.inputTokens}/${session.outputTokens}`,
      session.retries,
      session.toolSuspect > 0 ? `suspect ${session.toolSuspect}` : "ok",
      session.models.join(", ") || "—",
    ]);
    out.push(
      table(
        [
          "session",
          "turns",
          "steps",
          "models",
          "model time",
          "non-model",
          "wall",
          "tokens",
          "retries",
          "tool timing",
          "model id",
        ],
        rows,
      ),
    );
    out.push("");
    const model = section.sessions.reduce((sum, session) => sum + session.modelMs, 0);
    const wall = section.sessions.reduce((sum, session) => sum + session.wallMs, 0);
    const nonModel = section.sessions.reduce((sum, session) => sum + session.nonModelMs, 0);
    const suspect = section.sessions.reduce((sum, session) => sum + session.toolSuspect, 0);
    const input = section.sessions.reduce((sum, session) => sum + session.inputTokens, 0);
    const output = section.sessions.reduce((sum, session) => sum + session.outputTokens, 0);
    out.push(
      `Aggregate: model ${milliseconds(model)} (${pct(model, wall)}), non-model ${milliseconds(
        nonModel,
      )} (${pct(nonModel, wall)}); tokens ${input}/${output}; retries ${section.sessions.reduce(
        (sum, session) => sum + session.retries,
        0,
      )}; tool results with suspect timing ${suspect}.`,
    );
    const withModel = section.sessions.filter((session) => session.modelCalls > 0);
    if (withModel.length > 0) {
      const calls = withModel.reduce((sum, session) => sum + session.modelCalls, 0);
      const perCall = withModel
        .map((session) => session.modelMs / session.modelCalls)
        .sort((a, b) => a - b);
      const shares = withModel
        .map((session) => (session.wallMs > 0 ? session.modelMs / session.wallMs : 0))
        .sort((a, b) => a - b);
      const median = (values) => values[Math.floor((values.length - 1) / 2)];
      out.push(
        `Per successful call: ${milliseconds(model / calls)} weighted; ${milliseconds(
          median(perCall),
        )} median of session averages. Model share: ${(
          median(shares) * 100
        ).toFixed(1)}% median session, ${pct(model, wall)} weighted.`,
      );
    }
    out.push("");
    out.push(
      "DSH traces came from the installed app's historical sessions and a different provider/model. Treat them as a reference shape, not a same-condition race. DSH flushes some tool results in batches, so a result timestamp can be hours after the call; those deltas are counted as suspect and are not reported as tool time.",
    );
    out.push("");
  }

  if (report.startup) {
    out.push("## CLI startup");
    out.push("");
    const rows = [];
    for (const entry of report.startup) {
      rows.push([
        entry.label,
        `\`${entry.command}\``,
        milliseconds(entry.summary.p50),
        milliseconds(entry.summary.p95),
        entry.runs.map((run) => run.status ?? "timeout").join(", "),
      ]);
    }
    out.push(table(["what", "command", "p50", "p95", "exit codes"], rows));
    out.push("");
  }

  out.push("## How to read this");
  out.push("");
  out.push(
    "- `model time` is the sum of the logged model-call durations; `tool time` is the sum of tool-result durations; `other` is wall minus both.",
  );
  out.push(
    "- DSH logs are appended as multiple zstd frames. A decoder that reads only the first frame sees just the session header, so this tool splits frames before folding.",
  );
  out.push(
    "- A model probe measures TTFT and decode separately. A long total with a short TTFT is generation, not connection setup.",
  );
  out.push("");
  return out.join("\n");
}
