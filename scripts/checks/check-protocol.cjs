// Check that the Rust wire structs and TypeScript interfaces agree on shapes,
// camelCase members, optionality and string constants. This is a parity gate,
// not a generator: the drift we have seen is a missing type, a renamed member,
// lost optionality, or a constant present on one side only.
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..', '..');
const rustPath =
  process.env.H_AGENT_PROTOCOL_RUST || path.join(root, 'crates', 'protocol', 'src', 'protocol', 'mod.rs');
const tsPath =
  process.env.H_AGENT_PROTOCOL_TS || path.join(root, 'web', 'src', 'api', 'core', 'protocol.ts');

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

function stripRustComments(source) {
  let out = '';
  let i = 0;
  let quote = null;
  let escaped = false;
  while (i < source.length) {
    const char = source[i];
    const next = source[i + 1];
    if (quote !== null) {
      out += char;
      if (escaped) escaped = false;
      else if (char === '\\') escaped = true;
      else if (char === quote) quote = null;
      i += 1;
      continue;
    }
    if (char === '"') {
      quote = char;
      out += char;
      i += 1;
      continue;
    }
    if (char === '/' && next === '/') {
      while (i < source.length && source[i] !== '\n') i += 1;
      continue;
    }
    if (char === '/' && next === '*') {
      i += 2;
      while (i < source.length && !(source[i] === '*' && source[i + 1] === '/')) i += 1;
      i += 2;
      out += ' ';
      continue;
    }
    out += char;
    i += 1;
  }
  return out;
}

function splitTopLevel(value, separator = ',') {
  const parts = [];
  let depth = 0;
  let quote = null;
  let escaped = false;
  let start = 0;
  for (let i = 0; i < value.length; i += 1) {
    const char = value[i];
    if (quote !== null) {
      if (escaped) escaped = false;
      else if (char === '\\') escaped = true;
      else if (char === quote) quote = null;
      continue;
    }
    if (char === '"' || char === "'" || char === '`') {
      quote = char;
      continue;
    }
    if (char === '<' || char === '(' || char === '[' || char === '{') depth += 1;
    else if (char === '>' || char === ')' || char === ']' || char === '}') depth -= 1;
    if (depth === 0 && value.startsWith(separator, i)) {
      parts.push(value.slice(start, i).trim());
      i += separator.length - 1;
      start = i + 1;
    }
  }
  parts.push(value.slice(start).trim());
  return parts.filter((part) => part !== '');
}

/** Split `Name<A, B>` into its top-level arguments, or null if it is not that wrapper. */
function genericArgs(value, name) {
  if (!value.startsWith(`${name}<`)) return null;
  let depth = 0;
  for (let i = name.length; i < value.length; i += 1) {
    const char = value[i];
    if (char === '<') depth += 1;
    else if (char === '>') {
      depth -= 1;
      if (depth === 0 && i !== value.length - 1) return null;
    }
  }
  if (depth !== 0) return null;
  return splitTopLevel(value.slice(name.length + 1, -1), ',');
}

function parseRustFields(body) {
  const fields = [];
  const marker = /(?:#\[serde\(([\s\S]*?)\)\]\s*)?pub\s+([a-z_][a-z0-9_]*)\s*:\s*/g;
  let match;
  while ((match = marker.exec(body)) !== null) {
    let i = marker.lastIndex;
    let depth = 0;
    const start = i;
    for (; i < body.length; i += 1) {
      const char = body[i];
      if (char === '<' || char === '(' || char === '[' || char === '{') depth += 1;
      else if (char === '>' || char === ')' || char === ']' || char === '}') depth -= 1;
      else if (char === ',' && depth === 0) break;
    }
    // A type like BTreeMap<String, String> contains a comma at depth 1;
    // scanning with balanced brackets keeps the whole generic type.
    const type = body.slice(start, i).trim().replace(/\s+/g, ' ');
    const serde = (match[1] ?? '').replace(/\s+/g, ' ');
    const renamed = serde.match(/rename\s*=\s*"([^"]+)"/);
    fields.push({
      name: renamed?.[1] ?? camel(match[2]),
      rustName: match[2],
      optional: type.startsWith('Option<'),
      flatten: /flatten/.test(serde),
      type,
    });
    marker.lastIndex = i + 1;
  }
  return fields;
}

