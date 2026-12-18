// 由 audit/issues.json 导出 audit/问题台账.csv（CSV 不手改：改 JSON 后重跑本脚本）
const fs = require('fs');
const path = require('path');
const auditDir = path.resolve(__dirname, '..');
const data = JSON.parse(fs.readFileSync(path.join(auditDir, 'issues.json'), 'utf8'));

const required = ['id','title','severity','status','location','evidence','repro','impact','not_fixed_consequence'];
const statuses = new Set(['待确认','待修','已修','不修','不适用']);
const counts = { P0: 0, P1: 0, P2: 0, P3: 0 };
for (const it of data.issues) {
  for (const k of required) if (it[k] === undefined || it[k] === null) throw new Error(`${it.id} missing ${k}`);
  if (!statuses.has(it.status)) throw new Error(`${it.id} bad status ${it.status}`);
  if (!Array.isArray(it.evidence) || it.evidence.length < 1) throw new Error(`${it.id} evidence empty`);
  if (!it.location.file && !it.location.route) throw new Error(`${it.id} location empty`);
  if ([...it.title].length > 30) throw new Error(`${it.id} title too long: ${it.title}`);
  if (it.severity === 'P1' && it.repro.kind === 'manual') throw new Error(`${it.id} P1 must be cmd/suite`);
  const ev = it.evidence.map(p => path.join(auditDir, p.replace(/^audit\//, '')));
  for (const p of ev) if (!fs.existsSync(p)) throw new Error(`${it.id} evidence missing: ${p}`);
  counts[it.severity] = (counts[it.severity] || 0) + 1;
}
for (const k of Object.keys(counts)) if (counts[k] !== data.counts[k]) throw new Error(`count mismatch ${k}: ${counts[k]} vs ${data.counts[k]}`);

const loc = (l) => l.file ? `${l.file}${l.line ? ':' + l.line : ''}` : `route:${l.route}`;
const esc = (v) => {
  const s = String(v ?? '');
  return /[",\r\n]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
};
const header = ['ID','类别','位置','严重度','状态','证据','批次','不修的后果'];
const rows = data.issues.map(it => [
  it.id, it.category || 'defect', loc(it.location), it.severity, it.status,
  it.evidence.join(';'), it.batch || '', it.not_fixed_consequence || ''
].map(esc).join(','));
const csv = '\uFEFF' + [header.join(','), ...rows].join('\r\n') + '\r\n';
fs.writeFileSync(path.join(auditDir, '问题台账.csv'), csv, 'utf8');
console.log(`exported ${data.issues.length} issues -> audit/问题台账.csv (P0=${counts.P0} P1=${counts.P1} P2=${counts.P2} P3=${counts.P3})`);