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

function architectureLayers() {
  const yaml = read('architecture.yaml');
  const layers = yaml.match(/^layers:\n([\s\S]*?)(?=\n#|\n[a-z_]+:)/m);
  if (!layers) throw new Error('architecture.yaml has no layers block');
  const map = new Map();
  for (const line of layers[1].split('\n')) {
    const match = line.match(/^\s+(L\d+):\s*\[([^\]]*)\]/);
    if (!match) continue;
    map.set(
      match[1],
      match[2]
        .split(',')
        .map((name) => name.trim().replace(/^h-agent-/, ''))
        .filter(Boolean),
    );
  }
  return map;
}

function countCrates() {
  const layers = architectureLayers();
  let total = 0;
  for (const names of layers.values()) total += names.length;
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
expect('product crates', crates, /([一二三四五六七八九十百零]+)个产品 crate/, 'docs/manual.md');
expect('product crates', crates, /### 8\.1 (\d+) 个产品 crate/, 'docs/manual/architecture.md');
expect('product crates', crates, /本树 (\d+) 个 crate/, 'docs/planning/agent-gaps.md');
expect('docs Markdown files', docsMarkdown, /当前 `docs\/` 下共 (\d+) 篇 Markdown/, 'docs/README.md');

// The architecture table is the human-readable mirror of `architecture.yaml`.
// Checking only the headline number let the table silently keep an `import`
// crate that no longer exists and omit `run` and `kernel`.
const layers = architectureLayers();
const architecture = read('docs/manual/architecture.md');
const tableSection = architecture.match(/### 8\.1[^\n]*\n([\s\S]*?)(?=\n## |\n### )/);
if (!tableSection) {
  problems.push('docs/manual/architecture.md: no ### 8.1 table section');
} else {
  const rows = [];
  for (const line of tableSection[1].split('\n')) {
    const match = line.match(/^\|\s*(L\d+)\s*\|\s*`([^`]+)`\s*\|/);
    if (match) rows.push({ layer: match[1], crate: match[2] });
  }
  const seen = new Set();
  for (const row of rows) {
    const key = `${row.layer}:${row.crate}`;
    if (seen.has(key)) problems.push(`docs/manual/architecture.md: duplicate table row ${key}`);
    seen.add(key);
    const expectedLayer = [...layers].find(([, names]) => names.includes(row.crate))?.[0];
    if (!expectedLayer) {
      problems.push(`docs/manual/architecture.md: table lists ${row.crate}, which is not in architecture.yaml`);
    } else if (expectedLayer !== row.layer) {
      problems.push(`docs/manual/architecture.md: ${row.crate} is ${row.layer} in the table, ${expectedLayer} in architecture.yaml`);
    }
  }
  for (const [layer, names] of layers) {
    for (const name of names) {
      if (!seen.has(`${layer}:${name}`)) {
        problems.push(`docs/manual/architecture.md: crate table is missing ${layer} ${name}`);
      }
    }
  }
}

// The comparison keeps its "at the time of writing" snapshot but labels the
// current tree explicitly; every current-crate count must match the yaml.
for (const match of read('docs/comparisons/dsh-vs-agent.md').matchAll(/当前(?:树是)? (\d+) 个 crate|当前 (\d+)）/g)) {
  const stated = Number(match[1] ?? match[2]);
  if (stated !== crates) {
    problems.push(`docs/comparisons/dsh-vs-agent.md: says current tree has ${stated} crates, tree has ${crates}`);
  }
}
expect('event conformance cases', eventCases, /(\d+) 个事件用例/, 'docs/README.md');
expect('HTTP conformance cases', httpCases, /(\d+) 个 HTTP 用例/, 'docs/README.md');
expect('WS conformance cases', wsCases, /(\d+) 个 WS 用例/, 'docs/README.md');
expect('event types', countEventTypes(), /现有 (\d+) 项/, 'docs/planning/agent-gaps.md');

// The following facts used to drift without any checker noticing: the Node
// toolchain actually installed vs the package.json floor, the bundle budget
// ceilings, the plugin permission vocabulary (and whether it is enforced),
// the number of gate steps, and the lockfile decision. Each is read from the
// source that owns it and compared with the prose that tells a reader.
function normalized(text) {
  return text.replace(/,/g, '');
}

function budgetLimits() {
  const text = read('web/scripts/bundle-budget.cjs');
  const block = text.match(/const LIMITS = \{([\s\S]*?)\};/);
  if (!block) throw new Error('bundle-budget.cjs has no LIMITS block');
  const limits = {};
  for (const line of block[1].split('\n')) {
    const match = line.match(/^\s*(\w+):\s*([^,/]+),?/);
    if (!match) continue;
    const expr = match[2].trim().replace(/_/g, '');
    limits[match[1]] = Function('KIB', `return (${expr});`)(1024);
  }
  return limits;
}

function gateSteps() {
  const lines = read('check.ps1').split('\n');
  const defaults = [];
  const optional = [];
  let block = null;
  let depth = 0;
  for (const line of lines) {
    if (block === null) {
      const open = line.match(/^\s*if \(\$(Bench|EvalGate|Browser)\)\s*\{/);
      if (open) {
        block = open[1];
        depth = (line.match(/\{/g) || []).length - (line.match(/\}/g) || []).length;
        if (depth <= 0) block = null;
        continue;
      }
      const step = line.match(/^\s*Step '([^']+)'/);
      if (step) defaults.push(step[1]);
    } else {
      const step = line.match(/^\s*Step '([^']+)'/);
      if (step) optional.push(step[1]);
      depth += (line.match(/\{/g) || []).length - (line.match(/\}/g) || []).length;
      if (depth <= 0) block = null;
    }
  }
  return { defaults, optional };
}

const nodeToolchain = read('.nvmrc').trim();
const webPackage = JSON.parse(read('web/package.json'));
const nodeEngine = webPackage.engines && webPackage.engines.node;
const webReadme = read('web/README.md');
const overview = read('docs/manual/overview.md');
const ciDoc = read('docs/ops/ci.md');
const verification = read('docs/manual/verification.md');

if (!nodeEngine) {
  problems.push('web/package.json: no engines.node floor');
} else {
  const statedEngine = webReadme.match(/`engines`\s*最低要求\s*`([^`]+)`/);
  if (!statedEngine) problems.push('web/README.md: no `engines` 最低要求 statement');
  else if (statedEngine[1] !== nodeEngine) {
    problems.push(`web/README.md: says engines ${statedEngine[1]}, web/package.json has ${nodeEngine}`);
  }
  if (!overview.includes(nodeEngine)) {
    problems.push(`docs/manual/overview.md: does not mention web engines floor ${nodeEngine}`);
  }
}

for (const [source, text] of [
  ['web/README.md', webReadme],
  ['docs/manual/overview.md', overview],
  ['docs/ops/ci.md', ciDoc],
]) {
  const stated = text.match(/Node (\d+\.\d+\.\d+)/);
  if (!stated) problems.push(`${source}: no Node <version> statement`);
  else if (stated[1] !== nodeToolchain) {
    problems.push(`${source}: says Node ${stated[1]}, .nvmrc has ${nodeToolchain}`);
  }
}

const limits = budgetLimits();
const requiredLimits = ['eagerGzip', 'eagerRaw', 'totalGzip', 'cssTotalGzip', 'cssTotalRaw'];
for (const key of requiredLimits) {
  if (typeof limits[key] !== 'number' || Number.isNaN(limits[key])) {
    problems.push(`web/scripts/bundle-budget.cjs: LIMITS.${key} is missing or not numeric`);
  }
}
const readmeBudgetRow = webReadme.split('\n').find((line) => line.trim().startsWith('| 上限 |'));
const ciBudget = normalized(ciDoc);
if (!readmeBudgetRow) {
  problems.push('web/README.md: no | 上限 | budget row');
} else {
  const row = normalized(readmeBudgetRow);
  for (const key of requiredLimits) {
    if (typeof limits[key] !== 'number') continue;
    if (!row.includes(String(limits[key]))) {
      problems.push(`web/README.md: budget row does not state ${key} (${limits[key]})`);
    }
  }
}
for (const key of ['eagerRaw', 'cssTotalGzip', 'cssTotalRaw']) {
  if (typeof limits[key] !== 'number') continue;
  if (!ciBudget.includes(String(limits[key]))) {
    problems.push(`docs/ops/ci.md: budget summary does not state ${key} (${limits[key]})`);
  }
}

const manifest = read('crates/plugin/src/manifest/mod.rs');
const permissionsBlock = manifest.match(/pub const PERMISSIONS: \[&str; \d+\] = \[([\s\S]*?)\];/);
const guide = read('docs/guides/30-extension-recipes.md');
if (!permissionsBlock) {
  problems.push('crates/plugin/src/manifest/mod.rs: PERMISSIONS block not found');
} else {
  const permissions = [...permissionsBlock[1].matchAll(/"([^"]+)"/g)]
    .map((match) => match[1])
    .filter((name) => name !== '*');
  for (const permission of permissions) {
    if (!guide.includes('`' + permission + '`')) {
      problems.push(`docs/guides/30-extension-recipes.md: permissions list missing ${permission}`);
    }
  }
}
if (guide.includes('声明而不是内核授权')) {
  problems.push('docs/guides/30-extension-recipes.md: still calls plugin permissions declarations only');
}
if (!guide.includes('enforcement')) {
  problems.push('docs/guides/30-extension-recipes.md: does not mention enforcement');
}

const steps = gateSteps();
const defaultClaim = verification.match(/默认门禁为 (\d+) 步/);
if (!defaultClaim) problems.push('docs/manual/verification.md: no 默认门禁为 N 步 statement');
else if (Number(defaultClaim[1]) !== steps.defaults.length) {
  problems.push(
    `docs/manual/verification.md: says default gate is ${defaultClaim[1]} steps, check.ps1 has ${steps.defaults.length}`,
  );
}
const optionalClaim = verification.match(/另有 (\d+) 个可选步骤/);
if (!optionalClaim) problems.push('docs/manual/verification.md: no 另有 N 个可选步骤 statement');
else if (Number(optionalClaim[1]) !== steps.optional.length) {
  problems.push(
    `docs/manual/verification.md: says ${optionalClaim[1]} optional steps, check.ps1 has ${steps.optional.length}`,
  );
}

if (!overview.includes('以 `git ls-files | wc -l` 为准')) {
  problems.push('docs/manual/overview.md: tracked-file row no longer defers to git ls-files');
}
if (overview.includes('约 1500 个')) {
  problems.push('docs/manual/overview.md: stale tracked-file estimate (约 1500 个)');
}

if (!fs.existsSync(path.join(root, 'web', 'package-lock.json'))) {
  problems.push('web/package-lock.json: missing canonical lockfile');
}
const webIgnore = read('web/.gitignore');
if (!webIgnore.split('\n').some((line) => line.trim() === 'pnpm-lock.yaml')) {
  problems.push('web/.gitignore: pnpm-lock.yaml must stay ignored (npm is the only lockfile)');
}

// --- architecture manual event table and conformance counts ----------------
function eventTypeNames() {
  const source = read('crates/core/src/contract/event.rs');
  const constants = new Map();
  for (const match of source.matchAll(/pub const ([A-Z0-9_]+): EventType = EventType\("([^"]+)"\);/g)) {
    constants.set(match[1], match[2]);
  }
  const block = source.match(/pub const ALL:\s*&'static \[EventType\]\s*=\s*&\[([\s\S]*?)\];/);
  if (!block) throw new Error('EventType::ALL not found');
  return [...block[1].matchAll(/EventType::([A-Z0-9_]+)/g)].map((match) => {
    const name = constants.get(match[1]);
    if (!name) throw new Error(`event constant ${match[1]} has no EventType value`);
    return name;
  });
}

const architectureEvents = architecture.match(/## 3\.[^\n]*\n([\s\S]*?)(?=\n## 4\.)/);
if (!architectureEvents) {
  problems.push('docs/manual/architecture.md: no section 3 event model');
} else {
  const section = architectureEvents[1];
  const eventNames = eventTypeNames();
  const stated = section.match(/当前构建认识 (\d+) 种事件/);
  if (!stated) {
    problems.push('docs/manual/architecture.md: no 当前构建认识 N 种事件 statement');
  } else if (Number(stated[1]) !== eventNames.length) {
    problems.push(
      `docs/manual/architecture.md: says ${stated[1]} event types, EventType::ALL has ${eventNames.length}`,
    );
  }
  for (const name of eventNames) {
    if (!section.includes('`' + name + '`')) {
      problems.push(`docs/manual/architecture.md: event table is missing ${name}`);
    }
  }
  const cases = architecture.match(/(\d+) 个事件用例、(\d+) 个 HTTP 用例、\s*(\d+) 个 WS 用例/);
  if (!cases) {
    problems.push('docs/manual/architecture.md: no conformance case count statement');
  } else {
    if (Number(cases[1]) !== eventCases) {
      problems.push(`docs/manual/architecture.md: says ${cases[1]} event cases, tree has ${eventCases}`);
    }
    if (Number(cases[2]) !== httpCases) {
      problems.push(`docs/manual/architecture.md: says ${cases[2]} HTTP cases, tree has ${httpCases}`);
    }
    if (Number(cases[3]) !== wsCases) {
      problems.push(`docs/manual/architecture.md: says ${cases[3]} WS cases, tree has ${wsCases}`);
    }
  }
}

// --- root AGENTS.md map and quality budget mirror --------------------------
const agents = read('AGENTS.md');
if (!agents.includes('markdown/')) {
  problems.push('AGENTS.md: L0 map is missing markdown/');
}
const budgetsBlock = read('scripts/checks/check-quality.cjs').match(/const BUDGETS = \{([\s\S]*?)\};/);
if (!budgetsBlock) {
  problems.push('scripts/checks/check-quality.cjs: no BUDGETS block');
} else {
  const budget = (key) => {
    const match = budgetsBlock[1].match(new RegExp(`\\b${key}:\\s*(\\d+)`));
    return match ? match[1] : null;
  };
  for (const key of ['expects', 'panics', 'allows', 'unsafeBlocks', 'eslintDisables']) {
    const actual = budget(key);
    if (actual === null) {
      problems.push(`scripts/checks/check-quality.cjs: BUDGETS.${key} not found`);
      continue;
    }
    const pattern = new RegExp(`\\b${key} ${actual}/${actual}\\b`);
    if (!pattern.test(agents)) {
      problems.push(`AGENTS.md: quality budget row does not state ${key} ${actual}/${actual}`);
    }
  }
}

if (problems.length > 0) {
  for (const problem of problems) console.error(`check-doc-counts: ${problem}`);
  process.exit(1);
}
console.log(
  `check-doc-counts: ok (${crates} crates, ${docsMarkdown} docs, ` +
    `${countEventTypes()} event types, ${eventCases}/${httpCases}/${wsCases} conformance files, ` +
    `Node ${nodeToolchain}, gates ${steps.defaults.length}+${steps.optional.length})`,
);
