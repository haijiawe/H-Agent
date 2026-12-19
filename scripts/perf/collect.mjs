#!/usr/bin/env node

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import {
  collectAgentSessions,
  collectDshSessions,
  defaultAgentSessionsDir,
  defaultConfigPath,
  defaultDshSessionsDir,
  loadConfig,
  measureCommand,
  probeModel,
  renderMarkdown,
} from "./lib.mjs";

const USAGE = `agent perf collector

Usage:
  node scripts/perf/collect.mjs <command> [flags]

Commands:
  model     probe the configured model and split TTFT from decode time
  agent     fold h-agent session logs into model/tool/other time
  dsh       fold installed DSH session logs; optionally time its CLI
  startup   time the agent and DSH CLI entry points
  all       everything above that has an input (default)

Flags:
  --yes                  allow the model probe to spend tokens
  --config <path>        h-agent config (default ~/.h-agent/config.json)
  --model <id>           override the configured model
  --samples <n>          model samples (default 5; use at least 5 for a stable median)
  --prompt-words <n>     requested paragraph length (default 40)
  --max-tokens <n>       completion cap (default 96)
  --effort <level>       reasoning effort; empty means provider default
  --h-agent-sessions <dir> h-agent session directory
  --dsh-sessions <dir>   DSH session directory
  --h-agent-bin <path>     h-agent binary (default $H_AGENT_BIN or PATH)
  --dsh-bin <path>       dsh CLI (default $DSH_BIN; DSH timing is skipped if unset)
  --limit <n>            newest session files per source (default 20)
  --startup-samples <n>  repeats per CLI startup (default 3)
  --out <dir>            write perf.json and perf.md there
  --json                 print JSON instead of Markdown
  -h, --help             print this

The model probe sends real requests. It refuses to run without --yes.
`;

function usage(stream = process.stdout) {
  stream.write(USAGE);
}

function die(message) {
  process.stderr.write(`perf: ${message}\n`);
  return 2;
}

function nextValue(args, index, flag) {
  const value = args[index + 1];
  if (value === undefined || value.startsWith("-")) throw new Error(`${flag} needs a value`);
  return value;
}

function numberValue(text, flag) {
  const value = Number(text);
  if (!Number.isInteger(value) || value < 0) throw new Error(`${flag} needs a non-negative integer`);
  return value;
}

function parseArgs(argv) {
  const known = new Set(["model", "agent", "dsh", "startup", "all"]);
  let command = "all";
  let index = 0;
  if (argv[0] && !argv[0].startsWith("-")) {
    if (!known.has(argv[0])) throw new Error(`unknown command ${JSON.stringify(argv[0])}`);
    command = argv[0];
    index = 1;
  }
  const options = {
    command,
    yes: false,
    json: false,
    config: defaultConfigPath(),
    model: "",
    samples: 5,
    promptWords: 40,
    maxTokens: 96,
    effort: "",
    agentSessions: defaultAgentSessionsDir(),
    dshSessions: defaultDshSessionsDir(),
    agentBin: process.env.H_AGENT_BIN || "h-agent",
    dshBin: process.env.DSH_BIN || "",
    limit: 20,
    startupSamples: 3,
    out: "",
  };
  while (index < argv.length) {
    const arg = argv[index];
    switch (arg) {
      case "-h":
      case "--help":
        usage();
        process.exit(0);
        break;
      case "--yes":
        options.yes = true;
        index += 1;
        break;
      case "--json":
        options.json = true;
        index += 1;
        break;
      case "--config":
        options.config = nextValue(argv, index, arg);
        index += 2;
        break;
      case "--model":
        options.model = nextValue(argv, index, arg);
        index += 2;
        break;
      case "--samples":
        options.samples = numberValue(nextValue(argv, index, arg), arg);
        index += 2;
        break;
      case "--prompt-words":
        options.promptWords = numberValue(nextValue(argv, index, arg), arg);
        index += 2;
        break;
      case "--max-tokens":
        options.maxTokens = numberValue(nextValue(argv, index, arg), arg);
        index += 2;
        break;
      case "--effort":
        options.effort = nextValue(argv, index, arg);
        index += 2;
        break;
      case "--h-agent-sessions":
        options.agentSessions = nextValue(argv, index, arg);
        index += 2;
        break;
      case "--dsh-sessions":
        options.dshSessions = nextValue(argv, index, arg);
        index += 2;
        break;
      case "--h-agent-bin":
        options.agentBin = nextValue(argv, index, arg);
        index += 2;
        break;
      case "--dsh-bin":
        options.dshBin = nextValue(argv, index, arg);
        index += 2;
        break;
      case "--limit":
        options.limit = numberValue(nextValue(argv, index, arg), arg);
        index += 2;
        break;
      case "--startup-samples":
        options.startupSamples = numberValue(nextValue(argv, index, arg), arg);
        index += 2;
        break;
      case "--out":
        options.out = nextValue(argv, index, arg);
        index += 2;
        break;
      default:
        throw new Error(`unknown flag ${JSON.stringify(arg)}`);
    }
  }
  if (options.samples < 1) throw new Error("--samples must be at least 1");
  if (options.startupSamples < 1) throw new Error("--startup-samples must be at least 1");
  if (options.limit < 1) throw new Error("--limit must be at least 1");
  return options;
}

