const fs = require('node:fs');
const path = require('node:path');
const root = path.join(__dirname, '..', 'src');
// The copy tables were split by domain in D-01: Chinese lives in
// `i18n.zh.<domain>.ts`, English in `i18n.en.<domain>.ts`, and `i18n.ts` /
// `i18n.en.ts` only keep the runtime and the merged maps. This script parses
// text rather than an AST, so it reads every domain file and excludes all of
// them from the call-site scan below.
const names = fs.readdirSync(root);
const zhFiles = names.filter((name) => /^i18n\.zh\..*\.ts$/.test(name)).sort();
const enFiles = names.filter((name) => /^i18n\.en\..*\.ts$/.test(name)).sort();
if (zhFiles.length === 0 || enFiles.length === 0) {
  console.error('audit-i18n: missing i18n.zh.* / i18n.en.* domain files');
  process.exit(1);
}
const zh = {};
for (const name of zhFiles) {
  const text = fs.readFileSync(path.join(root, name), 'utf8').replace(/^\uFEFF/, '');
  for (const m of text.matchAll(/^\s*"((?:[^"\\]|\\.)*)"\s*:\s*"((?:[^"\\]|\\.)*)"\s*,?\s*$/gm)) {
    zh[JSON.parse('"' + m[1] + '"')] = JSON.parse('"' + m[2] + '"');
  }
}
const en = {};
const keyedEn = new Set();
for (const name of enFiles) {
  const text = fs.readFileSync(path.join(root, name), 'utf8').replace(/^\uFEFF/, '');
  let section = '';
  for (const line of text.split(/\r?\n/)) {
    if (/^export const EN_BY_ZH_/.test(line)) { section = 'by'; continue; }
    if (/^export const EN_EXTRA_/.test(line)) { section = 'extra'; continue; }
    const m = /^\s*"((?:[^"\\]|\\.)*)"\s*:\s*"((?:[^"\\]|\\.)*)"\s*,?\s*$/.exec(line);
    if (!m) continue;
    if (section === 'by') {
      const key = JSON.parse('"' + m[1] + '"');
      const value = JSON.parse('"' + m[2] + '"');
      en[key] = value;
    } else if (section === 'extra') {
      keyedEn.add(JSON.parse('"' + m[1] + '"'));
    }
  }
}
const missingEn = Object.entries(zh).filter(([key, value]) => /[\u4e00-\u9fff]/.test(value) && !en[value] && !keyedEn.has(key));

const files = [];
function walk(dir) {
  for (const name of fs.readdirSync(dir)) {
    const full = path.join(dir, name);
    const stat = fs.statSync(full);
    if (stat.isDirectory()) {
      if (name === 'vendor' || name === 'test' || name === 'styles') continue;
      walk(full);
    } else if ((name.endsWith('.ts') || name.endsWith('.tsx')) && !name.includes('.test.') && !name.startsWith('i18n.') && name !== 'i18n.ts') files.push(full);
  }
}
walk(root);
const usedKeys = [];
for (const file of files) {
  const source = fs.readFileSync(file, 'utf8');
  for (const m of source.matchAll(/\b(?:t|tx|ui)\(\s*["']([^"']+)["']/g)) usedKeys.push({ key: m[1], file: path.relative(root, file).replaceAll('\\', '/') });
}
const unknown = usedKeys.filter((u) => zh[u.key] === undefined);
console.log(JSON.stringify({ zhKeys: Object.keys(zh).length, cjkValues: new Set(Object.values(zh).filter((v) => /[\u4e00-\u9fff]/.test(v))).size, enValues: Object.keys(en).length, missingEn: missingEn.map(([k, v]) => `${k}: ${v}`), usedKeys: usedKeys.length, unknown }, null, 1));
// A report with gaps is a failing gate, not a successful inventory: CI must
// stop when a new Chinese string has no English value or a call site names a
// key the Chinese table does not carry.
if (missingEn.length > 0 || unknown.length > 0) process.exitCode = 1;