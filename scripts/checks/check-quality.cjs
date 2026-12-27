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
  allows: 50,
  // `daemon start`'s reviewed Windows spawn block and the remaining scoped
  // unsafe blocks. Counts cover production code on both sides of inline
  // `#[cfg(test)]`/`#[test]` items (the scanner masks test items by brace
  // matching instead of truncating the file at the first marker), so these are
  // the measured production values; any new `#[allow(`/`unsafe {` must be
  // justified.
  unsafeBlocks: 261,
  eslintDisables: 10,
  // A single Rust source file is a unit a contributor (or an agent) reads at
  // once. 3000 lines leaves headroom above today's largest production module
  // (tool/src/builtin/office/fmt.rs, ~2700) while rejecting another 6500-line
  // monolith like the plugin importer that was split into submodules.
  rustFileLines: 3000,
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

function isIdentChar(char) {
  return char !== undefined && /[A-Za-z0-9_]/.test(char);
}

// Index just past a normal string literal whose opening quote is at `start`.
function skipQuoted(src, start, quote) {
  let i = start + 1;
  while (i < src.length) {
    if (src[i] === '\\') i += 2;
    else if (src[i] === quote) return i + 1;
    else i += 1;
  }
  return src.length;
}

// Index just past a block comment that starts at `start` (`/*`); Rust nests them.
function skipBlockComment(src, start) {
  let depth = 0;
  let i = start;
  while (i < src.length) {
    if (src[i] === '/' && src[i + 1] === '*') {
      depth += 1;
      i += 2;
    } else if (src[i] === '*' && src[i + 1] === '/') {
      depth -= 1;
      i += 2;
      if (depth === 0) return i;
    } else i += 1;
  }
  return src.length;
}

// If a raw string (`r"..."`, `r#"..."#`, `br#"..."#`) starts at `start`, return its
// end index; otherwise return -1.
function skipRawString(src, start) {
  let i = start;
  if (src[i] === 'b') i += 1;
  if (src[i] !== 'r') return -1;
  i += 1;
  let hashes = 0;
  while (src[i] === '#') {
    hashes += 1;
    i += 1;
  }
  if (src[i] !== '"') return -1;
  i += 1;
  const close = `"${'#'.repeat(hashes)}`;
  const end = src.indexOf(close, i);
  return end < 0 ? src.length : end + close.length;
}

// Index just past a char literal at `start`, or start + 1 for a lifetime tick.
function skipChar(src, start) {
  let i = start + 1;
  if (src[i] === '\\') {
    i += 2;
    while (i < src.length && src[i] !== "'") i += 1;
    return Math.min(src.length, i + 1);
  }
  if (i + 1 < src.length && src[i + 1] === "'") return i + 2;
  return start + 1;
}

