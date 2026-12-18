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
    if (stat.isDirectory()) { if (name === 'vendor' || name === 'test' || name === 'styles') continue; walk(full); }
    else if ((name.endsWith('.ts') || name.endsWith('.tsx')) && !name.includes('.test.') && !name.startsWith('i18n.') && name !== 'i18n.ts') files.push(full);
  }
}
walk(root);
const rows = [];
for (const file of files) {
  const text = fs.readFileSync(file, 'utf8');
  if (!/\b(t|tx|ui)\s*\(\s*["']/.test(text)) continue;
  const ast = parseAst(text, { lang: file.endsWith('.tsx') ? 'tsx' : 'ts' });
  function visit(node, depth) {
    if (node === null || typeof node !== 'object') return;
    if (Array.isArray(node)) { for (const item of node) visit(item, depth); return; }
    const fnTypes = new Set(['FunctionDeclaration', 'FunctionExpression', 'ArrowFunctionExpression', 'MethodDefinition', 'PropertyDefinition']);
    const isFn = fnTypes.has(node.type);
    if (node.type === 'CallExpression' && depth === 0 && node.callee?.type === 'Identifier' && ['t', 'tx', 'ui'].includes(node.callee.name) && node.arguments?.[0]?.type === 'Literal') {
      rows.push({ file: path.relative(root, file).replaceAll('\\', '/'), line: text.slice(0, node.start).split('\n').length, value: node.arguments[0].value });
    }
    const nextDepth = isFn ? depth + 1 : depth;
    for (const [key, value] of Object.entries(node)) {
      if (key === 'start' || key === 'end' || key === 'type') continue;
      visit(value, nextDepth);
    }
  }
  visit(ast, 0);
}
console.log(JSON.stringify(rows, null, 1));
