// Check that the Rust wire structs and TypeScript interfaces agree on shapes,
// camelCase members, optionality and string constants. This is a parity gate,
// not a generator: the drift we have seen is a missing type, a renamed member,
// lost optionality, or a constant present on one side only.
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const rustPath =
  process.env.AGENT_EVOLUTION_PROTOCOL_RUST || path.join(root, 'crates', 'protocol', 'src', 'protocol.rs');
const tsPath =
  process.env.AGENT_EVOLUTION_PROTOCOL_TS || path.join(root, 'web', 'src', 'api', 'core', 'protocol.ts');

function read(file) {
  try {
    return fs.readFileSync(file, 'utf8');
  } catch (error) {
    console.error(`check-protocol: cannot read ${file}: ${error.message}`);
    process.exit(2);
  }
}

function camel(name) {
  return name.replace(/_([a-z0-9])/g, (_, letter) => letter.toUpperCase());
}

function pascal(name) {
  return name
    .toLowerCase()
    .split('_')
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join('');
}

function rustShapes(source) {
  const shapes = new Map();
  const struct = /pub struct\s+(\w+)\s*\{([\s\S]*?)\n\}/g;
  for (const match of source.matchAll(struct)) {
    const body = match[2].replace(/\s+/g, ' ');
    const fields = [];
    const field = /(?:#\[serde\(([^\]]*)\)\]\s*)?pub\s+([a-z_][a-z0-9_]*)\s*:\s*([^,]+),/g;
    for (const item of body.matchAll(field)) {
      const serde = item[1] ?? '';
      const renamed = serde.match(/rename\s*=\s*"([^"]+)"/);
      const type = item[3].trim();
      fields.push({
        name: renamed?.[1] ?? camel(item[2]),
        rustName: item[2],
        optional: type.startsWith('Option<'),
        flatten: /flatten/.test(serde),
        type,
      });
    }
    shapes.set(match[1], fields);
  }
  return shapes;
}

