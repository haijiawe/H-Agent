const fs = require('fs');
function parse(s) {
  const lines = s.replace(/\r\n/g, '\n').split('\n');
  const blocks = [];
  let open = null;
  let startLine = 0;
  lines.forEach((line, i) => {
    const f = /^\s*(```|~~~)/.exec(line);
    if (!open) {
      if (f) { open = { m: f[1], lines: [line] }; startLine = i + 1; }
    } else {
      open.lines.push(line);
      if (f && f[1] === open.m) { blocks.push({ text: open.lines.join('\n'), line: startLine }); open = null; }
    }
  });
  if (open) blocks.push({ text: open.lines.join('\n'), line: startLine });
  return blocks;
}
const root = process.argv[2];
const pairs = [['docs/contracts/api.md', 'docs/contracts/api.zh.md'], ['docs/contracts/cli.md', 'docs/contracts/cli.zh.md']];
for (const [x, y] of pairs) {
  if (!fs.existsSync(root + '/' + x) || !fs.existsSync(root + '/' + y)) { console.log('missing pair', x, y); continue; }
  const a = parse(fs.readFileSync(root + '/' + x, 'utf8'));
  const b = parse(fs.readFileSync(root + '/' + y, 'utf8'));
  console.log(x, 'blocks=', a.length, '|', y, 'blocks=', b.length);
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    if (a[i].text !== b[i].text) {
      const bodyA = a[i].text.split('\n').slice(1).find(l => l.trim() !== '') || '';
      const bodyB = b[i].text.split('\n').slice(1).find(l => l.trim() !== '') || '';
      console.log(`  MISMATCH block ${i + 1}: ${x}:${a[i].line} (${Buffer.byteLength(a[i].text)}B) vs ${y}:${b[i].line} (${Buffer.byteLength(b[i].text)}B) first=${JSON.stringify(bodyA.slice(0, 40))} / ${JSON.stringify(bodyB.slice(0, 40))}`);
    }
  }
}