// Replace every `#[cfg(test)]` item (module, fn, use, impl, …) with spaces,
// keeping newlines and every other character at its original offset. Tests live
// in such items; production code before, between and after them must still be
// scanned, so this cannot stop at the first marker.
function maskCfgTestItems(src) {
  const mask = new Uint8Array(src.length);
  let i = 0;
  const skipTrivia = (j) => {
    for (;;) {
      while (j < src.length && /\s/.test(src[j])) j += 1;
      if (src[j] === '/' && src[j + 1] === '/') {
        while (j < src.length && src[j] !== '\n') j += 1;
      } else if (src[j] === '/' && src[j + 1] === '*') {
        j = skipBlockComment(src, j);
      } else return j;
    }
  };
  while (i < src.length) {
    const char = src[i];
    if (char === '/' && src[i + 1] === '/') {
      while (i < src.length && src[i] !== '\n') i += 1;
    } else if (char === '/' && src[i + 1] === '*') {
      i = skipBlockComment(src, i);
    } else if (char === '"') {
      i = skipQuoted(src, i, '"');
    } else if (char === "'") {
      i = skipChar(src, i);
    } else if (char === 'r' || (char === 'b' && (src[i + 1] === 'r' || src[i + 1] === '"'))) {
      const prev = src[i - 1];
      if (isIdentChar(prev)) {
        i += 1;
        continue;
      }
      const rawEnd = skipRawString(src, i);
      if (rawEnd >= 0) i = rawEnd;
      else if (char === 'b' && src[i + 1] === '"') i = skipQuoted(src, i + 1, '"');
      else i += 1;
    } else if (char === '#' && src[i + 1] === '[') {
      // Find the matching `]` of this outer attribute (strings may contain `]`).
      let j = i + 2;
      let depth = 1;
      while (j < src.length && depth > 0) {
        if (src[j] === '"') j = skipQuoted(src, j, '"');
        else if (src[j] === "'") j = skipChar(src, j);
        else if (src[j] === '/' && src[j + 1] === '/') {
          while (j < src.length && src[j] !== '\n') j += 1;
        } else if (src[j] === '/' && src[j + 1] === '*') j = skipBlockComment(src, j);
        else {
          if (src[j] === '[') depth += 1;
          else if (src[j] === ']') depth -= 1;
          j += 1;
        }
      }
      const attr = src.slice(i + 2, j - 1).replace(/\s+/g, '');
      // Test-only items: `#[cfg(test)]`, `#[test]`, `#[tokio::test]`, ...
      const isCfgTest = attr === 'cfg(test)';
      const isTestFn = attr === 'test' || /^(?:[A-Za-z_]\w*::)*test$/.test(attr);
      if (isCfgTest || isTestFn) {
        // Skip further attributes/comments/docs that precede the same item.
        let k = skipTrivia(j);
        for (;;) {
          k = skipTrivia(k);
          if (src[k] !== '#') break;
          let close;
          let inner;
          if (src[k + 1] === '[') inner = k + 2;
          else if (src[k + 1] === '!' && src[k + 2] === '[') inner = k + 3;
          else break;
          close = inner;
          let depthB = 1;
          while (close < src.length && depthB > 0) {
            if (src[close] === '"') close = skipQuoted(src, close, '"');
            else if (src[close] === '[') {
              depthB += 1;
              close += 1;
            } else if (src[close] === ']') {
              depthB -= 1;
              close += 1;
            } else close += 1;
          }
          k = close;
        }
        if (isTestFn) {
          // A `#[test]` function has no body to mask? It does — fall through to
          // the body scan below, which also skips other attributes.
        }
        // Find the item body: `{ ... }` or `;`. Skip comments/strings and nested
        // parens/brackets (attributes on the item, `where` clauses, etc.).
        let start = k;
        let end = -1;
        let paren = 0;
        let bracket = 0;
        while (k < src.length) {
          const c = src[k];
          if (c === '"') {
            k = skipQuoted(src, k, '"');
          } else if (c === "'") {
            k = skipChar(src, k);
          } else if (c === '/' && src[k + 1] === '/') {
            while (k < src.length && src[k] !== '\n') k += 1;
          } else if (c === '/' && src[k + 1] === '*') {
            k = skipBlockComment(src, k);
          } else if (c === '(') {
            paren += 1;
            k += 1;
          } else if (c === ')') {
            paren -= 1;
            k += 1;
          } else if (c === '[') {
            bracket += 1;
            k += 1;
          } else if (c === ']') {
            bracket -= 1;
            k += 1;
          } else if (c === ';' && paren === 0 && bracket === 0) {
            end = k + 1;
            break;
          } else if (c === '{' && paren === 0 && bracket === 0) {
            let depthB = 0;
            while (k < src.length) {
              const b = src[k];
              if (b === '"') k = skipQuoted(src, k, '"');
              else if (b === "'") k = skipChar(src, k);
              else if (b === '/' && src[k + 1] === '/') {
                while (k < src.length && src[k] !== '\n') k += 1;
              } else if (b === '/' && src[k + 1] === '*') {
                k = skipBlockComment(src, k);
              } else if (b === 'r' && !isIdentChar(src[k - 1]) && skipRawString(src, k) >= 0) {
                k = skipRawString(src, k);
              } else if (b === 'b' && src[k + 1] === 'r' && !isIdentChar(src[k - 1]) && skipRawString(src, k) >= 0) {
                k = skipRawString(src, k);
              } else if (b === '{') {
                depthB += 1;
                k += 1;
              } else if (b === '}') {
                depthB -= 1;
                k += 1;
                if (depthB === 0) break;
              } else k += 1;
            }
            end = k;
            break;
          } else k += 1;
        }
        if (end > start) {
          for (let m = i; m < end; m += 1) mask[m] = 1;
          i = end;
          continue;
        }
      }
      i = j;
    } else {
      i += 1;
    }
  }
  let out = '';
  for (let k = 0; k < src.length; k += 1) {
    if (!mask[k]) out += src[k];
    else out += src[k] === '\n' ? '\n' : ' ';
  }
  return out;
}