function rustShapes(source) {
  const shapes = new Map();
  const struct = /pub struct\s+(\w+)\s*\{([\s\S]*?)\n\}/g;
  for (const match of source.matchAll(struct)) {
    shapes.set(match[1], parseRustFields(stripRustComments(match[2])));
  }
  return shapes;
}

function stripTsComments(source) {
  let out = '';
  let i = 0;
  let quote = null;
  let escaped = false;
  while (i < source.length) {
    const char = source[i];
    const next = source[i + 1];
    if (quote !== null) {
      out += char;
      if (escaped) escaped = false;
      else if (char === '\\') escaped = true;
      else if (char === quote) quote = null;
      i += 1;
      continue;
    }
    if (char === '"' || char === "'" || char === '`') {
      quote = char;
      out += char;
      i += 1;
      continue;
    }
    if (char === '/' && next === '/') {
      while (i < source.length && source[i] !== '\n') i += 1;
      continue;
    }
    if (char === '/' && next === '*') {
      i += 2;
      while (i < source.length && !(source[i] === '*' && source[i + 1] === '/')) i += 1;
      i += 2;
      out += ' ';
      continue;
    }
    out += char;
    i += 1;
  }
  return out;
}

function parseTsFields(body) {
  const fields = [];
  let i = 0;
  while (i < body.length) {
    while (i < body.length && /\s/.test(body[i])) i += 1;
    if (i >= body.length) break;
    if (body.startsWith('readonly ', i)) {
      i += 'readonly '.length;
      continue;
    }
    const head = /^([A-Za-z_$][\w$]*)(\?)?\s*:\s*/.exec(body.slice(i));
    if (!head) {
      i += 1;
      continue;
    }
    i += head[0].length;
    const start = i;
    let depth = 0;
    let quote = null;
    let escaped = false;
    for (; i < body.length; i += 1) {
      const char = body[i];
      if (quote !== null) {
        if (escaped) escaped = false;
        else if (char === '\\') escaped = true;
        else if (char === quote) quote = null;
        continue;
      }
      if (char === '"' || char === "'" || char === '`') {
        quote = char;
        continue;
      }
      if (char === '<' || char === '(' || char === '[' || char === '{') depth += 1;
      else if (char === '>' || char === ')' || char === ']' || char === '}') depth -= 1;
      else if (char === ';' && depth === 0) break;
    }
    const type = body.slice(start, i).trim().replace(/\s+/g, ' ');
    fields.push({ name: head[1], optional: head[2] === '?', type });
    if (i < body.length && body[i] === ';') i += 1;
  }
  return fields;
}

