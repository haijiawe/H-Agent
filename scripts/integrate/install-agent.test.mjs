import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { FEATURES, FEATURES_DIR, install, resolveFeatures, resolveConnectors, cratesFor, CONNECTOR_TEMPLATES } from './install-agent.mjs';

const SCRIPT = fileURLToPath(new URL('./install-agent.mjs', import.meta.url));
const SOURCE = path.resolve(path.dirname(SCRIPT), '..', '..');

function tempDir(tag) {
  return fs.mkdtempSync(path.join(os.tmpdir(), `h-agent-install-${tag}-`));
}

test('every feature is one folder with its own manifest and README', () => {
  const folders = fs
    .readdirSync(FEATURES_DIR, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
  assert.deepEqual(folders, FEATURES.map((feature) => feature.id).sort());
  for (const feature of FEATURES) {
    const dir = path.join(FEATURES_DIR, feature.id);
    const manifest = JSON.parse(fs.readFileSync(path.join(dir, 'feature.json'), 'utf8'));
    assert.equal(manifest.id, feature.id);
    assert.ok(feature.label.length > 0);
    assert.ok(feature.description.length > 0);
    assert.ok(Array.isArray(feature.crates));
    assert.ok(fs.existsSync(path.join(dir, 'README.md')), `${feature.id} needs README.md`);
  }
  const listed = JSON.parse(spawnSync(process.execPath, [SCRIPT, '--list'], { encoding: 'utf8' }).stdout);
  assert.ok(listed.optional.every((entry) => entry.module === `scripts/integrate/features/${entry.id}`));
});

test('resolveFeatures always includes basic and expands presets', () => {
  assert.deepEqual(resolveFeatures('llm', null), ['basic', 'llm']);
  assert.deepEqual(resolveFeatures(null, 'minimal'), ['basic', 'llm']);
  assert.ok(resolveFeatures('full', null).includes('multi-agent'));
  assert.throws(() => resolveFeatures('nope', null), /unknown feature/);
});

test('kernel install adds only the selected crates and is idempotent', () => {
  const target = tempDir('kernel');
  fs.writeFileSync(path.join(target, 'Cargo.toml'), '[package]\nname = "demo"\nversion = "0.1.0"\n\n[dependencies]\nserde = "1"\n', 'utf8');
  const features = resolveFeatures('llm,tools,sandbox', null);
  const first = install({ target, mode: 'kernel', features, hAgent: SOURCE, dryRun: false, force: false });
  assert.deepEqual(first.addedDeps, ['h-agent-kernel', 'h-agent-llm', 'h-agent-runtime', 'h-agent-sandbox']);
  const cargo = fs.readFileSync(path.join(target, 'Cargo.toml'), 'utf8');
  assert.match(cargo, /serde = "1"/);
  assert.match(cargo, /h-agent-kernel = \{ path = /);
  assert.doesNotMatch(cargo, /h-agent-store/);
  const module = fs.readFileSync(path.join(target, 'src', 'h_agent_integration.rs'), 'utf8');
  assert.match(module, /H_AGENT_FEATURES/);
  assert.match(module, /"sandbox"/);
  const manifest = JSON.parse(fs.readFileSync(path.join(target, '.h-agent', 'integration.json'), 'utf8'));
  assert.equal(manifest.mode, 'kernel');
  assert.deepEqual(manifest.features, features);

  const second = install({ target, mode: 'kernel', features, hAgent: SOURCE, dryRun: false, force: false });
  assert.deepEqual(second.addedDeps, []);
  assert.equal((fs.readFileSync(path.join(target, 'Cargo.toml'), 'utf8').match(/h-agent-kernel =/g) ?? []).length, 1);
  fs.rmSync(target, { recursive: true, force: true });
});

test('sidecar install writes manifest and docs without touching Cargo.toml', () => {
  const target = tempDir('sidecar');
  const result = install({ target, mode: 'sidecar', features: resolveFeatures(null, 'coding'), hAgent: SOURCE, dryRun: false, force: false });
  assert.deepEqual(result.addedDeps, []);
  assert.equal(fs.existsSync(path.join(target, 'Cargo.toml')), false);
  const manifest = JSON.parse(fs.readFileSync(path.join(target, '.h-agent', 'integration.json'), 'utf8'));
  assert.equal(manifest.mode, 'sidecar');
  assert.deepEqual(manifest.crates, []);
  const doc = fs.readFileSync(path.join(target, 'H-AGENT-INTEGRATION.md'), 'utf8');
  assert.match(doc, /h-agent web --workspace \./);
  fs.rmSync(target, { recursive: true, force: true });
});

test('cli asks for input with JSON in non-interactive mode and supports --list', () => {
  const list = spawnSync(process.execPath, [SCRIPT, '--list'], { encoding: 'utf8' });
  assert.equal(list.status, 0);
  const parsed = JSON.parse(list.stdout);
  assert.ok(parsed.optional.some((feature) => feature.id === 'tools'));

  const target = tempDir('cli');
  const missing = spawnSync(process.execPath, [SCRIPT, '--target', target, '--h-agent', SOURCE], { encoding: 'utf8' });
  assert.equal(missing.status, 2);
  const ask = JSON.parse(missing.stdout);
  assert.equal(ask.needsInput, true);
  assert.equal(ask.missing.mode, true);
  assert.equal(ask.missing.features, true);

  const ok = spawnSync(process.execPath, [SCRIPT, '--target', target, '--mode', 'sidecar', '--preset', 'minimal', '--h-agent', SOURCE, '--yes'], { encoding: 'utf8' });
  assert.equal(ok.status, 0, ok.stderr);
  assert.ok(fs.existsSync(path.join(target, '.h-agent', 'integration.json')));
  fs.rmSync(target, { recursive: true, force: true });
});

test('dry-run writes nothing and native files without the marker are protected', () => {
  const target = tempDir('dry');
  fs.writeFileSync(path.join(target, 'Cargo.toml'), '[package]\nname = "demo"\n', 'utf8');
  install({ target, mode: 'kernel', features: ['basic'], hAgent: SOURCE, dryRun: true, force: false });
  assert.equal(fs.readFileSync(path.join(target, 'Cargo.toml'), 'utf8'), '[package]\nname = "demo"\n');
  assert.equal(fs.existsSync(path.join(target, '.h-agent')), false);
  fs.mkdirSync(path.join(target, 'src'));
  fs.writeFileSync(path.join(target, 'src', 'h_agent_integration.rs'), '// hand written\n', 'utf8');
  assert.throws(
    () => install({ target, mode: 'kernel', features: ['basic'], hAgent: SOURCE, dryRun: false, force: false }),
    /not generated by this installer/,
  );
  fs.rmSync(target, { recursive: true, force: true });
});

test('cratesFor maps selected features to the documented crates', () => {
  assert.deepEqual(cratesFor(['basic', 'workbench']), ['h-agent-kernel']);
  assert.deepEqual(cratesFor(['basic', 'sandbox']), ['h-agent-kernel', 'h-agent-sandbox', 'h-agent-runtime']);
});

test('resolveConnectors accepts templates and rejects unknown ids', () => {
  assert.deepEqual(resolveConnectors(null), []);
  assert.deepEqual(resolveConnectors('none'), []);
  assert.deepEqual(resolveConnectors('feishu,github,feishu'), ['feishu', 'github']);
  assert.throws(() => resolveConnectors('nope'), /unknown connector/);
  assert.ok(CONNECTOR_TEMPLATES.some((template) => template.id === 'gitlab' && template.command === 'glab'));
});

test('periphery install records selected connectors and written commands', () => {
  const target = tempDir('periphery');
  const features = resolveFeatures('periphery', null);
  const result = install({
    target,
    mode: 'sidecar',
    features,
    connectors: 'feishu,gitlab',
    hAgent: SOURCE,
    dryRun: false,
    force: false,
  });
  assert.deepEqual(result.manifest.connectors, ['feishu', 'gitlab']);
  const saved = JSON.parse(fs.readFileSync(path.join(target, '.h-agent', 'connectors.json'), 'utf8'));
  assert.deepEqual(saved.connectors.map((item) => item.id), ['feishu', 'gitlab']);
  assert.ok(saved.installCommands.includes('h-agent connector install feishu'));
  const doc = fs.readFileSync(path.join(target, 'H-AGENT-INTEGRATION.md'), 'utf8');
  assert.match(doc, /通用外围能力/);
  assert.match(doc, /h-agent connector install feishu/);
  assert.match(doc, /--tier chat/);
  fs.rmSync(target, { recursive: true, force: true });
});

test('cli asks which connectors to register when periphery is selected', () => {
  const target = tempDir('connectors');
  const missing = spawnSync(
    process.execPath,
    [SCRIPT, '--target', target, '--mode', 'sidecar', '--features', 'periphery', '--h-agent', SOURCE],
    { encoding: 'utf8' },
  );
  assert.equal(missing.status, 2);
  const ask = JSON.parse(missing.stdout);
  assert.equal(ask.missing.connectors, true);
  assert.ok(ask.catalog.connectors.some((item) => item.id === 'feishu'));

  const ok = spawnSync(
    process.execPath,
    [SCRIPT, '--target', target, '--mode', 'sidecar', '--features', 'periphery', '--connectors', 'feishu,github', '--h-agent', SOURCE, '--yes'],
    { encoding: 'utf8' },
  );
  assert.equal(ok.status, 0, ok.stderr);
  const manifest = JSON.parse(fs.readFileSync(path.join(target, '.h-agent', 'integration.json'), 'utf8'));
  assert.deepEqual(manifest.connectors, ['feishu', 'github']);
  fs.rmSync(target, { recursive: true, force: true });
});