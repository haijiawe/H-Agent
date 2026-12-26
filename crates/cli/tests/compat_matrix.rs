//! G18: offline compatibility and failure drills.
//!
//! These cases keep the cross-generation promises executable without a network,
//! a market server, or a live model:
//!   * v1 session corpus, torn tail, old v0 logs and unknown future versions;
//!   * old client payloads against newer server shapes, and old plugin manifests
//!     against the current host;
//!   * a failed marketplace upgrade keeps the old installation byte-for-byte;
//!   * an abnormal plugin process is classified by a stable error code.
//!
//! Each case asserts both "what happened" and "what a person can act on": the
//! error code or message names the cause, and anything already on disk survives.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h_agent_config::Config;
use h_agent_core::ErrorKind;
use h_agent_market::signature::SignaturePolicy;
use h_agent_market::store::Store as MarketStore;
use h_agent_market::{install_bytes, pack_dir, replace_with, Bundle};
use h_agent_plugin::{Host, Kind};
use h_agent_protocol::{CreateSessionRequest, WorkbenchPluginsDraft};
use h_agent_session::projection::Projection;
use h_agent_session::store::{Options as StoreOptions, Store};
use serde_json::json;

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Scratch {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "agent-compat-drill-{}-{label}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch directory");
        Scratch { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn store_options() -> StoreOptions {
    StoreOptions {
        sync_every: 0,
        no_fsync: true,
    }
}

fn copy_fixture(scratch: &Scratch, name: &str) -> PathBuf {
    let source = workspace_root().join("tests/fixtures/events/v1").join(name);
    let target = scratch.path.join(name);
    fs::copy(&source, &target).expect("copy v1 fixture");
    target
}

#[test]
fn v1_corpus_opens_and_future_versions_leave_the_file_untouched() {
    let scratch = Scratch::new("session-corpus");

    let good = copy_fixture(&scratch, "happy-path.jsonl");
    let before = fs::read(&good).expect("read fixture");
    let store = Store::open(&good, store_options()).expect("v1 happy path opens");
    assert!(store.last_seq() >= 8, "v1 corpus must contain a full turn");
    drop(store);
    assert_eq!(fs::read(&good).expect("read fixture again"), before);

    // Unknown event *types* are data; the projection counts and skips them.
    let future_type = copy_fixture(&scratch, "unknown-future-event.jsonl");
    let store = Store::open(&future_type, store_options()).expect("unknown type still opens");
    let mut events = Vec::new();
    store
        .read_from(0, |event| {
            events.push(event.clone());
            Ok(())
        })
        .expect("read unknown-future fixture");
    let projection = Projection::fold(&events).expect("project unknown-future fixture");
    assert_eq!(projection.snapshot().counters.skipped, 2);
    drop(store);

    // A torn final line is left for the writer; opening does not truncate it.
    let torn = copy_fixture(&scratch, "torn-final-line.jsonl");
    let torn_before = fs::read(&torn).expect("read torn fixture");
    let store = Store::open(&torn, store_options()).expect("torn tail opens");
    assert_eq!(store.last_seq(), 6);
    drop(store);
    assert_eq!(
        fs::read(&torn).expect("read torn fixture again"),
        torn_before,
        "opening a log with a torn tail must not rewrite it"
    );

    // A future generation is refused before any member is interpreted, and the
    // bytes on disk stay exactly as the newer build wrote them.
    let future_version = scratch.path.join("future-v2.jsonl");
    let original = concat!(
        r#"{"v":1,"seq":1,"id":"e1","ts":1,"session":"s","type":"session/start","payload":{}}"#,
        "\n",
        r#"{"v":2,"seq":2,"id":"e2","ts":2,"session":"s","type":"turn/start","payload":{"new":true}}"#,
        "\n",
    );
    fs::write(&future_version, original).expect("write future version");
    let error = Store::open(&future_version, store_options())
        .err()
        .expect("v2 must be refused");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert!(
        error.message().contains("v2"),
        "version refusal should name the generation: {}",
        error.message()
    );
    assert_eq!(
        fs::read_to_string(&future_version).expect("read future version"),
        original
    );
}

#[test]
fn old_config_and_old_plugin_manifest_stay_readable_with_new_host() {
    let scratch = Scratch::new("old-inputs");

    // An old config with only the historical keys still loads, defaults fill the
    // rest, and a field written by a newer host is ignored rather than fatal.
    let old_config = scratch.path.join("old-config.json");
    fs::write(
        &old_config,
        r#"{"profile":"legacy","sandbox":"workspace-write","futureFlag":true}"#,
    )
    .expect("write old config");
    let config = Config::load(&old_config).expect("old config loads");
    assert_eq!(config.profile, "legacy");
    config.validate().expect("old config stays valid");

    // A plugin manifest from before homepage/permissions existed.
    let legacy = scratch.path.join("legacy-plugin");
    fs::create_dir_all(&legacy).expect("create legacy plugin directory");
    fs::write(
        legacy.join("plugin.json"),
        r#"{"name":"legacy","version":"0.1.0","description":"old shape","runtime":"node","entry":"index.js","futureField":42}"#,
    )
    .expect("write legacy manifest");
    let manifest = h_agent_plugin::manifest::read(&legacy).expect("legacy manifest reads");
    assert_eq!(manifest.name, "legacy");
    assert_eq!(manifest.homepage, "");
    assert!(manifest.permissions.is_empty());
    assert!(!manifest.allows("read_prompt"));

    // A plugin built for a runtime this host does not have is refused with a
    // stable code and a message naming what is accepted.
    let future_runtime = scratch.path.join("future-runtime");
    fs::create_dir_all(&future_runtime).expect("create future-runtime plugin directory");
    fs::write(
        future_runtime.join("plugin.json"),
        r#"{"name":"future","version":"1.0.0","description":"needs deno","runtime":"deno","entry":"index.ts"}"#,
    )
    .expect("write future runtime manifest");
    let error =
        h_agent_plugin::manifest::read(&future_runtime).expect_err("unsupported runtime refused");
    assert_eq!(error.kind(), Kind::UnsupportedRuntime);
    assert_eq!(error.code(), "unsupported_runtime");
    assert!(
        error.message().contains("node, python, exec"),
        "{}",
        error.message()
    );
}

#[test]
fn old_client_payloads_still_decode_and_unknown_members_are_ignored() {
    // The first session-create payload only carried workspace. Newer clients
    // may add fields; an older server shape is the compatibility floor here.
    let old: CreateSessionRequest = serde_json::from_value(json!({
        "workspace": "C:/work/demo"
    }))
    .expect("old create payload decodes");
    assert_eq!(old.workspace, "C:/work/demo");
    assert!(old.model.is_none());
    assert!(old.approve.is_none());

    let from_future_client: CreateSessionRequest = serde_json::from_value(json!({
        "workspace": "C:/work/demo",
        "futureRoutingHint": "ignored-by-older-server"
    }))
    .expect("unknown future member is ignored");
    assert_eq!(from_future_client.workspace, "C:/work/demo");

    let draft: WorkbenchPluginsDraft = serde_json::from_value(json!({
        "plugins": [{ "id": "example", "config": { "old": true } }]
    }))
    .expect("old plugin draft decodes");
    assert_eq!(draft.plugins.len(), 1);
    assert_eq!(draft.plugins[0].id, "example");
    assert!(draft.plugins[0].env.is_empty());
}

#[test]
fn a_failed_market_upgrade_keeps_the_old_install_byte_for_byte() {
    let scratch = Scratch::new("market-upgrade");
    let source = scratch.path.join("source");
    fs::create_dir_all(&source).expect("create source bundle");
    fs::write(
        source.join("plugin.json"),
        r#"{"name":"legacy","version":"1.0.0","description":"installed before the upgrade","runtime":"node","entry":"index.js"}"#,
    )
    .expect("write plugin manifest");
    fs::write(source.join("index.js"), "console.log('old');\n").expect("write entry");

    let packed = pack_dir(&source).expect("pack old bundle");
    let root = scratch.path.join("market");
    let store = MarketStore::new(&root);
    let old_bundle: Bundle = serde_json::from_value(json!({
        "name": "legacy",
        "version": "1.0.0",
        "description": "old bundle",
        "tarball": "https://example.invalid/legacy-1.0.0.tgz",
        "sha256": packed.sha256,
        "size": packed.size
    }))
    .expect("shape old bundle");
    install_bytes(&store, &old_bundle, &packed.tarball).expect("install old bundle");
    let old_file = store.bundle_dir("legacy").join("index.js");
    let old_bytes = fs::read(&old_file).expect("read old entry");
    let record_before = fs::read(store.record_path()).expect("read old record");

    // A v2 upgrade with the wrong bytes fails verification before the old
    // directory or record is moved.
    let bad_path = scratch.path.join("bad.tar");
    fs::write(&bad_path, b"corrupt").expect("write corrupt upgrade");
    let bad_bundle: Bundle = serde_json::from_value(json!({
        "name": "legacy",
        "version": "2.0.0",
        "description": "broken upgrade",
        "tarball": "https://example.invalid/legacy-2.0.0.tgz",
        "sha256": "0".repeat(64),
        "size": 7
    }))
    .expect("shape bad bundle");
    let error = replace_with(&store, &bad_bundle, &bad_path, &SignaturePolicy::default())
        .expect_err("upgrade with mismatched bytes must fail");
    assert!(
        error.to_string().contains("sha256") || error.to_string().contains("digest"),
        "upgrade error should name the checksum: {error}"
    );
    assert_eq!(
        fs::read(&old_file).expect("read old entry after failed upgrade"),
        old_bytes
    );
    assert_eq!(
        fs::read(store.record_path()).expect("read record after failed upgrade"),
        record_before
    );
    let loaded = store.load().expect("load record after failed upgrade");
    assert_eq!(
        loaded.find("legacy").map(|record| record.version.as_str()),
        Some("1.0.0")
    );

    // A record written by a newer market generation is refused by version and
    // does not delete the installed files either.
    let future_record = br#"{"version":2,"bundles":[]}"#;
    fs::write(store.record_path(), future_record).expect("write future record");
    let error = store.load().expect_err("future record must be refused");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
    assert_eq!(
        fs::read(&old_file).expect("old entry still present"),
        old_bytes
    );
    assert_eq!(
        fs::read(store.record_path()).expect("future record left untouched"),
        future_record
    );
}

const DRILL_PLUGIN: &str = r#"
const MODE = "__MODE__";
const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin, terminal: false });
function send(value) { process.stdout.write(JSON.stringify(value) + '\n'); }
rl.on('line', (line) => {
  let req;
  try { req = JSON.parse(line); } catch (_) { return; }
  if (req.id === undefined || req.id === null) return;
  if (req.method === 'initialize') {
    send({ jsonrpc: '2.0', id: req.id, result: {
      protocolVersion: MODE === 'future' ? 2 : 1,
      name: 'drill',
      version: '1.0.0',
      capabilities: { tools: true }
    }});
    return;
  }
  if (req.method === 'shutdown') {
    send({ jsonrpc: '2.0', id: req.id, result: {} });
    setTimeout(() => process.exit(0), 10);
    return;
  }
  if (MODE === 'hang') return;
  if (req.method === 'tools/list') {
    send({ jsonrpc: '2.0', id: req.id, result: {
      tools: [{ name: 'probe', description: 'drill tool', schema: {} }]
    }});
    return;
  }
  if (req.method === 'tools/call') {
    if (MODE === 'oversize') {
      send({ jsonrpc: '2.0', id: req.id, result: { output: 'x'.repeat(16384) } });
    } else if (MODE === 'missing') {
      send({ jsonrpc: '2.0', id: req.id, result: {} });
    } else {
      send({ jsonrpc: '2.0', id: req.id, result: { output: 'ok' } });
    }
    return;
  }
  send({ jsonrpc: '2.0', id: req.id, error: { code: -32601, message: 'unknown method' } });
});
"#;

