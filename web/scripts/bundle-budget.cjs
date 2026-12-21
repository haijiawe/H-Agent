// Two bundle budgets, because the workbench has two kinds of JavaScript.
//
// The promise in the UI design is about what a reader waits for: the shell,
// the transcript and the composer. That payload is `index.html` plus whatever
// it statically imports, and it is held to the documented 600 KiB gzip.
//
// Monaco is different: it is a dynamic `import()`, so it is not fetched until
// somebody opens a file, and its grammar chunks are loaded per language.
// Counting it against the eager budget would either delete the
// budget or forbid the editor; both are worse than naming the second number.
// So the lazy set gets its own ceiling, printed on every run, and the eager
// number stays the one the design document promises.
//
// Provenance of the three ceilings. Two of them are promises; the third used to
// be an observation and is now derived. The history matters because the numbers
// look arbitrary and somebody will be tempted to raise one to go green.
//
// First, a measured fact that decides what "the number a reader pays" means:
//
//   **The server compresses static assets.** `crates/server/src/server/static_assets.rs`
//   negotiates `Accept-Encoding: gzip` for `/assets/*` and `index.html`, sends
//   `Content-Encoding: gzip` when the client accepts it, and always sends
//   `Vary: Accept-Encoding`. Gzip is therefore the bytes a browser actually
//   receives; raw is the embedded/on-disk size and still matters because it
//   catches bundle growth before compression hides it.
//
//   eagerGzip 600 KiB  — the promise. Measured 2026-12-07: 246248 of 614400,
//                        i.e. 40%.
//   eagerRaw  2006851  — **derived, not chosen** (re-derived 2026-12-06 after
//                        the Monaco entry stopped pulling every language). The
//                        old value was 700000, written down when the bundle
//                        measured 403076 and never revisited; it was 3x stricter
//                        than the gzip promise sitting next to it, and it forced
//                        one real repair (English strings into a dynamic chunk)
//                        then left 1725 bytes of headroom for everyone after.
//
//                        This value is the gzip promise divided by the measured
//                        compression ratio of the current eager set: 614400 /
//                        0.3062 = 2006851. The ratio is computed, not guessed —
//                        see `--print-ratio`. It says: hold the same bytes this
//                        build already gzips to under 600 KiB. Editing this
//                        number is therefore editing the promise, which is the
//                        honest way to change it if the promise itself changes.
//
//                        Measured 2026-12-07: 804280 of 2006851, i.e. 40%.
//   totalGzip  1600 KiB — the lazy set (Monaco and its grammars, fetched only
//                        when a file is opened).
//                        Measured 2026-12-07: 1370023 of 1638400, i.e. 84%,
//                        16% headroom.
//
// CSS used to be invisible to this gate even though a built UI ships 14
// stylesheets and the server compresses them exactly like JavaScript. The
// total CSS ceilings below are observation-derived, not promises: measured
// 2026-12-22 at 887906 raw / 181267 gzip, with ~8% raw and ~13% gzip headroom.
// Eager CSS (the `<link rel="stylesheet">` tags in index.html) is printed too
// so a new eager stylesheet cannot hide inside the total.
//   cssTotalRaw   960000
//   cssTotalGzip  200 KiB
//
// What this gate is for: it caught the 752225 regression when the English table
// was still eager, and that fix — moving 54 KB into a dynamic chunk — is exactly
// the change it exists to demand. Raising a ceiling to turn the gate green is
// still not a fix; the ceilings are now tied to the promise so that raising one
// is visibly a decision about what a reader waits for.
//
// Usage: node scripts/bundle-budget.cjs   (from web/, after `npm run build`)
//   --eager-gzip <bytes>  --eager-raw <bytes>  --total-gzip <bytes>
//   --print-ratio         print the measured raw:gzip ratio and exit

const fs = require('node:fs');
const path = require('node:path');
const zlib = require('node:zlib');

const DIST = path.join(__dirname, '..', 'dist');
const ASSETS = path.join(DIST, 'assets');

const KIB = 1024;
const LIMITS = {
  eagerGzip: 600 * KIB,
  // Derived from the gzip promise and the measured ratio; see the header.
  eagerRaw: 2006851,
  totalGzip: 1600 * KIB,
  cssTotalGzip: 200 * KIB,
  cssTotalRaw: 960000,
};

function fail(message) {
  console.error(`::error::${message}`);
  process.exit(1);
}

function gzipLength(bytes) {
  return zlib.gzipSync(bytes, { level: 9 }).length;
}

function entryScripts(html) {
  const names = [];
  const pattern = /<script[^>]*\ssrc="\/(assets\/[^"]+\.js)"/g;
  let match;
  while ((match = pattern.exec(html)) !== null) names.push(path.basename(match[1]));
  return names;
}

