// Vite's `emptyOutDir` deletes `dist/assets` with `fs.rmSync(..., recursive)`,
// which on this Windows host intermittently returns ENOTEMPTY even though the
// directory is ours and empty. Renaming the whole tree first always succeeds
// (the same operation works by hand), so the build gets a fresh `dist` and
// Vite never has to delete a populated one. Every build also sweeps older
// `.dist-old-*` trees left by earlier failed removals; they are ignored by
// `web/.gitignore`, so a leftover is never committed but is reclaimed here.
const fs = require('node:fs');
const path = require('node:path');

const web = path.resolve(__dirname, '..');

function removeTree(target, label) {
  try {
    fs.rmSync(target, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
    return true;
  } catch (error) {
    console.warn(`web: could not remove ${label} at ${target}: ${error.message}`);
    return false;
  }
}

function sweepOldBuilds() {
  let entries = [];
  try {
    entries = fs.readdirSync(web, { withFileTypes: true });
  } catch {
    return;
  }
  for (const entry of entries) {
    if (!entry.isDirectory() || !entry.name.startsWith('.dist-old-')) continue;
    removeTree(path.join(web, entry.name), 'an earlier build');
  }
}

sweepOldBuilds();

const dist = path.join(web, 'dist');
if (!fs.existsSync(dist)) process.exit(0);

const old = path.join(
  web,
  `.dist-old-${process.pid}-${Date.now()}`,
);
fs.renameSync(dist, old);
removeTree(old, 'the previous build');