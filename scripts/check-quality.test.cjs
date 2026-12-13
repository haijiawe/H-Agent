const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { test } = require('node:test');

const script = path.join(__dirname, 'check-quality.cjs');

function fixture(t, files) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'quality-gate-'));
  for (const [name, contents] of Object.entries(files)) {
    const target = path.join(root, name);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, contents);
  }
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  return root;
}

function run(root) {
  const result = spawnSync(process.execPath, [script], {
    encoding: 'utf8',
    env: { ...process.env, QUALITY_ROOT: root },
  });
  return { status: result.status, stdout: result.stdout, stderr: result.stderr };
}

test('clean production code passes', (t) => {
  const root = fixture(t, {
    'crates/demo/src/lib.rs': 'pub fn add(a: i32, b: i32) -> i32 { a + b }\n',
    'web/src/demo.ts': 'export const name: string = "demo";\n',
  });
  const result = run(root);
  assert.equal(result.status, 0);
  assert.match(result.stdout, /"findings": \[\]/);
});

test('a production unwrap fails the gate', (t) => {
  const root = fixture(t, {
    'crates/demo/src/lib.rs': 'pub fn read(text: &str) -> &str { text.parse().unwrap() }\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /production unwrap/);
});

test('a web any escape fails the gate', (t) => {
  const root = fixture(t, {
    'web/src/demo.ts': 'export const value: any = 1;\n',
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /any type escape/);
});

test('test modules may unwrap without failing production rules', (t) => {
  const root = fixture(t, {
    'crates/demo/src/lib.rs': [
      'pub fn add(a: i32, b: i32) -> i32 { a + b }',
      '',
      '#[cfg(test)]',
      'mod tests {',
      '    #[test]',
      '    fn works() { assert_eq!(super::add(1, 2), 3); }',
      '}',
      '',
    ].join('\n'),
  });
  const result = run(root);
  assert.equal(result.status, 0);
});
