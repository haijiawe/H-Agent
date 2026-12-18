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
const a = parse(fs.readFileSync(root + '/docs/contracts/api.md', 'utf8'))[23];
const b = parse(fs.readFileSync(root + '/docs/contracts/api.zh.md', 'utf8'))[23];
console.log('=== api.md block24 @line', a.line, '===');
console.log(a.text);
console.log('=== api.zh.md block24 @line', b.line, '===');
console.log(b.text);