function warn(report, message) {
  report.warnings.push(message);
  process.stderr.write(`perf: ${message}\n`);
}

function startupEntries(options) {
  return [
    {
      label: "agent --help",
      command: options.agentBin,
      args: ["--help"],
    },
    {
      label: "dsh --profile headless --help",
      command: options.dshBin,
      args: ["--profile", "headless", "--help"],
    },
  ].filter((entry) => entry.command);
}

async function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    return die(error.message);
  }
  if (options.command === "model" && !options.yes) {
    process.stdout.write("model probe spends real tokens; re-run with --yes\n");
    return 2;
  }

  const report = {
    version: 1,
    generatedAt: new Date().toISOString(),
    host: `${os.platform()} ${os.arch()} ${os.release()}`,
    node: process.version,
    warnings: [],
  };
  let failed = false;

  const wantsModel = options.command === "model" || options.command === "all";
  if (wantsModel && options.yes) {
    let config;
    try {
      config = loadConfig(options.config);
      if (options.model) config.model = options.model;
      if (options.effort) config.reasoningEffort = options.effort;
      if (!config.model) throw new Error("config has no model");
    } catch (error) {
      return die(`config: ${error.message}`);
    }
    process.stderr.write(`perf: probing ${config.model} at ${config.baseUrl} (${options.samples} samples)\n`);
    if (options.samples < 5) {
      warn(
        report,
        `model probe uses ${options.samples} sample(s); fewer than 5 makes the TTFT median sensitive to one slow gateway response`,
      );
    }
    try {
      report.modelProbe = await probeModel({
        config,
        samples: options.samples,
        promptWords: options.promptWords,
        maxTokens: options.maxTokens,
      });
      if (report.modelProbe.errors.length === options.samples) failed = true;
    } catch (error) {
      report.modelProbe = {
        url: String(config.baseUrl ?? ""),
        model: String(config.model ?? ""),
        effort: String(config.reasoningEffort ?? "provider-default"),
        promptWords: options.promptWords,
        maxTokens: options.maxTokens,
        samples: [],
        errors: [{ sample: 0, message: error.message }],
        summary: {
          ttftMs: { count: 0, min: 0, max: 0, mean: 0, p50: 0, p95: 0 },
          totalMs: { count: 0, min: 0, max: 0, mean: 0, p50: 0, p95: 0 },
          decodeMs: { count: 0, min: 0, max: 0, mean: 0, p50: 0, p95: 0 },
          tokPerSec: { count: 0, min: 0, max: 0, mean: 0, p50: 0, p95: 0 },
          outputTokens: { count: 0, min: 0, max: 0, mean: 0, p50: 0, p95: 0 },
        },
      };
      failed = true;
    }
  } else if (wantsModel) {
    warn(report, "model probe skipped; pass --yes to spend tokens");
  }

  const wantsAgent = options.command === "agent" || options.command === "all";
  if (wantsAgent) {
    if (!fs.existsSync(options.agentSessions)) {
      warn(report, `agent sessions not found: ${options.agentSessions}`);
      if (options.command === "agent") failed = true;
    } else {
      report.agentSessions = collectAgentSessions(options.agentSessions, options.limit);
    }
  }

  const wantsDsh = options.command === "dsh" || options.command === "all";
  if (wantsDsh) {
    if (!fs.existsSync(options.dshSessions)) {
      warn(report, `DSH sessions not found: ${options.dshSessions}`);
      if (options.command === "dsh") failed = true;
    } else {
      process.stderr.write(`perf: reading ${options.limit} newest DSH sessions from ${options.dshSessions}\n`);
      report.dshSessions = collectDshSessions(options.dshSessions, options.limit);
    }
  }

  const wantsStartup = options.command === "startup" || options.command === "all";
  if (wantsStartup) {
    report.startup = [];
    for (const entry of startupEntries(options)) {
      report.startup.push({
        label: entry.label,
        ...measureCommand(entry.command, entry.args, options.startupSamples),
      });
    }
  }

  const markdown = renderMarkdown(report);
  if (options.out) {
    fs.mkdirSync(options.out, { recursive: true });
    const jsonPath = path.join(options.out, "perf.json");
    const markdownPath = path.join(options.out, "perf.md");
    fs.writeFileSync(jsonPath, `${JSON.stringify(report, null, 2)}\n`);
    fs.writeFileSync(markdownPath, `${markdown}\n`);
    process.stderr.write(`perf: wrote ${jsonPath} and ${markdownPath}\n`);
  }
  if (options.json) process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  else process.stdout.write(`${markdown}\n`);
  return failed ? 1 : 0;
}

main().then((code) => {
  process.exitCode = code;
}).catch((error) => {
  process.exitCode = die(error?.message ?? String(error));
});