function scanRust() {
  const crateDir = path.join(root, 'crates');
  if (!fs.existsSync(crateDir)) return;
  walk(crateDir, (full) => {
    if (!full.endsWith('.rs')) return;
    const rel = relative(full);
    if (/\/(tests|examples)\//.test(rel) || /(?:^|\/)(?:tests?|.*_test)\.rs$/.test(rel)) return;
    const raw = fs.readFileSync(full, 'utf8').replace(/^\uFEFF/, '');
    const masked = maskCfgTestItems(raw);
    const lines = masked.split(/\r?\n/);
    stats.rustFiles += 1;
    const lineCount = raw.split(/\r?\n/).length;
    if (lineCount > BUDGETS.rustFileLines) {
      findings.push(
        `${rel}: file has ${lineCount} lines, budget rustFileLines is ${BUDGETS.rustFileLines}; split it into submodules`,
      );
    }
    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      if (line.trim() !== '') stats.productionLines += 1;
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

/**
 * Split TypeScript source into code with comments/strings blanked and comment
 * text with string contents blanked. Suppressions live in comments, so the
 * scan must read comments; strings that merely look like comments must not
 * count as suppressions.
 */
function scanTsLines(lines) {
  const code = [];
  const comments = [];
  let block = false;
  let quote = null;
  let escaped = false;
  for (const line of lines) {
    let codeOut = '';
    let commentOut = '';
    for (let i = 0; i < line.length; i += 1) {
      const char = line[i];
      const next = line[i + 1];
      if (block) {
        if (char === '*' && next === '/') {
          block = false;
          commentOut += '*/';
          i += 1;
        } else {
          commentOut += char;
        }
        continue;
      }
      if (quote !== null) {
        if (escaped) escaped = false;
        else if (char === '\\') escaped = true;
        else if (char === quote) quote = null;
        codeOut += ' ';
        continue;
      }
      if (char === '/' && next === '*') {
        block = true;
        commentOut += '/*';
        i += 1;
        continue;
      }
      if (char === '/' && next === '/') {
        commentOut += line.slice(i);
        break;
      }
      if (char === '"' || char === "'" || char === '`') {
        quote = char;
        codeOut += ' ';
        continue;
      }
      codeOut += char;
    }
    code.push(codeOut);
    comments.push(commentOut);
  }
  return { code, comments };
}

function scanWeb() {
  const webDir = path.join(root, 'web', 'src');
  if (!fs.existsSync(webDir)) return;
  walk(webDir, (full) => {
    if (!/\.(?:ts|tsx)$/.test(full) || /\.(?:test|spec)\./.test(full)) return;
    const rel = relative(full);
    if (/\/(?:vendor|test)\//.test(rel) || rel.endsWith('.d.ts')) return;
    const lines = fs.readFileSync(full, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/);
    const { code, comments } = scanTsLines(lines);
    stats.webFiles += 1;
    stats.webLines += lines.length;
    for (let i = 0; i < code.length; i += 1) {
      const line = code[i];
      if (/:\s*any\b|\bas\s+any\b|<any>/.test(line)) findings.push(`${rel}:${i + 1}: any type escape`);
      if (/@ts-(?:ignore|expect-error|nocheck)/.test(comments[i])) {
        findings.push(`${rel}:${i + 1}: TypeScript suppression`);
      }
      if (/\bconsole\.(?:log|debug)\s*\(/.test(line)) findings.push(`${rel}:${i + 1}: console output left in source`);
      if (/eslint-disable/.test(comments[i])) stats.eslintDisables += 1;
    }
  });
}

function enforceBudget(name, actual, ceiling) {
  if (actual > ceiling) findings.push(`budget ${name}: ${actual} > ${ceiling}`);
}

// The release workflow is a privileged artifact: a manual dry run must never
// publish even when dispatched from a tag ref, and write scope belongs only to
// the publish job. Evaluate the publish condition over an offline event truth
// table instead of trusting a workflow run.
function publishConditionAllows(condition, eventName, refType) {
  if (typeof condition !== 'string') return false;
  const expression = condition
    .trim()
    .replace(/^\$\{\{\s*/, '')
    .replace(/\s*\}\}$/, '')
    .replace(/\s+/g, ' ');
  const clauses = expression.split('&&').map((clause) => clause.trim()).filter(Boolean);
  if (clauses.length === 0) return false;
  for (const clause of clauses) {
    const eventMatch = /^github\.event_name == '([^']+)'$/.exec(clause);
    if (eventMatch) {
      if (eventMatch[1] !== eventName) return false;
      continue;
    }
    const refMatch = /^github\.ref_type == '([^']+)'$/.exec(clause);
    if (refMatch) {
      if (refMatch[1] !== refType) return false;
      continue;
    }
    return false;
  }
  return true;
}

function scanWorkflows() {
  const file = path.join(root, '.github', 'workflows', 'release.yml');
  if (!fs.existsSync(file)) return;
  const rel = relative(file);
  const text = fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '').replace(/\r\n/g, '\n');
  const jobsAt = text.indexOf('\njobs:\n');
  if (jobsAt < 0) {
    findings.push(`${rel}: missing jobs section`);
    return;
  }
  const header = text.slice(0, jobsAt);
  if (!/^permissions:\n\s+contents:\s*read\s*$/m.test(header) || /^\s+contents:\s*write\s*$/m.test(header)) {
    findings.push(`${rel}: top-level permissions must be contents: read so build jobs cannot write`);
  }
  const releaseMatch = /\n  release:\n([\s\S]*?)(?=\n  [A-Za-z0-9_-]+:\n|$)/.exec(text.slice(jobsAt));
  if (!releaseMatch) {
    findings.push(`${rel}: missing release job`);
    return;
  }
  const releaseJob = releaseMatch[1];
  if (!/^    permissions:\n      contents:\s*write\s*$/m.test(releaseJob)) {
    findings.push(`${rel}: release job must declare permissions: contents: write for publishing`);
  }
  const publishAt = releaseJob.indexOf('- name: Publish GitHub release');
  const conditionMatch = publishAt < 0
    ? null
    : /^\s+if:\s*(.+)$/m.exec(releaseJob.slice(publishAt));
  if (conditionMatch === null) {
    findings.push(`${rel}: Publish GitHub release step must guard publishing with an if condition`);
    return;
  }
  const matrix = [
    ['push', 'tag', true],
    ['workflow_dispatch', 'tag', false],
    ['push', 'branch', false],
    ['workflow_dispatch', 'branch', false],
  ];
  for (const [eventName, refType, expected] of matrix) {
    const actual = publishConditionAllows(conditionMatch[1], eventName, refType);
    if (actual !== expected) {
      findings.push(
        `${rel}: publish condition allows ${eventName}/${refType}: expected ${expected}, got ${actual}`,
      );
    }
  }
}

scanRust();
scanWeb();
scanWorkflows();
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
