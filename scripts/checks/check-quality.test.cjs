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

test('a cfg(test) use item does not hide later production code', (t) => {
  const root = fixture(t, {
    'crates/demo/src/lib.rs': [
      '#[cfg(test)]',
      'use crate::helper;',
      '',
      'pub fn boom() -> String {',
      '    "x".parse::<i32>().expect("constant")',
      '}',
      '',
      '#[cfg(test)]',
      'mod tests {',
      '    fn works() { let _ = "1".parse::<i32>().unwrap(); }',
      '}',
      '',
    ].join('\n'),
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /"expects": 1/);
  assert.match(result.stdout, /budget expects/);
});

test('a real TypeScript suppression comment fails the gate', (t) => {
  for (const [name, line, needle] of [
    ['line ignore', '// @ts-ignore', 'TypeScript suppression'],
    ['line expect-error', '// @ts-expect-error - legacy', 'TypeScript suppression'],
    ['block nocheck', '/* @ts-nocheck */', 'TypeScript suppression'],
    ['inline after code', 'export const x = 1; // @ts-ignore', 'TypeScript suppression'],
  ]) {
    const root = fixture(t, {
      'web/src/demo.ts': `export const value: string = "demo";\n${line}\n`,
    });
    const result = run(root);
    assert.equal(result.status, 1, name);
    assert.match(result.stdout, new RegExp(needle), name);
  }
});

test('strings and regex literals that look like suppressions do not fail', (t) => {
  const root = fixture(t, {
    'web/src/demo.ts': [
      'export const a = "// @ts-ignore not a comment";',
      "export const b = '/* @ts-nocheck */';",
      'export const c = `// @ts-expect-error inside template`;',
      'export const d = /\\/\\/ @ts-ignore/;',
      'export const e = "/* not a block comment";',
      '',
    ].join('\n'),
  });
  const result = run(root);
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(result.stdout, /"findings": \[\]/);
});

test('a real suppression after a string with comment markers is still found', (t) => {
  const root = fixture(t, {
    'web/src/demo.ts': [
      'export const value = "/* just a string */"; // @ts-ignore',
      '',
    ].join('\n'),
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /TypeScript suppression/);
});

test('production code after an inline cfg(test) item is still scanned', (t) => {
  const root = fixture(t, {
    'crates/demo/src/lib.rs': [
      '#[cfg(test)]',
      'fn helper() { let _ = format!("{{ not real brace }}{}"); }',
      '',
      'pub fn leak() { let _ = value().unwrap(); }',
      '',
    ].join('\n'),
  });
  const result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /production unwrap/);
});

test('braces in comments and strings inside cfg(test) items are balanced', (t) => {
  const root = fixture(t, {
    'crates/demo/src/lib.rs': [
      '#[cfg(test)]',
      'mod tests {',
      '    // } not a closing brace',
      '    /* { also not a brace */',
      '    fn works() {',
      '        let _ = r#"}"#;',
      '        let _ = "\\"}}";',
      "        let _ = '}';",
      '    }',
      '}',
      '',
      'pub fn safe() -> i32 { 1 }',
      '',
    ].join('\n'),
  });
  const result = run(root);
  assert.equal(result.status, 0);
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

const RELEASE_WORKFLOW = [
  'name: release',
  'on:',
  '  push:',
  '    tags: ["v*"]',
  '  workflow_dispatch:',
  'permissions:',
  '  contents: read',
  'jobs:',
  '  build:',
  '    runs-on: ubuntu-latest',
  '  release:',
  '    needs: build',
  '    runs-on: ubuntu-latest',
  '    permissions:',
  '      contents: write',
  '    steps:',
  '      - name: Publish GitHub release',
  "        if: ${{ github.event_name == 'push' && github.ref_type == 'tag' }}",
  '        run: echo publish',
  '',
].join('\n');

function releaseFixture(t, contents) {
  return fixture(t, { '.github/workflows/release.yml': contents });
}

test('release workflow rejects manual tag dispatch and limits write permission', (t) => {
  const result = run(releaseFixture(t, RELEASE_WORKFLOW));
  assert.equal(result.status, 0, result.stdout);
});

test('release workflow fails when publish condition accepts workflow_dispatch on a tag', (t) => {
  const result = run(
    releaseFixture(
      t,
      RELEASE_WORKFLOW.replace(
        "if: ${{ github.event_name == 'push' && github.ref_type == 'tag' }}",
        "if: github.ref_type == 'tag'",
      ),
    ),
  );
  assert.equal(result.status, 1);
  assert.match(result.stdout, /publish condition allows workflow_dispatch\/tag/);
});

test('release workflow fails when top-level token has write scope', (t) => {
  const result = run(
    releaseFixture(
      t,
      RELEASE_WORKFLOW.replace('  contents: read\njobs:', '  contents: write\njobs:'),
    ),
  );
  assert.equal(result.status, 1);
  assert.match(result.stdout, /top-level permissions must be contents: read/);
});

test('release workflow fails when only the build job is read-only but release is not write', (t) => {
  const result = run(
    releaseFixture(
      t,
      RELEASE_WORKFLOW.replace('    permissions:\n      contents: write\n', ''),
    ),
  );
  assert.equal(result.status, 1);
  assert.match(result.stdout, /release job must declare permissions: contents: write/);
});
