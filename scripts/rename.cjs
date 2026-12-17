#!/usr/bin/env node
//
// 改名的安全扫尾工具：把一个项目的品牌名从旧的一对（大写展示名 + 小写机器名）
// 换成新的一对，并同步文件与目录名；默认只统计，加 --apply 才写盘。
//
// 为什么要有它：改名漏掉一处不会让编译器报错——漏改契约文本会让 help 测试红，
// 漏改协议头会让两端静默不兼容，漏改文件路径会让文档链接红。手工全局替换又容易
// 误伤历史台账、许可证归属与第三方 vendor 代码，所以排除项写在这里，而不是靠人记。
//
// 用法：
//   node scripts/rename.cjs --from h-agent --from-brand H-Agent \
//        --to newname --to-brand NEWBRAND              # 只统计（dry run）
//   node scripts/rename.cjs ... --apply                  # 真改
// 选项：--root <dir>（在别的仓库根上跑，自测用）、--allow-dirty（允许工作树不干净）。
//
// 不做的事（要人决定）：LICENSE / NOTICE / docs/records/removals.md / scripts/rename.cjs。
// 改完后按 scripts/README.md 的「改名清单」手动补台账与许可证归属，再跑门禁。
//
const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

function fail(message) {
  console.error(`rename: ${message}`);
  process.exit(2);
}

function parseArgs(argv) {
  const opts = { root: path.join(__dirname, '..'), apply: false, allowDirty: false };
  const takes = new Map([
    ['--from', 'from'],
    ['--from-brand', 'fromBrand'],
    ['--to', 'to'],
    ['--to-brand', 'toBrand'],
    ['--root', 'root'],
  ]);
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--apply') {
      opts.apply = true;
    } else if (arg === '--allow-dirty') {
      opts.allowDirty = true;
    } else if (arg === '--help' || arg === '-h') {
      console.log('usage: node scripts/rename.cjs --from <lower> --from-brand <Brand> --to <lower> --to-brand <Brand> [--apply] [--root <dir>] [--allow-dirty]');
      process.exit(0);
    } else if (takes.has(arg)) {
      const value = argv[++i];
      if (!value) fail(`${arg} needs a value`);
      opts[takes.get(arg)] = value;
    } else {
      fail(`unknown argument: ${arg}`);
    }
  }
  for (const key of ['from', 'fromBrand', 'to', 'toBrand']) {
    if (!opts[key]) fail(`missing --${key.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}`);
  }
  if (!/^[a-z][a-z0-9-]*$/.test(opts.from) || !/^[a-z][a-z0-9-]*$/.test(opts.to)) {
    fail('--from / --to must be lowercase identifiers (letters, digits, hyphens)');
  }
  if (!/^[A-Z][A-Za-z0-9-]*$/.test(opts.fromBrand) || !/^[A-Z][A-Za-z0-9-]*$/.test(opts.toBrand)) {
    fail('--from-brand / --to-brand must be brand identifiers starting uppercase');
  }
  if (opts.from === opts.to && opts.fromBrand === opts.toBrand) fail('old and new names are identical');
  opts.root = path.resolve(opts.root);
  return opts;
}

const EXCLUDED_SEGMENTS = new Set([
  '.git',
  'node_modules',
  'target',
  'dist',
  'dist-old',
  'dist.stale',
  '.h-agent',
  'spill',
  'vendor',
]);
const EXCLUDED_FILES = new Set(['LICENSE', 'NOTICE', 'docs/records/removals.md', 'scripts/rename.cjs']);
const LOCKFILE = 'web/package-lock.json';

function isExcluded(rel) {
  if (EXCLUDED_FILES.has(rel)) return true;
  return rel.split('/').some((seg) => EXCLUDED_SEGMENTS.has(seg) || seg.startsWith('dist-old-') || seg.startsWith('dist.stale-'));
}

function listFiles(root) {
  try {
    const out = execFileSync('git', ['-c', 'core.quotepath=false', 'ls-files', '--cached', '--others', '--exclude-standard', '-z'], {
      cwd: root,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
      maxBuffer: 64 * 1024 * 1024,
    });
    return out.split('\0').filter(Boolean);
  } catch {
    const files = [];
    const walk = (dir) => {
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const full = path.join(dir, entry.name);
        const rel = path.relative(root, full).split(path.sep).join('/');
        if (entry.isDirectory()) {
          if (!isExcluded(`${rel}/x`) && !EXCLUDED_SEGMENTS.has(entry.name)) walk(full);
        } else if (entry.isFile()) {
          files.push(rel);
        }
      }
    };
    walk(root);
    return files;
  }
}

