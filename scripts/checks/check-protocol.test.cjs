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

function run(mutator, rustMutator) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'protocol-drift-'));
  const rust = path.join(dir, 'protocol.rs');
  const ts = path.join(dir, 'protocol.ts');
  const rustSource = fs.readFileSync(rustPath, 'utf8').replace(/\r\n/g, '\n');
  fs.writeFileSync(rust, typeof rustMutator === 'function' ? rustMutator(rustSource) : rustSource);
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

function expectFailure(name, mutate, needle, rustMutate) {
  test(name, () => {
    const result = run(mutate, rustMutate);
    assert.notEqual(result.status, 0, 'the gate must fail on drift');
    assert.match(result.stderr, new RegExp(needle));
  });
}

function expectPass(name, mutate, rustMutate) {
  test(name, () => {
    const result = run(mutate, rustMutate);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /0 problems/);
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

expectFailure(
  'an array element type change is detected',
  (source) => source.replace('sessions: SessionSummary[];', 'sessions: number[];'),
  'SessionList.sessions: Rust is Vec<SessionSummary>, TypeScript is number',
);

expectFailure(
  'an array of a different named type is detected',
  (source) => source.replace('sessions: SessionSummary[];', 'sessions: PermissionChangeSeqs[];'),
  'SessionList.sessions: Rust is Vec<SessionSummary>, TypeScript is PermissionChangeSeqs',
);

expectFailure(
  'an extra array nesting level is detected',
  (source) => source.replace('sessions: SessionSummary[];', 'sessions: SessionSummary[][];'),
  'SessionList.sessions: Rust is Vec<SessionSummary>, TypeScript is SessionSummary\\[\\]\\[\\] \\(array element\\)',
);

expectFailure(
  'a nested array element change is detected',
  (source) => source.replace('sessions: SessionSummary[];', 'sessions: string[][];'),
  'SessionList.sessions: Rust is Vec<Vec<SessionSummary>>, TypeScript is string\\[\\]\\[\\]',
  (source) => source.replace('pub sessions: Vec<SessionSummary>,', 'pub sessions: Vec<Vec<SessionSummary>>,'),
);

expectPass(
  'an equivalent Array<T> spelling passes',
  (source) => source.replace('sessions: SessionSummary[];', 'sessions: Array<SessionSummary>;'),
);

expectPass(
  'matching nested arrays pass',
  (source) => source.replace('sessions: SessionSummary[];', 'sessions: string[][];'),
  (source) => source.replace('pub sessions: Vec<SessionSummary>,', 'pub sessions: Vec<Vec<String>>,'),
);

expectPass(
  'a comment that looks like a drifted field is ignored',
  (source) => source.replace('export interface SessionList {\n', 'export interface SessionList {\n  // sessions: number[];\n'),
);

expectFailure(
  'an unrecognized complex TypeScript type is reported instead of being treated as equal',
  (source) => source.replace('sessions: SessionSummary[];', 'sessions: (SessionSummary | string)[];'),
  'SessionList.sessions: cannot verify complex types',
);

expectFailure(
  'an unrecognized complex Rust type is reported instead of being treated as equal',
  (source) => source,
  'SessionList.sessions: cannot verify complex types',
  (source) => source.replace('pub sessions: Vec<SessionSummary>,', 'pub sessions: Result<Vec<SessionSummary>, String>,'),
);

test('the real tree passes', () => {
  const result = spawnSync(process.execPath, [script], { cwd: root, encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
});
