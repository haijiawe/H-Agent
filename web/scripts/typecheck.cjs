#!/usr/bin/env node
/*
 * TypeScript 7 ships a native compiler. Its Windows binary resolves
 * `lib/lib.d.ts` by the executable's own path, and panics when that path
 * contains non-ASCII characters. Checkouts under a Chinese directory hit
 * that on every `npm run typecheck`.
 *
 * The compiler is moved to an ASCII temp directory for that case only. The
 * project files and `node_modules` stay where they are; only the compiler's
 * own bundled `lib` moves with it. On other platforms, or on ASCII paths,
 * the normal launcher is used.
 */
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const child = require("node:child_process");

const root = path.resolve(__dirname, "..");
const args = process.argv.slice(2);
const tscJs = path.join(root, "node_modules", "typescript", "lib", "tsc.js");

if (process.platform === "win32" && /[^\x00-\x7F]/.test(root)) {
  const packageJson = require.resolve("@typescript/typescript-win32-x64/package.json", {
    paths: [root],
  });
  const lib = path.join(path.dirname(packageJson), "lib");
  const version = JSON.parse(fs.readFileSync(packageJson, "utf8")).version;
  const base = fs.existsSync("C:\\temp") ? "C:\\temp" : os.tmpdir();
  const cache = path.join(base, `haijiawe-tsc-${version}-${process.arch}`);
  const exeDir = path.join(cache, "lib");
  if (!fs.existsSync(path.join(exeDir, "tsc.exe"))) {
    fs.mkdirSync(exeDir, { recursive: true });
    fs.cpSync(lib, exeDir, { recursive: true });
  }
  const result = child.spawnSync(path.join(exeDir, "tsc.exe"), args.length ? args : ["--noEmit"], {
    stdio: "inherit",
  });
  process.exit(result.status ?? 1);
}

const result = child.spawnSync(process.execPath, [tscJs, ...args], { stdio: "inherit" });
process.exit(result.status ?? 1);
