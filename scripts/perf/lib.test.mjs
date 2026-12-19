import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import zlib from "node:zlib";

import {
  collectAgentSessions,
  collectDshSessions,
  foldAgentEvents,
  foldDshEvents,
  percentile,
  readDshFile,
  summarize,
} from "./lib.mjs";

test("summarize reports nearest-rank percentiles", () => {
  assert.equal(percentile([], 50), 0);
  assert.equal(percentile([1, 2, 3, 4], 50), 2);
  assert.equal(percentile([1, 2, 3, 4], 95), 4);
  const summary = summarize([3, 1, 2]);
  assert.equal(summary.count, 3);
  assert.equal(summary.min, 1);
  assert.equal(summary.max, 3);
  assert.equal(summary.mean, 2);
  assert.equal(summary.p50, 2);
});

test("agent events split wall time into model, tool, and other", () => {
  const events = [
    { type: "turn/start", ts: 1000 },
    { type: "request/context", ts: 1100, payload: { systemBytes: 2400, toolsBytes: 900, tools: 3 } },
    {
      type: "assistant/message",
      ts: 2000,
      payload: { durationMs: 2000, firstTokenMs: 1800, usage: { inputTokens: 10, outputTokens: 4 } },
    },
    {
      type: "tool/result",
      ts: 2200,
      payload: { ok: true, meta: { durationMs: 100 } },
    },
    { type: "turn/end", ts: 4000 },
  ];
  const result = foldAgentEvents(events, { name: "s" });
  assert.equal(result.turns, 1);
  assert.equal(result.modelCalls, 1);
  assert.equal(result.modelMs, 2000);
  assert.equal(result.toolCalls, 1);
  assert.equal(result.toolMs, 100);
  assert.equal(result.wallMs, 3000);
  assert.equal(result.otherMs, 900);
  assert.equal(result.inputTokens, 10);
  assert.equal(result.outputTokens, 4);
  assert.equal(result.firstTokenMs, 1800);
  assert.equal(result.firstTokenP50, 1800);
  assert.equal(result.systemBytes, 2400);
  assert.equal(result.toolsBytes, 900);
  assert.equal(result.toolCount, 3);
});

test("DSH events fold successful steps and retries", () => {
  const events = [
    { type: "turn/start", time: 1000, data: { turn: 1 } },
    { type: "step/start", time: 1010, data: { turn: 1, step: 1 } },
    {
      type: "assistant/message",
      time: 3010,
      data: {
        turn: 1,
        step: 1,
        message: { source: { model: "m1" }, content: [] },
        usage: { inputTokens: 11, outputTokens: 6, cacheReadTokens: 120 },
      },
    },
    { type: "tool/call", time: 3020, data: { turn: 1, step: 1, callId: "c1" } },
    {
      type: "tool/result",
      time: 3120,
      data: { message: { toolCallId: "c1" }, isError: false },
    },
    { type: "step/start", time: 3130, data: { turn: 1, step: 2 } },
    {
      type: "assistant/message",
      time: 6130,
      data: {
        turn: 1,
        step: 2,
        message: { source: { model: "m1" }, content: [] },
      },
    },
    { type: "llm/retry", time: 6200, data: { turn: 1, step: 2 } },
    { type: "turn/end", time: 7000, data: { turn: 1 } },
  ];
  const result = foldDshEvents(events, { name: "d" });
  assert.equal(result.turns, 1);
  assert.equal(result.steps, 2);
  assert.equal(result.modelCalls, 2);
  assert.equal(result.modelMs, 5000);
  assert.equal(result.toolCalls, 1);
  assert.equal(result.toolMs, 100);
  assert.equal(result.wallMs, 6000);
  assert.equal(result.otherMs, 900);
  assert.equal(result.retries, 1);
  assert.equal(result.inputTokens, 11);
  assert.equal(result.outputTokens, 6);
  assert.equal(result.cacheReadTokens, 120);
  assert.deepEqual(result.models, ["m1"]);
});

test("DSH reads every zstd frame, not only the first", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "perf-dsh-"));
  const file = path.join(dir, "session.jsonl.zstd");
  const first = Buffer.from('{"type":"turn/start","time":1,"data":{"turn":1}}\n');
  const second = Buffer.from('{"type":"turn/end","time":2,"data":{"turn":1}}\n');
  const compressed = Buffer.concat([zlib.zstdCompressSync(first), zlib.zstdCompressSync(second)]);
  fs.writeFileSync(file, compressed);
  const read = readDshFile(file);
  assert.equal(read.frames, 2);
  assert.equal(read.events.length, 2);
  assert.equal(read.events[0].type, "turn/start");
  assert.equal(read.events[1].type, "turn/end");
  fs.rmSync(dir, { recursive: true, force: true });
});

test("directory scans pick the newest bounded files", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "perf-agent-"));
  const older = path.join(dir, "old.jsonl");
  const newer = path.join(dir, "new.jsonl");
  fs.writeFileSync(
    older,
    '{"type":"turn/start","ts":1}\n{"type":"turn/end","ts":2}\n',
  );
  fs.writeFileSync(newer, '{"type":"turn/start","ts":1}\n{"type":"turn/end","ts":3}\n');
  const result = collectAgentSessions(dir, 1);
  assert.equal(result.files, 1);
  assert.equal(result.sessions.length, 1);
  assert.equal(result.sessions[0].name, "new.jsonl");
  fs.rmSync(dir, { recursive: true, force: true });
});

test("DSH directory scans decode and fold logs", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "perf-dsh-dir-"));
  const file = path.join(dir, "session.jsonl.zstd");
  const lines = [
    '{"type":"turn/start","time":1,"data":{"turn":1}}',
    '{"type":"step/start","time":2,"data":{"turn":1,"step":1}}',
    '{"type":"assistant/message","time":3,"data":{"turn":1,"step":1,"message":{"source":{"model":"m"},"content":[]}}}',
    '{"type":"turn/end","time":4,"data":{"turn":1}}',
  ].join("\n");
  fs.writeFileSync(file, zlib.zstdCompressSync(Buffer.from(`${lines}\n`)));
  const result = collectDshSessions(dir, 1);
  assert.equal(result.files, 1);
  assert.equal(result.sessions.length, 1);
  assert.equal(result.sessions[0].modelMs, 1);
  fs.rmSync(dir, { recursive: true, force: true });
});
