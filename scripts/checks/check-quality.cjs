// Production Rust must not panic on recoverable paths; web code must not hide
// type errors. Tests may unwrap: a failed assertion should fail loudly. The
// budgets below are ceilings, not targets: lower them when debt is paid, raise
// them only after reviewing the new call sites.
const fs = require('node:fs');
const path = require('node:path');

const BUDGETS = {
  // Paid down to zero: every production `.expect(` now propagates an error,
  // recovers a poisoned web-runner lock, or builds JSON directly instead of
  // parsing a constant. Do not add any back.
  expects: 0,
  // The two remaining `panic!` calls are the tool registry's registration
  // fail-fast (empty name / duplicate name are wiring bugs, not user input).
  panics: 2,
  allows: 49,
  // `daemon start`'s reviewed Windows spawn block and the remaining scoped
  // unsafe blocks; both counts were lowered to the measured values after the
  // expect debt was paid, so any new `#[allow(`/`unsafe {` must be justified.
  unsafeBlocks: 138,
  eslintDisables: 10,
};

const root = process.env.QUALITY_ROOT ? path.resolve(process.env.QUALITY_ROOT) : path.join(__dirname, '..', '..');
const findings = [];
const stats = {
  rustFiles: 0,
  productionLines: 0,
  expects: 0,
  panics: 0,
  allows: 0,
  unsafeBlocks: 0,
  webFiles: 0,
  webLines: 0,
  eslintDisables: 0,
};

function walk(dir, visit) {
  for (const name of fs.readdirSync(dir)) {
    const full = path.join(dir, name);
    const entry = fs.statSync(full);
    if (entry.isDirectory()) {
      if (name === 'target' || name === 'node_modules' || name === '.git') continue;
      walk(full, visit);
    } else {
      visit(full);
    }
  }
}

function relative(full) {
  return path.relative(root, full).replaceAll('\\', '/');
}

function scanRust() {
  const crateDir = path.join(root, 'crates');
  if (!fs.existsSync(crateDir)) return;
  walk(crateDir, (full) => {
    if (!full.endsWith('.rs')) return;
    const rel = relative(full);
    if (/\/(tests|examples)\//.test(rel) || /(?:^|\/)(?:tests?|.*_test)\.rs$/.test(rel)) return;
    const lines = fs.readFileSync(full, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/);
    let boundary = lines.length;
    for (let i = 0; i < lines.length; i += 1) {
      if (lines[i].includes('#[cfg(test)]')) {
        boundary = i;
        break;
      }
    }
    stats.rustFiles += 1;
    stats.productionLines += boundary;
    for (let i = 0; i < boundary; i += 1) {
      const line = lines[i];
      if (/\.unwrap\s*\(\s*\)/.test(line)) findings.push(`${rel}:${i + 1}: production unwrap()`);
      if (/\b(?:todo|unimplemented)!\s*\(/.test(line)) findings.push(`${rel}:${i + 1}: unfinished macro in production`);
      if (/\bdbg!\s*\(/.test(line)) findings.push(`${rel}:${i + 1}: dbg! in production`);
      if (/\.expect\s*\(/.test(line)) stats.expects += 1;
      if (/\bpanic!\s*\(/.test(line)) stats.panics += 1;
      if (/#\[allow\(/.test(line)) stats.allows += 1;
      if (/\bunsafe\s*\{/.test(line)) stats.unsafeBlocks += 1;
    }
  });
}

function stripTsComments(lines) {
  const cleaned = [];
  let block = false;
  let quote = null;
  let escaped = false;
  for (const line of lines) {
    let out = '';
    for (let i = 0; i < line.length; i += 1) {
      const char = line[i];
      const next = line[i + 1];
      if (block) {
        if (char === '*' && next === '/') {
          block = false;
          i += 1;
        }
        continue;
      }
      if (quote !== null) {
        if (escaped) escaped = false;
        else if (char === '\\') escaped = true;
        else if (char === quote) quote = null;
        out += ' ';
        continue;
      }
      if (char === '/' && next === '*') {
        block = true;
        i += 1;
        continue;
      }
      if (char === '/' && next === '/') break;
      if (char === '"' || char === "'" || char === '`') {
        quote = char;
        out += ' ';
        continue;
      }
      out += char;
    }
    cleaned.push(out);
  }
  return cleaned;
}

function scanWeb() {
  const webDir = path.join(root, 'web', 'src');
  if (!fs.existsSync(webDir)) return;
  walk(webDir, (full) => {
    if (!/\.(?:ts|tsx)$/.test(full) || /\.(?:test|spec)\./.test(full)) return;
    const rel = relative(full);
    if (/\/(?:vendor|test)\//.test(rel) || rel.endsWith('.d.ts')) return;
    const lines = fs.readFileSync(full, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/);
    const code = stripTsComments(lines);
    stats.webFiles += 1;
    stats.webLines += lines.length;
    for (let i = 0; i < code.length; i += 1) {
      const line = code[i];
      if (/:\s*any\b|\bas\s+any\b|<any>/.test(line)) findings.push(`${rel}:${i + 1}: any type escape`);
      if (/@ts-(?:ignore|expect-error|nocheck)/.test(line)) findings.push(`${rel}:${i + 1}: TypeScript suppression`);
      if (/\bconsole\.(?:log|debug)\s*\(/.test(line)) findings.push(`${rel}:${i + 1}: console output left in source`);
      if (/eslint-disable/.test(lines[i])) stats.eslintDisables += 1;
    }
  });
}

function enforceBudget(name, actual, ceiling) {
  if (actual > ceiling) findings.push(`budget ${name}: ${actual} > ${ceiling}`);
}

scanRust();
scanWeb();
enforceBudget('expects', stats.expects, BUDGETS.expects);
enforceBudget('panics', stats.panics, BUDGETS.panics);
enforceBudget('allows', stats.allows, BUDGETS.allows);
enforceBudget('unsafeBlocks', stats.unsafeBlocks, BUDGETS.unsafeBlocks);
enforceBudget('eslintDisables', stats.eslintDisables, BUDGETS.eslintDisables);

console.log(
  JSON.stringify(
    {
      rust: {
        files: stats.rustFiles,
        productionLines: stats.productionLines,
        expects: stats.expects,
        panics: stats.panics,
        allows: stats.allows,
        unsafeBlocks: stats.unsafeBlocks,
      },
      web: {
        files: stats.webFiles,
        lines: stats.webLines,
        eslintDisables: stats.eslintDisables,
      },
      budgets: BUDGETS,
      findings,
    },
    null,
    1,
  ),
);

if (findings.length > 0) {
  console.error(`check-quality: ${findings.length} blocking finding(s)`);
  process.exitCode = 1;
} else {
  console.log(
    `check-quality: ok (${stats.rustFiles} Rust files, ${stats.webFiles} web files; ` +
      `${stats.expects}/${BUDGETS.expects} expects, ${stats.panics}/${BUDGETS.panics} panics)`,
  );
}
