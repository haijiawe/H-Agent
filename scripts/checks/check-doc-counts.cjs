// Doc count check: the numbers a reader will act on are generated from the
// tree's own sources instead of trusted prose.
//
// It checks only counts that the audit found drifting. A wider checker would
// need a Markdown parser and would still miss the sentences where "twenty-five"
// is spelled out; these four are the ones that have already lied.
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..', '..');
const problems = [];

function read(rel) {
  return fs.readFileSync(path.join(root, rel), 'utf8');
}

function countCrates() {
  const yaml = read('architecture.yaml');
  const layers = yaml.match(/^layers:\n([\s\S]*?)(?=\n#|\n[a-z_]+:)/m);
  if (!layers) throw new Error('architecture.yaml has no layers block');
  let total = 0;
  for (const line of layers[1].split('\n')) {
    const match = line.match(/^\s+L\d+:\s*\[([^\]]*)\]/);
    if (match) total += match[1].split(',').filter((name) => name.trim()).length;
  }
  return total;
}

function countEventTypes() {
  const source = read('crates/core/src/contract/event.rs');
  // Match the event catalogue specifically. `pub const ALL` is also a name
  // EventClass uses, and a loose regex silently counts zero types from it.
  const block = source.match(
    /pub const ALL:\s*&'static \[EventType\]\s*=\s*&\[([\s\S]*?)\];/,
  );
  if (!block) throw new Error('EventType::ALL not found');
  return (block[1].match(/EventType::/g) ?? []).length;
}

function countFiles(dir, suffix) {
  return fs
    .readdirSync(path.join(root, dir), { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(suffix))
    .length;
}

function countFilesRecursive(dir, suffix) {
  let total = 0;
  for (const entry of fs.readdirSync(path.join(root, dir), { withFileTypes: true })) {
    if (entry.isDirectory()) total += countFilesRecursive(path.join(dir, entry.name), suffix);
    else if (entry.name.endsWith(suffix)) total += 1;
  }
  return total;
}

function number(value) {
  if (/^\d+$/.test(value)) return Number(value);
  const digits = { 零: 0, 一: 1, 二: 2, 三: 3, 四: 4, 五: 5, 六: 6, 七: 7, 八: 8, 九: 9 };
  let total = 0;
  let current = 0;
  for (const ch of value) {
    if (ch === '十') {
      total += (current || 1) * 10;
      current = 0;
    } else if (ch === '百') {
      total += (current || 1) * 100;
      current = 0;
    } else if (digits[ch] !== undefined) {
      current = digits[ch];
    } else {
      return NaN;
    }
  }
  return total + current;
}

function expect(label, actual, pattern, source) {
  const text = read(source);
  const match = text.match(pattern);
  if (!match) {
    problems.push(`${source}: no count matching ${pattern}`);
    return;
  }
  const stated = number(match[1]);
  if (stated !== actual) {
    problems.push(`${source}: says ${match[1]} (${stated}) ${label}, tree has ${actual}`);
  }
}

const crates = countCrates();
const eventCases = countFiles('tests/conformance/cases/events', '.json');
const httpCases = countFiles('tests/conformance/cases/http', '.json');
const wsCases = countFiles('tests/conformance/cases/ws', '.json');
const docsMarkdown = countFilesRecursive('docs', '.md');
expect('product crates', crates, /([一二三四五六七八九十百零]+)个产品 crate/, 'README.md');
expect('docs Markdown files', docsMarkdown, /当前 `docs\/` 下共 (\d+) 篇 Markdown/, 'docs/README.md');
expect('event conformance cases', eventCases, /(\d+) 个事件用例/, 'docs/README.md');
expect('HTTP conformance cases', httpCases, /(\d+) 个 HTTP 用例/, 'docs/README.md');
expect('WS conformance cases', wsCases, /(\d+) 个 WS 用例/, 'docs/README.md');
expect('event types', countEventTypes(), /现有 (\d+) 项/, 'docs/planning/agent-gaps.md');

if (problems.length > 0) {
  for (const problem of problems) console.error(`check-doc-counts: ${problem}`);
  process.exit(1);
}
console.log(
  `check-doc-counts: ok (${crates} crates, ${docsMarkdown} docs, ` +
    `${countEventTypes()} event types, ${eventCases}/${httpCases}/${wsCases} conformance files)`,
);