function gitDirty(root) {
  try {
    return execFileSync('git', ['status', '--porcelain'], { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim().length > 0;
  } catch {
    return false;
  }
}

function camel(name) {
  return name.charAt(0).toUpperCase() + name.slice(1);
}

// 目录 rename 在某些 Windows 环境下会被壳层/索引器挡住（EPERM），但逐文件移动可以成功；
// git 不跟踪空目录，所以整目录改名失败时退回到逐文件搬运。
function moveDirectoryContents(from, to) {
  fs.mkdirSync(to, { recursive: true });
  for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
    const src = path.join(from, entry.name);
    const dst = path.join(to, entry.name);
    if (entry.isDirectory()) {
      moveDirectoryContents(src, dst);
    } else {
      renameWithRetry(src, dst);
    }
  }
  try {
    fs.rmdirSync(from);
  } catch {
    // 目录非空或仍被占用时交给用户清理；文件已经搬走。
  }
}

function renamePath(from, to) {
  try {
    renameWithRetry(from, to);
    return;
  } catch (err) {
    if (!fs.statSync(from).isDirectory() || !['EPERM', 'EBUSY', 'EACCES'].includes(err.code)) throw err;
  }
  moveDirectoryContents(from, to);
}

// Windows 上杀毒/索引器偶尔会短暂占住刚改过的目录，直接 rename 报 EPERM；退避重试。
const sleepBuffer = new Int32Array(new SharedArrayBuffer(4));
function renameWithRetry(from, to) {
  let last;
  for (let attempt = 0; attempt < 6; attempt++) {
    try {
      fs.renameSync(from, to);
      return;
    } catch (err) {
      last = err;
      if (!['EPERM', 'EBUSY', 'EACCES'].includes(err.code)) throw err;
      Atomics.wait(sleepBuffer, 0, 0, 100 * (attempt + 1));
    }
  }
  throw last;
}

function buildRules(opts) {
  const rules = [];
  const push = (from, to, label) => {
    if (from && to && from !== to) rules.push({ from, to, label });
  };
  push(opts.fromBrand, opts.toBrand, 'uppercase brand');
  push(camel(opts.from), camel(opts.to), 'camel brand');
  push(opts.from, opts.to, 'lowercase name');
  push(opts.from.replace(/-/g, '_'), opts.to.replace(/-/g, '_'), 'snake name');
  push(
    opts.from.replace(/-/g, '_').toUpperCase(),
    opts.to.replace(/-/g, '_').toUpperCase(),
    'upper snake name',
  );
  return rules;
}

function replaceAll(text, rules, counts) {
  let out = text;
  for (const rule of rules) {
    const parts = out.split(rule.from);
    if (parts.length > 1) {
      counts.set(rule.label, (counts.get(rule.label) || 0) + parts.length - 1);
      out = parts.join(rule.to);
    }
  }
  return out;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const root = opts.root;
  if (!fs.existsSync(root)) fail(`root does not exist: ${root}`);
  if (opts.apply && gitDirty(root) && !opts.allowDirty) {
    fail('working tree is dirty; commit or stash first (or pass --allow-dirty)');
  }

  const rules = buildRules(opts);
  const counts = new Map();
  const changedFiles = [];
  const renamedPaths = [];

  for (const rel of listFiles(root)) {
    if (isExcluded(rel)) continue;
    const full = path.join(root, rel);
    let stat;
    try {
      stat = fs.statSync(full);
    } catch {
      continue;
    }
    if (!stat.isFile() || stat.size > 4 * 1024 * 1024) continue;

    let bytes;
    try {
      bytes = fs.readFileSync(full);
    } catch {
      continue;
    }
    if (bytes.includes(0)) continue;

    if (rel === LOCKFILE) {
      const text = bytes.toString('utf8');
      const fromToken = `"name": "${opts.from}-web"`;
      const toToken = `"name": "${opts.to}-web"`;
      const hits = text.split(fromToken).length - 1;
      if (hits > 0) {
        counts.set('web package-lock name', (counts.get('web package-lock name') || 0) + hits);
        changedFiles.push(rel);
        if (opts.apply) fs.writeFileSync(full, text.split(fromToken).join(toToken));
      }
      continue;
    }

    const text = bytes.toString('utf8');
    const next = replaceAll(text, rules, counts);
    if (next !== text) {
      changedFiles.push(rel);
      if (opts.apply) fs.writeFileSync(full, next);
    }
  }

  const candidates = new Set();
  for (const rel of listFiles(root)) {
    if (isExcluded(rel)) continue;
    const parts = rel.split('/');
    for (let i = 1; i <= parts.length; i++) {
      const sub = parts.slice(0, i).join('/');
      const base = parts[i - 1];
      if (rules.some((rule) => base.includes(rule.from))) candidates.add(sub);
    }
  }
  const planned = [...candidates].filter((rel) => fs.existsSync(path.join(root, rel)));
  // Deepest first so renaming a directory does not invalidate child paths.
  planned.sort((a, b) => b.split('/').length - a.split('/').length || b.length - a.length);
  const renameErrors = [];
  for (const rel of planned) {
    const target = rules.reduce((acc, rule) => acc.split(rule.from).join(rule.to), rel);
    if (target === rel) continue;
    renamedPaths.push([rel, target]);
    if (opts.apply) {
      try {
        const from = path.join(root, rel);
        const to = path.join(root, target);
        fs.mkdirSync(path.dirname(to), { recursive: true });
        renamePath(from, to);
      } catch (err) {
        renameErrors.push(`${rel} -> ${target}: ${err.code || err.message}`);
      }
    }
  }

  const mode = opts.apply ? 'applied' : 'dry-run (pass --apply to write)';
  console.log(`rename ${opts.from}/${opts.fromBrand} -> ${opts.to}/${opts.toBrand}: ${mode}`);
  console.log(`  text files changed: ${changedFiles.length}`);
  for (const [label, n] of [...counts.entries()].sort((a, b) => b[1] - a[1])) {
    console.log(`  ${label.padEnd(24)} ${n}`);
  }
  console.log(`  files to rename: ${renamedPaths.length}`);
  for (const [from, to] of renamedPaths) console.log(`    ${from} -> ${to}`);
  if (renameErrors.length > 0) {
    console.error(`rename: ${renameErrors.length} path rename(s) failed:`);
    for (const line of renameErrors) console.error(`  ${line}`);
    process.exitCode = 1;
  }
  if (!opts.apply) return;

  console.log('');
  console.log('next:');
  console.log('  1. manually review LICENSE / NOTICE / docs/records/removals.md (kept untouched on purpose)');
  console.log('  2. cargo fmt --all');
  console.log('  3. node scripts/checks/check-links.cjs && node scripts/checks/check-translations.cjs');
  console.log('  4. pwsh -File check.ps1   (or make check on Unix)');
}

main();