function entryStyles(html) {
  const names = [];
  for (const tag of html.match(/<link\b[^>]*>/g) || []) {
    if (!/\brel=["']stylesheet["']/.test(tag)) continue;
    const match = /\bhref=["']\/assets\/([^"']+\.css)["']/.exec(tag);
    if (match) names.push(match[1]);
  }
  return names;
}

// Vite inlines static imports into the chunk that needs them, so this usually
// finds nothing. It runs anyway: the day a shared chunk appears, the eager
// number must count it rather than quietly under-report.
function staticImports(text) {
  const names = new Set();
  const pattern = /["']\.\/([A-Za-z0-9._-]+\.js)["']/g;
  let match;
  while ((match = pattern.exec(text)) !== null) names.add(match[1]);
  return names;
}

function collectEager(entries) {
  const seen = new Set();
  const queue = [...entries];
  while (queue.length > 0) {
    const name = queue.pop();
    if (seen.has(name)) continue;
    const file = path.join(ASSETS, name);
    if (!fs.existsSync(file)) continue;
    seen.add(name);
    for (const next of staticImports(fs.readFileSync(file, 'utf8'))) queue.push(next);
  }
  return seen;
}

function measure(names) {
  let raw = 0;
  let gzip = 0;
  for (const name of names) {
    const bytes = fs.readFileSync(path.join(ASSETS, name));
    raw += bytes.length;
    gzip += gzipLength(bytes);
  }
  return { raw, gzip, count: names.size };
}

/** The measured raw:gzip ratio of the current eager set, as a decimal string. */
function ratioOf(eager) {
  return eager.raw === 0 ? 'n/a' : (eager.gzip / eager.raw).toFixed(4);
}

function main() {
  if (!fs.existsSync(path.join(DIST, 'index.html'))) {
    fail(`no built UI at ${DIST}: run "npm run build" first`);
  }
  if (!fs.existsSync(ASSETS)) fail(`no assets directory at ${ASSETS}`);

  const html = fs.readFileSync(path.join(DIST, 'index.html'), 'utf8');
  const entries = entryScripts(html);
  if (entries.length === 0) fail('index.html names no script: the build is not what this check measures');

  const eager = measure(collectEager(entries));
  const all = fs
    .readdirSync(ASSETS)
    .filter((name) => name.endsWith('.js'));
  const total = measure(new Set(all));
  const lazy = { raw: total.raw - eager.raw, gzip: total.gzip - eager.gzip, count: total.count - eager.count };

  const allCss = fs.readdirSync(ASSETS).filter((name) => name.endsWith('.css'));
  const cssTotal = measure(new Set(allCss));
  const cssEager = measure(new Set(entryStyles(html).filter((name) => allCss.includes(name))));
  const cssLazy = {
    raw: cssTotal.raw - cssEager.raw,
    gzip: cssTotal.gzip - cssEager.gzip,
    count: cssTotal.count - cssEager.count,
  };

  // --print-ratio exists so the raw ceiling can be re-derived from the promise
  // without a second script: the number in LIMITS is this ratio taken from a real
  // build. Anything else is guessing at compression.
  if (process.argv.includes('--print-ratio')) {
    console.log(`eager raw ${eager.raw} gzip ${eager.gzip} ratio ${ratioOf(eager)}`);
    console.log(
      `gzip promise ${LIMITS.eagerGzip} at this ratio implies raw ` +
        `${Math.round(LIMITS.eagerGzip / (eager.gzip / eager.raw))}`,
    );
    return;
  }

  const rows = [
    ['eager', eager, LIMITS.eagerGzip, LIMITS.eagerRaw],
    ['total', total, LIMITS.totalGzip, null],
    ['css-eager', cssEager, null, null],
    ['css-total', cssTotal, LIMITS.cssTotalGzip, LIMITS.cssTotalRaw],
    ['css-lazy', cssLazy, null, null],
  ];
  for (const [label, value, gzipCap, rawCap] of rows) {
    console.log(
      `${label.padEnd(9)} ${String(value.count).padStart(3)} file(s)  ` +
        `${String(value.raw).padStart(9)} raw  ${String(value.gzip).padStart(8)} gzip` +
        (gzipCap === null ? '' : `  (cap ${gzipCap} gzip${rawCap === null ? '' : `, ${rawCap} raw`})`),
    );
  }
  console.log(
    `lazy      ${String(lazy.count).padStart(3)} file(s)  ` +
      `${String(lazy.raw).padStart(9)} raw  ${String(lazy.gzip).padStart(8)} gzip  ` +
      '(dynamic imports: Monaco and its grammars, fetched when a file is opened)',
  );

  const problems = [];
  if (eager.gzip > LIMITS.eagerGzip) {
    problems.push(`eager JavaScript is ${eager.gzip} bytes gzip, over the ${LIMITS.eagerGzip} byte budget`);
  }
  if (eager.raw > LIMITS.eagerRaw) {
    problems.push(`eager JavaScript is ${eager.raw} bytes raw, over the ${LIMITS.eagerRaw} byte budget`);
  }
  if (total.gzip > LIMITS.totalGzip) {
    problems.push(
      `total JavaScript is ${total.gzip} bytes gzip, over the ${LIMITS.totalGzip} byte lazy budget ` +
        '(raise it in this file, or stop bundling what pushed it over)',
    );
  }
  if (cssTotal.gzip > LIMITS.cssTotalGzip) {
    problems.push(
      `total CSS is ${cssTotal.gzip} bytes gzip, over the ${LIMITS.cssTotalGzip} byte budget ` +
        '(raise it in this file, or stop bundling what pushed it over)',
    );
  }
  if (cssTotal.raw > LIMITS.cssTotalRaw) {
    problems.push(
      `total CSS is ${cssTotal.raw} bytes raw, over the ${LIMITS.cssTotalRaw} byte budget ` +
        '(raise it in this file, or stop bundling what pushed it over)',
    );
  }
  if (problems.length > 0) fail(problems.join('; '));
}

main();