function tsShapes(source) {
  const shapes = new Map();
  const interfaces = new Map();
  const interface_ = /export interface\s+(\w+)\s*(?:extends\s+([^\{]+))?\{([\s\S]*?)\n\}/g;
  for (const match of source.matchAll(interface_)) {
    const body = match[3]
      .replace(/\/\*[\s\S]*?\*\//g, '')
      .replace(/\/\/[^\n]*/g, '')
      .replace(/\s+/g, ' ');
    const fields = [];
    const field = /([A-Za-z_$][\w$]*)(\?)?\s*:\s*([^;]+);/g;
    for (const item of body.matchAll(field)) {
      fields.push({ name: item[1], optional: item[2] === '?', type: item[3].trim() });
    }
    shapes.set(match[1], fields);
    interfaces.set(match[1], match[2] ? match[2].trim() : '');
  }
  return { shapes, interfaces };
}

function familyOfRust(type) {
  let value = type.trim();
  while (value.startsWith('Option<') && value.endsWith('>')) {
    value = value.slice('Option<'.length, -1).trim();
  }
  if (value === 'bool') return 'boolean';
  if (/^(i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64)$/.test(value)) return 'number';
  if (value === 'String' || value === '&str') return 'string';
  // `Value` is deliberately unconstrained: a TypeScript interface that names a
  // record shape is narrower than the wire, not a drift.
  if (value === 'Value') return null;
  if (value.startsWith('Vec<') && value.endsWith('>')) return 'array';
  if (value.startsWith('HashMap<') || value.startsWith('BTreeMap<')) return 'object';
  if (/^\w+$/.test(value)) return `named:${value}`;
  return null;
}

const stringAliases = new Set([
  'ErrorCode',
  'SessionStatus',
  'ApprovalDecision',
  'AttachmentKind',
  'FrameKind',
  'TerminalFrameKind',
]);

function familyOfTs(type) {
  const value = type.trim();
  if (value === 'string') return 'string';
  if (value === 'number') return 'number';
  if (value === 'boolean') return 'boolean';
  if (value === 'unknown' || value === 'any') return 'json';
  if (value.endsWith('[]') || value.startsWith('Array<')) return 'array';
  if (value.startsWith('Record<')) return 'object';
  if (/^['"][^'"]*['"](\s*\|\s*['"][^'"]*['"]?)*$/.test(value)) return 'string';
  if (stringAliases.has(value)) return 'string';
  if (/^[A-Za-z_$][\w$]*$/.test(value)) return `named:${value}`;
  return null;
}

function objectConstants(source, module) {
  const body = source.match(new RegExp(`pub mod ${module}\\s*\\{([\\s\\S]*?)\\n\\}`, 'm'));
  if (!body) return [];
  return [...body[1].matchAll(/pub const\s+([A-Z0-9_]+)\s*:\s*&str\s*=\s*"([^"]+)";/g)].map(
    (match) => ({ name: match[1], value: match[2] }),
  );
}

const rustSource = read(rustPath);
const tsSource = read(tsPath);
const rust = rustShapes(rustSource);
const { shapes: ts, interfaces: tsExtends } = tsShapes(tsSource);
const problems = [];

function inheritedFields(name, seen = new Set()) {
  if (seen.has(name)) return [];
  seen.add(name);
  const own = ts.get(name) ?? [];
  const parent = tsExtends.get(name);
  return parent ? [...inheritedFields(parent, seen), ...own] : own;
}

for (const [name, fields] of rust) {
  const mirror = ts.get(name);
  if (!mirror) {
    problems.push(`missing TypeScript interface: ${name}`);
    continue;
  }
  const inherited = inheritedFields(name);
  const mirrorNames = new Set(inherited.map((field) => field.name));
  const rustNames = new Set(fields.map((field) => field.name));
  const missing = fields
    .filter((field) => !field.flatten && !mirrorNames.has(field.name))
    .map((field) => field.name);
  const extra = mirror
    .map((field) => field.name)
    .filter((field) => !rustNames.has(field));
  if (missing.length > 0) problems.push(`${name}: missing members ${missing.join(', ')}`);
  if (extra.length > 0) problems.push(`${name}: extra members ${extra.join(', ')}`);

  for (const field of fields) {
    if (field.name === 'summary' && field.flatten) continue;
    const other = inherited.find((candidate) => candidate.name === field.name);
    if (!other) continue;
    if (field.optional && !other.optional) {
      problems.push(`${name}.${field.name}: Rust is Option, TypeScript must be optional`);
    }
    const rustFamily = familyOfRust(field.type);
    const tsFamily = familyOfTs(other.type);
    if (rustFamily && tsFamily && rustFamily !== tsFamily) {
      problems.push(`${name}.${field.name}: Rust is ${rustFamily}, TypeScript is ${tsFamily}`);
    }
  }
}

for (const name of ts.keys()) {
  if (!rust.has(name)) problems.push(`TypeScript interface has no Rust shape: ${name}`);
}

const vocabularies = [
  ['code', 'Code'],
  ['status', 'Status'],
  ['decision', 'Decision'],
  ['kind', 'Kind'],
  ['attachment_kind', 'Attachment'],
];
const expectedConstants = new Map();
for (const [module, prefix] of vocabularies) {
  for (const constant of objectConstants(rustSource, module)) {
    expectedConstants.set(`${prefix}${pascal(constant.name)}`, constant.value);
  }
}
for (const [name, value] of expectedConstants) {
  const declaration = new RegExp(`export const ${name}\\s*=\\s*"([^"]+)"\\s+as const`);
  const match = tsSource.match(declaration);
  if (!match) {
    problems.push(`missing TypeScript constant: ${name} (${value})`);
  } else if (match[1] !== value) {
    problems.push(`TypeScript constant ${name} is ${JSON.stringify(match[1])}, Rust says ${JSON.stringify(value)}`);
  }
}
for (const prefix of vocabularies.map(([, value]) => value)) {
  const declared = [...tsSource.matchAll(new RegExp(`export const (${prefix}[A-Za-z0-9_]*)\\s*=`, 'g'))];
  for (const match of declared) {
    if (!expectedConstants.has(match[1])) problems.push(`TypeScript constant has no Rust source: ${match[1]}`);
  }
}

const rustVersion = rustSource.match(/pub const VERSION\s*:\s*u8\s*=\s*(\d+);/);
const tsVersion = tsSource.match(/export const Version\s*=\s*(\d+)\s+as const/);
if (!rustVersion || !tsVersion) {
  problems.push('protocol version constant is missing on one side');
} else if (rustVersion[1] !== tsVersion[1]) {
  problems.push(`protocol version drift: Rust ${rustVersion[1]}, TypeScript ${tsVersion[1]}`);
}

if (problems.length > 0) {
  for (const problem of problems) console.error(`check-protocol: ${problem}`);
  console.error(
    `check-protocol: ${problems.length} problem(s); ${rust.size} Rust shapes, ${ts.size} TS interfaces, ${expectedConstants.size} constants`,
  );
  process.exit(1);
}

console.log(
  `check-protocol: ok (${rust.size} shapes, ${expectedConstants.size} constants, ${problems.length} problems)`,
);
