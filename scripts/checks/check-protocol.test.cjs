// A gate that has never failed is not evidence. These cases mutate a copy of the
// real protocol source and assert that check-protocol refuses each drift.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const test = require('node:test');

const root = path.resolve(__dirname, '..', '..');
const rustPath = path.join(root, 'crates', 'protocol', 'src', 'protocol', 'mod.rs');
const tsPath = path.join(root, 'web', 'src', 'api', 'core', 'protocol.ts');
const script = path.join(__dirname, 'check-protocol.cjs');

function run(mutator) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'protocol-drift-'));
  const rust = path.join(dir, 'protocol.rs');
  const ts = path.join(dir, 'protocol.ts');
  fs.copyFileSync(rustPath, rust);
  // Normalize CRLF so the mutation patterns match on Windows checkouts too.
  fs.writeFileSync(ts, mutator(fs.readFileSync(tsPath, 'utf8').replace(/\r\n/g, '\n')));
  try {
    return spawnSync(process.execPath, [script], {
      cwd: root,
      encoding: 'utf8',
      env: {
        ...process.env,
        H_AGENT_PROTOCOL_RUST: rust,
        H_AGENT_PROTOCOL_TS: ts,
      },
    });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function expectFailure(name, mutate, needle) {
  test(name, () => {
    const result = run(mutate);
    assert.notEqual(result.status, 0, 'the gate must fail on drift');
    assert.match(result.stderr, new RegExp(needle));
  });
}

expectFailure(
  'missing string constant',
  (source) => source.replace(/export const CodeRateLimited = "rate_limited" as const;\n/, ''),
  'missing TypeScript constant: CodeRateLimited',
);

expectFailure(
  'missing interface member',
  (source) => source.replace('  builtin: boolean;\n', ''),
  'WorkbenchInfo: missing members builtin',
);

expectFailure(
  'Option member became required',
  (source) => source.replace('pendingApproval?: PendingApproval;', 'pendingApproval: PendingApproval;'),
  'SessionDetail.pendingApproval: Rust is Option, TypeScript must be optional',
);

test('the real tree passes', () => {
  const result = spawnSync(process.execPath, [script], { cwd: root, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
});