function tsShapes(source) {
  const shapes = new Map();
  const interfaces = new Map();
  const clean = stripTsComments(source);
  const interface_ = /export interface\s+(\w+)\s*(?:extends\s+([^\{]+))?\{([\s\S]*?)\n\}/g;
  for (const match of clean.matchAll(interface_)) {
    shapes.set(match[1], parseTsFields(match[3]));
    interfaces.set(match[1], match[2] ? match[2].trim() : '');
  }
  return { shapes, interfaces };
}

const stringAliases = new Set([
  'ErrorCode',
  'SessionStatus',
  'ApprovalDecision',
  'AttachmentKind',
  'FrameKind',
  'TerminalFrameKind',
]);

function primitiveType(name) {
  return { kind: name };
}

function rustType(raw) {
  let value = raw.trim().replace(/\s+/g, ' ');
  const option = genericArgs(value, 'Option');
  if (option !== null && option.length === 1) return rustType(option[0]);
  if (value === 'String' || value === '&str' || /^&'?\w*\s*str$/.test(value)) return primitiveType('string');
  if (value === 'bool') return primitiveType('boolean');
  if (/^(i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64)$/.test(value)) return primitiveType('number');
  // Value is deliberately unconstrained: a TypeScript interface that names a
  // record shape is narrower than the wire, not a drift.
  if (value === 'Value') return { kind: 'any' };
  const vec = genericArgs(value, 'Vec');
  if (vec !== null && vec.length === 1) return { kind: 'array', element: rustType(vec[0]) };
  for (const mapName of ['BTreeMap', 'HashMap']) {
    const map = genericArgs(value, mapName);
    if (map !== null && map.length === 2) {
      return { kind: 'object', key: rustType(map[0]), value: rustType(map[1]) };
    }
  }
  if (/^[A-Za-z_]\w*$/.test(value)) return { kind: 'named', name: value };
  return { kind: 'unsupported', raw: value };
}

function tsType(raw) {
  let value = raw.trim().replace(/\s+/g, ' ');
  if (value === '') return { kind: 'unsupported', raw: '' };
  // Drop `| null` / `| undefined`: optionality is checked on the field itself.
  const union = splitTopLevel(value, '|');
  if (union.length > 1) {
    const nonNull = union.filter((part) => part !== 'null' && part !== 'undefined');
    if (nonNull.length === 1) {
      value = nonNull[0];
    } else if (nonNull.length > 0 && nonNull.every((part) => /^(['"])[^'"]*\1$/.test(part))) {
      return primitiveType('string');
    } else if (nonNull.length > 0 && nonNull.every((part) => part === 'true' || part === 'false')) {
      return primitiveType('boolean');
    } else {
      return { kind: 'unsupported', raw: value };
    }
  }
  // Array suffixes nest: `T[][]` is an array of arrays, not an opaque family.
  if (value.endsWith('[]')) return { kind: 'array', element: tsType(value.slice(0, -2)) };
  for (const arrayName of ['Array', 'ReadonlyArray']) {
    const args = genericArgs(value, arrayName);
    if (args !== null && args.length === 1) return { kind: 'array', element: tsType(args[0]) };
  }
  const record = genericArgs(value, 'Record');
  if (record !== null && record.length === 2) {
    return { kind: 'object', key: tsType(record[0]), value: tsType(record[1]) };
  }
  if (value === 'string' || stringAliases.has(value)) return primitiveType('string');
  if (/^(['"])[^'"]*\1$/.test(value)) return primitiveType('string');
  if (value === 'number') return primitiveType('number');
  if (value === 'boolean' || value === 'true' || value === 'false') return primitiveType('boolean');
  if (value === 'unknown' || value === 'any') return { kind: 'any' };
  if (/^[A-Za-z_$][\w$]*$/.test(value)) return { kind: 'named', name: value };
  return { kind: 'unsupported', raw: value };
}

/**
 * Compare two parsed types structurally. Returns null on a match, otherwise
 * `{ kind: 'mismatch' | 'unsupported', detail }`. `Value` on the Rust side is
 * accepted against any TypeScript type because the wire is unconstrained there.
 */
function compareTypes(rust, ts) {
  if (rust.kind === 'any') return null;
  if (rust.kind === 'unsupported') return { kind: 'unsupported', detail: '' };
  if (ts.kind === 'unsupported') return { kind: 'unsupported', detail: '' };
  if (ts.kind === 'any') return { kind: 'mismatch', detail: '' };
  if (rust.kind !== ts.kind) return { kind: 'mismatch', detail: '' };
  if (rust.kind === 'named' && rust.name !== ts.name) {
    return { kind: 'mismatch', detail: `named ${rust.name} vs ${ts.name}` };
  }
  if (rust.kind === 'array') {
    const inner = compareTypes(rust.element, ts.element);
    if (inner === null) return null;
    return {
      kind: inner.kind,
      detail: inner.detail === '' ? 'array element' : `element: ${inner.detail}`,
    };
  }
  if (rust.kind === 'object') {
    const key = compareTypes(rust.key, ts.key);
    if (key !== null) return { kind: key.kind, detail: `key: ${key.detail}`.trim() };
    const value = compareTypes(rust.value, ts.value);
    if (value !== null) return { kind: value.kind, detail: `value: ${value.detail}`.trim() };
  }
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
    const difference = compareTypes(rustType(field.type), tsType(other.type));
    if (difference !== null) {
      if (difference.kind === 'unsupported') {
        problems.push(
          `${name}.${field.name}: cannot verify complex types — Rust is \`${field.type}\`, ` +
            `TypeScript is \`${other.type}\`; extend check-protocol before treating them as equivalent`,
        );
      } else {
        const suffix = difference.detail === '' ? '' : ` (${difference.detail})`;
        problems.push(`${name}.${field.name}: Rust is ${field.type}, TypeScript is ${other.type}${suffix}`);
      }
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