fn install_drill(scratch: &Scratch, mode: &str) -> PathBuf {
    let root = scratch.path.join(mode);
    let plugin = root.join("drill");
    fs::create_dir_all(&plugin).expect("create drill plugin directory");
    fs::write(
        plugin.join("plugin.json"),
        r#"{"name":"drill","version":"1.0.0","description":"failure drill","runtime":"node","entry":"index.js"}"#,
    )
    .expect("write drill manifest");
    fs::write(
        plugin.join("index.js"),
        DRILL_PLUGIN.replace("__MODE__", mode),
    )
    .expect("write drill entry");
    root
}

#[test]
fn abnormal_plugin_processes_fail_with_actionable_codes() {
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so abnormal plugin drills cannot spawn");
        return;
    }
    let scratch = Scratch::new("plugin-process");

    // A future plugin protocol is refused before its tools are registered.
    let root = install_drill(&scratch, "future");
    let error = Host::start(&root)
        .load("drill")
        .expect_err("v2 plugin must be refused");
    assert_eq!(error.kind(), Kind::ProtocolError);
    assert_eq!(error.code(), "protocol_error");
    assert!(
        error.message().contains("speaks protocol version 2")
            && error.message().contains("this host speaks 1"),
        "{}",
        error.message()
    );

    // A plugin that never answers a call is killed at the deadline and the
    // next call reports the child as gone rather than waiting again.
    let root = install_drill(&scratch, "hang");
    let mut host = Host::start(&root);
    host.load("drill").expect("hang plugin initializes");
    host.set_timeout(Duration::from_millis(200));
    let started = std::time::Instant::now();
    let error = host
        .call_tool("drill", "probe", json!({}))
        .expect_err("unanswered call times out");
    assert_eq!(error.kind(), Kind::Timeout);
    assert_eq!(error.code(), "timeout");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "timeout drill overshot its deadline: {:?}",
        started.elapsed()
    );
    let again = host
        .call_tool("drill", "probe", json!({}))
        .expect_err("killed child is gone");
    assert_eq!(again.kind(), Kind::ChildExited);
    assert_eq!(again.code(), "child_exited");

    // An oversized reply is dropped at the cap, and the error names the cap.
    let root = install_drill(&scratch, "oversize");
    let mut host = Host::start(&root);
    host.set_max_bytes(2048);
    host.load("drill").expect("oversize plugin initializes");
    let error = host
        .call_tool("drill", "probe", json!({}))
        .expect_err("oversized reply must be refused");
    assert_eq!(error.kind(), Kind::TooLarge);
    assert_eq!(error.code(), "too_large");
    assert!(
        error.message().contains("2048-byte cap"),
        "{}",
        error.message()
    );

    // A reply missing the required output field is a protocol-shape error, not
    // an empty successful tool result.
    let root = install_drill(&scratch, "missing");
    let host = Host::start(&root);
    host.load("drill")
        .expect("missing-field plugin initializes");
    let error = host
        .call_tool("drill", "probe", json!({}))
        .expect_err("missing output must be refused");
    assert_eq!(error.kind(), Kind::BadResponse);
    assert_eq!(error.code(), "bad_response");
    assert!(
        error.message().contains("output"),
        "missing field should be named: {}",
        error.message()
    );
}
