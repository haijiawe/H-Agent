// A plugin that answers initialize, then stops reading stdin. Its pipe fills
// as soon as the host writes a frame larger than the OS pipe buffer, which is
// the path slow.js (which keeps reading) cannot exercise.
const readline = require('node:readline');

const reader = readline.createInterface({ input: process.stdin });
reader.once('line', (line) => {
  const request = JSON.parse(line.trim());
  process.stdout.write(
    JSON.stringify({
      jsonrpc: '2.0',
      id: request.id,
      result: {
        protocolVersion: 1,
        name: 'stalled',
        version: '0.1.0',
        capabilities: { tools: true, prompts: false, hooks: [] },
      },
    }) + '\n'
  );
  reader.close();
  process.stdin.pause();
});

// Never answers a later request and never exits on its own.
setInterval(() => {}, 60_000);