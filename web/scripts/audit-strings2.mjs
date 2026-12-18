import fs from 'node:fs';
import path from 'node:path';
import { parseAst } from 'rolldown/parseAst';

import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', 'src');
const files = [];
function walk(dir) {
  for (const name of fs.readdirSync(dir)) {
    const full = path.join(dir, name);
    const stat = fs.statSync(full);
    if (stat.isDirectory()) {
      if (name === 'vendor' || name === 'test') continue;
      walk(full);
    } else if ((name.endsWith('.ts') || name.endsWith('.tsx')) && !name.endsWith('.test.ts') && !name.endsWith('.test.tsx') && !name.startsWith('i18n.') && name !== 'i18n.ts') {
      files.push(full);
    }
  }
}
walk(root);

const rows = [];
const hasCjk = (value) => /[\u4e00-\u9fff]/.test(value);
function visit(node, rel) {
  if (node === null || typeof node !== 'object') return;
  if (Array.isArray(node)) { for (const item of node) visit(item, rel); return; }
  if (node.type === 'Literal' && typeof node.value === 'string' && hasCjk(node.value)) {
    rows.push({ rel, kind: 'string', value: node.value, start: node.start });
  }
  if (node.type === 'TemplateElement' && hasCjk(node.value?.raw ?? '')) {
    rows.push({ rel, kind: 'template', value: node.value.raw, start: node.start });
  }
  for (const [key, value] of Object.entries(node)) {
    if (key === 'start' || key === 'end' || key === 'type') continue;
    visit(value, rel);
  }
}

for (const file of files) {
  const text = fs.readFileSync(file, 'utf8');
  const ast = parseAst(text, { lang: file.endsWith('.tsx') ? 'tsx' : 'ts' });
  visit(ast, path.relative(root, file).replaceAll('\\', '/'));
}
rows.sort((a, b) => a.rel.localeCompare(b.rel) || a.start - b.start);
const unique = [...new Set(rows.map((r) => r.value))];
console.log(JSON.stringify({ count: rows.length, unique: unique.length, values: unique, rows }, null, 1));
