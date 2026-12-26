const send = (msg) => process.stdout.write(JSON.stringify(msg) + '\n');
let buffer = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', (part) => {
  buffer += part;
  let cut;
  while ((cut = buffer.indexOf('\n')) >= 0) {
    const line = buffer.slice(0, cut);
    buffer = buffer.slice(cut + 1);
    if (line.trim()) handle(JSON.parse(line));
  }
});
function handle(req) {
  const id = req.id;