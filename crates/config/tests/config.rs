//! Behaviour tests for the config contract. They use only `std` temp files so
//! the crate stays dependency-free; each test owns a unique directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use h_agent_config::{
    Config, FSYNC_EVERY, FSYNC_TURN, MCP_TRANSPORT_HTTP, MCP_TRANSPORT_STDIO, SANDBOX_FULL_ACCESS,
    SANDBOX_WORKSPACE_WRITE,
};
use h_agent_core::ErrorKind;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "agent-config-test-{}-{tag}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        TempDir { path }
    }

    fn file(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, contents).expect("write fixture");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn load(path: &Path) -> Config {
    Config::load(path).expect("config loads")
}

#[test]
fn store_fsync_defaults_to_turn_and_accepts_every() {
    // `turn` groups flushes and forces one per turn; `every` pays a device
    // flush per record. Absent means `turn`, because that is what the shipped
    // policy measures and what a config file that never heard of this key gets.
    let dir = TempDir::new("fsync");
    let absent = load(&dir.file("absent.json", "{}"));
    assert_eq!(absent.store.fsync, FSYNC_TURN);

    let every = load(&dir.file("every.json", r#"{"store":{"fsync":"every"}}"#));
    assert_eq!(every.store.fsync, FSYNC_EVERY);
    assert!(every.validate().is_ok());

    let bad = load(&dir.file("bad.json", r#"{"store":{"fsync":"sometimes"}}"#));
    let error = bad
        .validate()
        .expect_err("an unknown policy must be refused");
    assert!(
        error.message().contains("store.fsync"),
        "{}",
        error.message()
    );
}

#[test]
fn missing_file_is_defaults_not_an_error() {
    let dir = TempDir::new("missing");
    let config = load(&dir.path.join("does-not-exist.json"));
    assert_eq!(config.profile, "default");
    assert_eq!(config.sandbox, SANDBOX_WORKSPACE_WRITE);
    assert!(!config.data_dir.is_empty(), "default dataDir is populated");
    assert!(config
        .skills
        .roots
        .first()
        .is_some_and(|root| root.ends_with("skills")));
}

#[test]
fn a_null_document_keeps_the_defaults_like_go() {
    // Go's json.Unmarshal("null", &cfg) succeeds without touching cfg; a
    // "null" config is odd but must not be the one file that fails to load.
    let dir = TempDir::new("null");
    let path = dir.file("config.json", "null");
    let config = load(&path);
    assert_eq!(config.profile, "default");
    assert_eq!(config.sandbox, SANDBOX_WORKSPACE_WRITE);
}

#[test]
fn unknown_members_are_ignored_and_absent_nested_fields_keep_defaults() {
    let dir = TempDir::new("forward-compat");
    let path = dir.file(
        "config.json",
        r#"{
            "model": "gpt-test",
            "futureBlock": {"anything": [1, 2, 3]},
            "skills": {}
        }"#,
    );
    let config = load(&path);
    assert_eq!(config.model, "gpt-test");
    assert_eq!(config.sandbox, SANDBOX_WORKSPACE_WRITE);
    assert!(
        !config.skills.roots.is_empty(),
        "an empty skills object must keep the default roots, not erase them"
    );
}

#[test]
fn invalid_sandbox_is_a_typed_error_with_the_go_message() {
    let dir = TempDir::new("bad-sandbox");
    let path = dir.file("config.json", r#"{"sandbox": "yolo"}"#);
    let config = load(&path);
    let err = config.validate().expect_err("yolo must be refused");
    assert_eq!(err.kind(), ErrorKind::Invalid);
    assert_eq!(
        err.message(),
        "config: invalid sandbox mode \"yolo\" (want read-only|workspace-write|full-access)"
    );
}

#[test]
fn every_sandbox_mode_constant_validates() {
    let dir = TempDir::new("sandbox-modes");
    for mode in [
        h_agent_config::SANDBOX_READ_ONLY,
        SANDBOX_WORKSPACE_WRITE,
        SANDBOX_FULL_ACCESS,
    ] {
        let path = dir.file(
            &format!("{mode}.json"),
            &format!(r#"{{"sandbox":"{mode}"}}"#),
        );
        load(&path).validate().expect("documented mode is valid");
    }
}

#[test]
fn broken_mcp_entry_is_skipped_with_a_warning_and_the_rest_still_loads() {
    let dir = TempDir::new("mcp-broken");
    let path = dir.file(
        "config.json",
        r#"{
            "mcp": {
                "servers": [
                    {"name": "good", "command": ["npx", "server"]},
                    {"name": "typo", "env": ["A=B"]}
                ]
            }
        }"#,
    );
    let config = load(&path);
    let err = config
        .validate()
        .expect_err("a bad MCP entry is reported by Validate, not by Load");
    assert_eq!(err.kind(), ErrorKind::Invalid);
    let mcp_err = std::error::Error::source(&err)
        .and_then(|source| source.downcast_ref::<h_agent_config::MCPConfigError>())
        .expect("the error carries the typed MCPConfigError");
    assert_eq!(mcp_err.problems.len(), 1);
    assert!(mcp_err.problems[0].contains("mcp.servers[1] (\"typo\")"));
    let usable = config.usable_mcp_servers();
    assert_eq!(usable.len(), 1);
    assert_eq!(usable[0].name, "good");
    let warnings = config.warnings();
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].contains("mcp.servers[1] (\"typo\")"),
        "warning names the entry: {}",
        warnings[0]
    );
    assert!(
        warnings[0].contains("needs \"command\" (stdio) or \"url\" (http)"),
        "warning states the rule: {}",
        warnings[0]
    );
}

#[test]
fn duplicate_mcp_names_keep_the_first_declaration() {
    let dir = TempDir::new("mcp-duplicate");
    let path = dir.file(
        "config.json",
        r#"{
            "mcp": {"servers": [
                {"name": "same", "command": ["one"]},
                {"name": "same", "command": ["two"]}
            ]}
        }"#,
    );
    let config = load(&path);
    let usable = config.usable_mcp_servers();
    assert_eq!(usable.len(), 1);
    assert_eq!(usable[0].command, vec!["one".to_string()]);
    assert!(config.mcp_warnings()[0].contains("duplicate server name"));
}

#[test]
fn transport_is_inferred_from_command_or_url() {
    let mut server = h_agent_config::MCPServerConfig {
        name: "local".to_string(),
        command: vec!["server".to_string()],
        ..Default::default()
    };
    assert_eq!(server.effective_transport(), MCP_TRANSPORT_STDIO);
    server.command.clear();
    server.url = "https://example.invalid/mcp".to_string();
    assert_eq!(server.effective_transport(), MCP_TRANSPORT_HTTP);
    server.transport = MCP_TRANSPORT_STDIO.to_string();
    assert_eq!(
        server.effective_transport(),
        MCP_TRANSPORT_STDIO,
        "an explicit transport wins"
    );
}

#[test]
fn mcp_tool_allow_and_deny_lists_are_validated_and_deny_wins() {
    let mut server = h_agent_config::MCPServerConfig {
        name: "filtered".to_string(),
        command: vec!["server".to_string()],
        ..Default::default()
    };
    assert!(
        server.allows_tool("search"),
        "empty allow lists allow every tool"
    );
    server.allowed_tools = vec!["search".to_string(), "fetch".to_string()];
    assert!(server.allows_tool("search"));
    assert!(!server.allows_tool("delete"));
    server.denied_tools = vec!["fetch".to_string()];
    assert!(!server.allows_tool("fetch"), "deny wins over allow");

    let dir = TempDir::new("mcp-tool-filter");
    let conflicting = dir.file(
        "conflict.json",
        r#"{"mcp":{"servers":[{"name":"bad","command":["srv"],"allowedTools":["search"],"deniedTools":["search"]}]}}"#,
    );
    let config = load(&conflicting);
    assert!(
        config
            .mcp_warnings()
            .iter()
            .any(|line| line.contains("both allowedTools and deniedTools")),
        "{:?}",
        config.mcp_warnings()
    );
    assert!(config.usable_mcp_servers().is_empty());
    let duplicate = load(&dir.file(
        "duplicate.json",
        r#"{"mcp":{"servers":[{"name":"bad","command":["srv"],"deniedTools":["a","a"]}]}}"#,
    ));
    assert!(
        duplicate
            .mcp_warnings()
            .iter()
            .any(|line| line.contains("duplicate tool")),
        "{:?}",
        duplicate.mcp_warnings()
    );
    let good = load(&dir.file(
        "good.json",
        r#"{"mcp":{"servers":[{"name":"ok","command":["srv"],"allowedTools":["search"],"deniedTools":["fetch"]}]}}"#,
    ));
    assert_eq!(good.usable_mcp_servers().len(), 1);
}

#[test]
fn mcp_presets_cover_email_calendar_contacts_with_disjoint_read_and_write_tools() {
    use h_agent_config::{mcp_preset, MCP_PRESETS};
    let categories: Vec<&str> = MCP_PRESETS.iter().map(|preset| preset.category).collect();
    for expected in ["email", "calendar", "contacts"] {
        assert!(
            categories.contains(&expected),
            "missing {expected}: {categories:?}"
        );
    }
    let mut ids = std::collections::BTreeSet::new();
    for preset in MCP_PRESETS {
        assert!(ids.insert(preset.id), "duplicate preset id {}", preset.id);
        assert!(preset.url.starts_with("https://"), "{}", preset.id);
        assert!(!preset.read_tools.is_empty(), "{}", preset.id);
        for read in preset.read_tools {
            assert!(
                !preset.write_tools.contains(read),
                "{} lists {read} as both read and write",
                preset.id
            );
        }
    }
    let gmail = mcp_preset("gws-gmail").expect("gmail preset");
    assert!(gmail.read_tools.contains(&"search_threads"));
    assert!(gmail.read_tools.contains(&"get_message"));
    assert!(gmail.write_tools.contains(&"send_message"));
    assert!(gmail.write_tools.contains(&"create_draft"));
    let calendar = mcp_preset("gws-calendar").expect("calendar preset");
    assert!(calendar.read_tools.contains(&"list_events"));
    assert!(calendar.write_tools.contains(&"create_event"));
    assert!(calendar.write_tools.contains(&"update_event"));
    let contacts = mcp_preset("gws-contacts").expect("contacts preset");
    assert!(contacts.read_tools.contains(&"search_contacts"));
    assert!(contacts.write_tools.is_empty());
    let workiq = mcp_preset("m365-workiq").expect("work iq preset");
    assert_eq!(workiq.url, "https://workiq.svc.cloud.microsoft/mcp");
    assert_eq!(workiq.category, "productivity");
    assert!(workiq.read_tools.contains(&"fetch"));
    assert!(workiq.read_tools.contains(&"search_paths"));
    assert!(workiq.write_tools.contains(&"do_action"));
    assert!(workiq.write_tools.contains(&"create_entity"));
    assert!(!workiq.read_tools.contains(&"do_action"));
    assert!(h_agent_config::mcp_preset("GWS-GMAIL").is_some());
    assert!(h_agent_config::mcp_preset("missing").is_none());
}

#[test]
fn mcp_preset_entries_split_read_only_and_read_write_access() {
    use h_agent_config::{mcp_preset, McpPresetAccess};
    let preset = mcp_preset("gws-calendar").expect("calendar preset");

    let read_only = preset.entry("cal", McpPresetAccess::ReadOnly, "", "", "");
    assert_eq!(read_only.url, preset.url);
    assert_eq!(read_only.read_tools, preset.read_tools());
    assert_eq!(read_only.allowed_tools, preset.read_tools());
    assert_eq!(read_only.denied_tools, preset.write_tools());
    assert!(read_only.allows_tool("list_events"));
    assert!(read_only.is_read_only_tool("list_events"));
    assert!(!read_only.allows_tool("create_event"));
    assert!(
        read_only.oauth.is_some(),
        "authorization is delegated to mcp login"
    );

    let read_write = preset.entry(
        "cal2",
        McpPresetAccess::ReadWrite,
        "https://calendar.example.test/mcp",
        "client-id",
        "client-secret",
    );
    assert_eq!(read_write.url, "https://calendar.example.test/mcp");
    assert!(read_write.allowed_tools.is_empty());
    assert!(read_write.denied_tools.is_empty());
    assert!(read_write.allows_tool("create_event"));
    assert!(read_write.is_read_only_tool("list_events"));
    assert!(!read_write.is_read_only_tool("create_event"));
    let oauth = read_write.oauth.as_ref().expect("oauth");
    assert_eq!(oauth.client_id, "client-id");
    assert_eq!(oauth.client_secret, "client-secret");

    let dir = TempDir::new("mcp-preset-config");
    let path = dir.file(
        "config.json",
        &serde_json::to_string(&serde_json::json!({
            "mcp": {"servers": [read_only, read_write]}
        }))
        .expect("json"),
    );
    load(&path)
        .validate()
        .expect("preset entries are valid config");
}

#[test]
fn mcp_read_tools_are_validated_and_limited_by_exposure_lists() {
    let dir = TempDir::new("mcp-read-tools");
    let good = load(&dir.file(
        "good.json",
        r#"{"mcp":{"servers":[{"name":"mail","url":"https://mcp.example.test/mcp","allowedTools":["search","send"],"readTools":["search"]}]}}"#,
    ));
    good.validate().expect("read tool is allowed");
    assert!(good.mcp.servers[0].is_read_only_tool("search"));
    assert!(!good.mcp.servers[0].is_read_only_tool("send"));

    let denied = load(&dir.file(
        "denied.json",
        r#"{"mcp":{"servers":[{"name":"mail","url":"https://mcp.example.test/mcp","deniedTools":["search"],"readTools":["search"]}]}}"#,
    ));
    assert!(
        denied
            .mcp_warnings()
            .iter()
            .any(|line| line.contains("both readTools and deniedTools")),
        "{:?}",
        denied.mcp_warnings()
    );
    assert!(denied.usable_mcp_servers().is_empty());

    let outside = load(&dir.file(
        "outside.json",
        r#"{"mcp":{"servers":[{"name":"mail","url":"https://mcp.example.test/mcp","allowedTools":["search"],"readTools":["send"]}]}}"#,
    ));
    outside
        .validate()
        .expect("a read classification on a hidden tool is ignored, not invalid");
    assert!(outside.mcp.servers[0].allows_tool("search"));
    assert!(!outside.mcp.servers[0].allows_tool("send"));

    let duplicate = load(&dir.file(
        "duplicate.json",
        r#"{"mcp":{"servers":[{"name":"mail","url":"https://mcp.example.test/mcp","readTools":["search","search"]}]}}"#,
    ));
    assert!(
        duplicate
            .mcp_warnings()
            .iter()
            .any(|line| line.contains("readTools contains duplicate tool")),
        "{:?}",
        duplicate.mcp_warnings()
    );
}

#[test]
fn mcp_oauth_is_opt_in_and_rejects_plain_http_off_loopback() {
    let dir = TempDir::new("mcp-oauth");
    let good = dir.file(
        "good.json",
        r#"{
            "mcp": {"servers": [{
                "name": "remote",
                "url": "https://mcp.example.test/mcp",
                "oauth": {"clientId": "client", "scopes": ["mcp.read"]}
            }]}
        }"#,
    );
    let config = load(&good);
    config.validate().expect("explicit HTTPS OAuth is valid");
    let server = &config.mcp.servers[0];
    assert!(server.oauth.as_ref().expect("oauth").is_configured());

    let discovery = dir.file(
        "discovery.json",
        r#"{"mcp":{"servers":[{"name":"remote","url":"https://mcp.example.test/mcp","oauth":{}}]}}"#,
    );
    let config = load(&discovery);
    config
        .validate()
        .expect("an empty object requests discovery");
    assert!(!config.mcp.servers[0]
        .oauth
        .as_ref()
        .expect("oauth")
        .is_configured());

    let plain = dir.file(
        "plain.json",
        r#"{"mcp":{"servers":[{"name":"remote","url":"https://mcp.example.test/mcp","oauth":{"tokenUrl":"http://mcp.example.test/token"}}]}}"#,
    );
    let err = load(&plain)
        .validate()
        .expect_err("a token over plain HTTP is refused off loopback");
    assert!(format!("{err}").contains("oauth.tokenUrl must be HTTPS"));

    let stdio = dir.file(
        "stdio.json",
        r#"{"mcp":{"servers":[{"name":"local","command":["server"],"oauth":{}}]}}"#,
    );
    let err = load(&stdio)
        .validate()
        .expect_err("OAuth is an HTTP transport feature");
    assert!(format!("{err}").contains("only supported for transport"));
}

#[test]
fn empty_data_dir_falls_back_to_the_default() {
    let dir = TempDir::new("empty-data");
    let path = dir.file("config.json", r#"{"dataDir": ""}"#);
    let config = load(&path);
    assert!(!config.data_dir.is_empty());
}

#[test]
fn ensure_data_dir_creates_it_and_leaves_no_probe_behind() {
    let dir = TempDir::new("ensure-data");
    let data = dir.path.join("nested").join("data");
    let config = Config {
        data_dir: data.to_string_lossy().into_owned(),
        ..Config::defaults()
    };
    config.ensure_data_dir().expect("writable temp dir");
    assert!(data.is_dir());
    assert!(
        !data.join(".write-probe").exists(),
        "the write probe must be removed"
    );
}

#[test]
fn serialization_uses_the_go_json_names() {
    let config = Config::defaults();
    let value = serde_json::to_value(&config).expect("config serializes");
    let object = value.as_object().expect("object");
    for key in [
        "profile", "model", "dataDir", "sandbox", "debug", "mcp", "skills", "subagent",
    ] {
        assert!(object.contains_key(key), "missing key {key}");
    }
    assert!(!object.contains_key("data_dir"));
}

#[test]
fn ca_file_parses_from_config_json() {
    let dir = TempDir::new("ca-file");
    let path = dir.file("config.json", r#"{"caFile": "/etc/h/private-ca.pem"}"#);
    let config = load(&path);
    assert_eq!(config.ca_file.as_deref(), Some("/etc/h/private-ca.pem"));

    // The key round-trips under its Go/JSON name.
    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(value["caFile"], "/etc/h/private-ca.pem");
}

#[test]
fn ca_file_is_omitted_from_json_when_absent() {
    let config = Config::defaults();
    assert!(config.ca_file.is_none());
    let value = serde_json::to_value(&config).expect("config serializes");
    let object = value.as_object().expect("object");
    assert!(
        !object.contains_key("caFile"),
        "an unset caFile must not serialize"
    );
}

#[test]
fn provider_parses_from_config_json_and_round_trips() {
    let dir = TempDir::new("provider");
    let path = dir.file("config.json", r#"{"provider": "anthropic"}"#);
    let config = load(&path);
    assert_eq!(config.provider, "anthropic");
    config.validate().expect("anthropic is a known dialect");

    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(value["provider"], "anthropic");
}

#[test]
fn an_unknown_provider_is_rejected_at_load_time() {
    let dir = TempDir::new("provider-typo");
    let path = dir.file("config.json", r#"{"provider": "anthropik"}"#);
    let config = load(&path);
    let error = config.validate().expect_err("a typo must not fall back");
    assert!(
        error.message().contains("invalid provider"),
        "unexpected error: {}",
        error.message()
    );
}

#[test]
fn an_absent_provider_keeps_the_environment_fallback() {
    let config = Config::defaults();
    assert!(config.provider.is_empty());
}

#[test]
fn duckduckgo_search_needs_no_endpoint_and_is_valid() {
    let dir = TempDir::new("search-ddg");
    let path = dir.file("config.json", r#"{"search": {"provider": "duckduckgo"}}"#);
    let config = load(&path);
    assert_eq!(config.search.provider, "duckduckgo");
    config
        .validate()
        .expect("the built-in provider needs no endpoint");

    // A bare, explicitly present section selects the built-in provider; an
    // absent section means the tool stays absent.
    let bare = load(&dir.file("bare.json", r#"{"search": {}}"#));
    assert_eq!(bare.search.provider, "duckduckgo");
    bare.validate().expect("a bare section is valid");
    assert!(!Config::defaults().search.provider.eq("duckduckgo"));

    let bing = load(&dir.file("bing.json", r#"{"search": {"provider": "bing"}}"#));
    assert_eq!(bing.search.provider, "bing");
    bing.validate()
        .expect("the Bing provider needs no endpoint");
}

#[test]
fn a_json_search_provider_without_an_endpoint_is_refused() {
    let dir = TempDir::new("search-json-no-endpoint");
    let path = dir.file("config.json", r#"{"search": {"provider": "json"}}"#);
    let config = load(&path);
    let error = config
        .validate()
        .expect_err("a JSON search needs an endpoint");
    assert!(
        error.message().contains("search.endpoint is empty"),
        "unexpected error: {}",
        error.message()
    );
}

#[test]
fn an_unknown_search_provider_is_refused() {
    let dir = TempDir::new("search-typo");
    let path = dir.file("config.json", r#"{"search": {"provider": "ddg-html"}}"#);
    let config = load(&path);
    let error = config.validate().expect_err("a typo must not fall back");
    assert!(
        error.message().contains("invalid search.provider"),
        "unexpected error: {}",
        error.message()
    );
}

#[test]
fn search_fallbacks_parse_and_keep_per_backend_settings() {
    let dir = TempDir::new("search-fallbacks");
    let path = dir.file(
        "config.json",
        r#"{"search": {"provider": "duckduckgo", "fallbacks": [
            {"provider": "bing"},
            {"provider": "json", "endpoint": "https://search.example/api", "key": "k2"}
        ]}}"#,
    );
    let config = load(&path);
    config.validate().expect("valid fallbacks pass validation");
    assert_eq!(config.search.fallbacks.len(), 2);
    assert_eq!(config.search.fallbacks[0].provider, "bing");
    assert!(config.search.fallbacks[0].endpoint.is_empty());
    assert_eq!(config.search.fallbacks[1].provider, "json");
    assert_eq!(
        config.search.fallbacks[1].endpoint,
        "https://search.example/api"
    );
    assert_eq!(config.search.fallbacks[1].key, "k2");
}

#[test]
fn invalid_search_fallbacks_are_refused_with_their_index() {
    let dir = TempDir::new("search-fallbacks-invalid");
    let typo = load(&dir.file(
        "typo.json",
        r#"{"search": {"provider": "bing", "fallbacks": [{"provider": "ddg-html"}]}}"#,
    ));
    let error = typo.validate().expect_err("unknown fallback provider");
    assert!(
        error.message().contains("search.fallbacks[0].provider"),
        "unexpected error: {}",
        error.message()
    );

    let no_endpoint = load(&dir.file(
        "no-endpoint.json",
        r#"{"search": {"provider": "bing", "fallbacks": [{"provider": "json"}]}}"#,
    ));
    let error = no_endpoint
        .validate()
        .expect_err("JSON fallback needs endpoint");
    assert!(
        error
            .message()
            .contains("search.fallbacks[0].endpoint is empty"),
        "unexpected error: {}",
        error.message()
    );

    let empty = load(&dir.file(
        "empty.json",
        r#"{"search": {"provider": "bing", "fallbacks": [{}]}}"#,
    ));
    let error = empty.validate().expect_err("empty fallback is refused");
    assert!(
        error
            .message()
            .contains("search.fallbacks[0].provider is empty"),
        "unexpected error: {}",
        error.message()
    );

    let too_many = load(&dir.file(
        "too-many.json",
        r#"{"search": {"provider": "bing", "fallbacks": [
            {"provider": "bing"}, {"provider": "bing"}, {"provider": "bing"},
            {"provider": "bing"}, {"provider": "bing"}
        ]}}"#,
    ));
    let error = too_many.validate().expect_err("fallbacks are bounded");
    assert!(
        error.message().contains("maximum is 4"),
        "unexpected error: {}",
        error.message()
    );
}

// ---------------------------------------------------------------------------
// sandboxAccess.network
// ---------------------------------------------------------------------------

#[test]
fn sandbox_network_is_absent_by_default_and_reads_as_false() {
    // Absent must mean "no outbound sockets": the sandbox's own default is
    // `allow_net = false`, and a config file nobody edited must not widen it.
    let dir = TempDir::new("net-absent");
    let config = load(&dir.file("config.json", r#"{"profile": "default"}"#));
    assert!(
        config.sandbox_access.network.is_none(),
        "absent stays absent"
    );
    assert!(!config.sandbox_allow_net(), "absent reads as false");

    // And an untouched defaults() object is the same answer.
    assert!(!Config::defaults().sandbox_allow_net());
}

#[test]
fn explicit_false_is_kept_distinct_from_absent() {
    // The whole reason `network` is an Option in both the struct and the raw
    // form: an operator who wrote `false` must still be reported as having
    // written it, so the day a permissive default appears it does not win.
    let dir = TempDir::new("net-explicit-false");
    let path = dir.file(
        "config.json",
        r#"{"sandboxAccess": {"network": false, "read": ["/tmp"]}}"#,
    );
    let config = load(&path);
    assert_eq!(config.sandbox_access.network, Some(false));
    assert!(!config.sandbox_allow_net());
    // The sibling members are unaffected: one member's presence must not reset
    // the others.
    assert_eq!(config.sandbox_access.read, Some(vec!["/tmp".to_string()]));
    assert!(
        config.sandbox_access.write.is_none(),
        "write was not mentioned"
    );
}

#[test]
fn explicit_true_turns_the_network_on_and_round_trips() {
    let dir = TempDir::new("net-explicit-true");
    let path = dir.file("config.json", r#"{"sandboxAccess": {"network": true}}"#);
    let config = load(&path);
    assert_eq!(config.sandbox_access.network, Some(true));
    assert!(config.sandbox_allow_net());
    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(
        value["sandboxAccess"]["network"], true,
        "network must round-trip under its camelCase name"
    );
}

#[test]
fn an_absent_network_is_omitted_from_json() {
    let config = Config::defaults();
    let value = serde_json::to_value(&config).expect("config serializes");
    let object = value
        .get("sandboxAccess")
        .and_then(|access| access.as_object())
        .expect("sandboxAccess object");
    assert!(
        !object.contains_key("network"),
        "an unstated network must not serialize as a value: {value}"
    );
}

#[test]
fn an_explicitly_empty_sandbox_access_object_keeps_the_other_members_alone() {
    // Forward compatibility: `{"sandboxAccess": {}}` is what a fresh file has,
    // and it must not erase the path defaults or silently enable the network.
    let dir = TempDir::new("net-empty-object");
    let config = load(&dir.file("config.json", r#"{"sandboxAccess": {}}"#));
    assert!(config.sandbox_access.read.is_none());
    assert!(config.sandbox_access.write.is_none());
    assert!(config.sandbox_access.network.is_none());
    assert!(!config.sandbox_allow_net());
}

// ---------------------------------------------------------------------------
// sandboxAccess resource ceilings and network allowlist
// ---------------------------------------------------------------------------

#[test]
fn sandbox_resource_ceilings_default_to_absent_and_round_trip() {
    let dir = TempDir::new("resource-defaults");
    let config = load(&dir.file("config.json", r#"{"sandboxAccess": {}}"#));
    assert!(config.sandbox_access.memory_max_mb.is_none());
    assert!(config.sandbox_access.pids_max.is_none());
    assert!(config.sandbox_access.cpu_max.is_none());
    assert!(config.sandbox_access.net_allowlist.is_none());

    let config = load(&dir.file(
        "limits.json",
        r#"{"sandboxAccess": {"memoryMaxMb": 2048, "pidsMax": 128, "cpuMax": "50000 100000", "network": true, "netAllowlist": ["api.example.com", "*.trusted.test"]}}"#,
    ));
    assert_eq!(config.sandbox_access.memory_max_mb, Some(2048));
    assert_eq!(config.sandbox_access.pids_max, Some(128));
    assert_eq!(
        config.sandbox_access.cpu_max.as_deref(),
        Some("50000 100000")
    );
    assert_eq!(
        config.sandbox_access.net_allowlist.as_deref(),
        Some(["api.example.com".to_string(), "*.trusted.test".to_string()].as_slice())
    );
    assert!(config.validate().is_ok());
    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(value["sandboxAccess"]["memoryMaxMb"], 2048);
    assert_eq!(value["sandboxAccess"]["pidsMax"], 128);
    assert_eq!(value["sandboxAccess"]["cpuMax"], "50000 100000");
    assert_eq!(value["sandboxAccess"]["netAllowlist"][0], "api.example.com");
}

#[test]
fn zero_is_an_explicit_uncapped_ceiling_not_absent() {
    // The merge rule distinguishes "unset" (`None`, keep the default) from an
    // explicit zero, which `grants::apply_to_spec` translates into "no limit".
    let dir = TempDir::new("resource-zero");
    let config = load(&dir.file(
        "config.json",
        r#"{"sandboxAccess": {"memoryMaxMb": 0, "pidsMax": 0, "cpuMax": "max"}}"#,
    ));
    assert_eq!(config.sandbox_access.memory_max_mb, Some(0));
    assert_eq!(config.sandbox_access.pids_max, Some(0));
    assert_eq!(config.sandbox_access.cpu_max.as_deref(), Some("max"));
    assert!(config.validate().is_ok());
}

#[test]
fn a_net_allowlist_without_the_network_switch_is_refused() {
    let dir = TempDir::new("allowlist-without-network");
    let config = load(&dir.file(
        "config.json",
        r#"{"sandboxAccess": {"netAllowlist": ["api.example.com"]}}"#,
    ));
    let error = config.validate().expect_err("contradictory config");
    assert_eq!(error.kind(), ErrorKind::Invalid);
    assert!(
        error.message().contains("netAllowlist") && error.message().contains("network: true"),
        "unexpected error: {}",
        error.message()
    );

    // An empty list is harmless: it means "no allowlist", not "an allowlist
    // that cannot be used".
    let config = load(&dir.file("empty.json", r#"{"sandboxAccess": {"netAllowlist": []}}"#));
    assert!(config.validate().is_ok());
}

// ---------------------------------------------------------------------------
// subagent.maxActive
// ---------------------------------------------------------------------------

#[test]
fn subagent_and_team_defaults_are_the_conservative_product_limits() {
    let config = Config::defaults();
    assert_eq!(config.subagent.max_depth, 2);
    assert_eq!(config.subagent.max_active, 1);
    assert_eq!(config.team.max_parallel, 4);
    config.validate().expect("product defaults validate");

    // Non-zero defaults are written out, while explicit zero remains as zero
    // so a saved config cannot turn "off" back into "default" on reload.
    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(value["subagent"]["maxDepth"], 2);
    assert_eq!(value["subagent"]["maxActive"], 1);
    assert_eq!(value["team"]["maxParallel"], 4);
}

#[test]
fn explicit_zero_for_subagent_and_team_round_trips() {
    let dir = TempDir::new("subagent-team-zero");
    let path = dir.file(
        "config.json",
        r#"{"subagent": {"maxDepth": 0, "maxActive": 0}, "team": {"maxParallel": 0}}"#,
    );
    let config = load(&path);
    assert_eq!(config.subagent.max_depth, 0);
    assert_eq!(config.subagent.max_active, 0);
    assert_eq!(config.team.max_parallel, 0);
    config.validate().expect("zero is allowed");

    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(value["subagent"]["maxDepth"], 0);
    assert_eq!(value["subagent"]["maxActive"], 0);
    assert_eq!(value["team"]["maxParallel"], 0);

    let again = dir.file("again.json", &value.to_string());
    let reloaded = load(&again);
    assert_eq!(reloaded.subagent.max_depth, 0);
    assert_eq!(reloaded.subagent.max_active, 0);
    assert_eq!(reloaded.team.max_parallel, 0);
}

#[test]
fn subagent_max_active_reads_from_json_and_round_trips() {
    let dir = TempDir::new("subagent-max-active");
    let path = dir.file("config.json", r#"{"subagent": {"maxActive": 4}}"#);
    let config = load(&path);
    assert_eq!(config.subagent.max_active, 4);
    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(
        value["subagent"]["maxActive"], 4,
        "maxActive must round-trip under its camelCase name"
    );
}

#[test]
fn a_negative_subagent_max_active_is_a_typed_error() {
    // A negative pool size has no meaning; refusing it at validate time beats
    // silently reading it as zero (which would mean "the package default").
    let dir = TempDir::new("subagent-max-active-negative");
    let path = dir.file("config.json", r#"{"subagent": {"maxActive": -1}}"#);
    let config = load(&path);
    let err = config
        .validate()
        .expect_err("negative maxActive must be refused");
    assert_eq!(err.kind(), ErrorKind::Invalid);
    assert!(
        err.message().contains("subagent.maxActive"),
        "message names the key: {}",
        err.message()
    );
    assert!(
        err.message().contains("negative"),
        "message says why: {}",
        err.message()
    );
}

/// A named backend is the operator saying "this child leaves the process". The
/// entry has to survive a write/read cycle with its arguments intact, or a
/// provider would be spawned with the wrong command line.
#[test]
fn subagent_providers_round_trip_with_their_arguments() {
    let dir = TempDir::new("subagent-providers");
    let path = dir.file(
        "config.json",
        r#"{
            "subagent": {
                "backend": "sandboxed",
                "providers": [
                    {"name": "sandboxed", "program": "h-agent", "args": ["subagent", "worker"], "timeoutSecs": 900}
                ]
            }
        }"#,
    );
    let cfg = load(&path);
    assert_eq!(cfg.subagent.backend, "sandboxed");
    assert_eq!(cfg.subagent.providers.len(), 1);
    let entry = &cfg.subagent.providers[0];
    assert_eq!(entry.name, "sandboxed");
    assert_eq!(entry.program, "h-agent");
    assert_eq!(
        entry.args,
        vec!["subagent".to_string(), "worker".to_string()]
    );
    assert_eq!(entry.timeout_secs, 900);

    // The names on disk are the Go-shaped ones, because that is what an operator
    // editing the file sees.
    let json = serde_json::to_value(&cfg).expect("serialises");
    let provider = &json["subagent"]["providers"][0];
    assert_eq!(provider["name"], "sandboxed");
    assert_eq!(provider["timeoutSecs"], 900);
}

#[test]
fn lsp_servers_are_parsed_and_a_missing_program_is_reported_not_registered() {
    let dir = TempDir::new("lsp");
    let command = std::env::current_exe()
        .expect("current exe")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let path = dir.file(
        "config.json",
        &format!(
            r#"{{"lsp": {{"servers": [
                {{"name": "local", "language": "rust", "command": "{command}", "extensions": ["rs"]}},
                {{"name": "ghost", "language": "rust", "command": "agent-definitely-not-here", "extensions": ["rs"]}}
            ]}}}}"#
        ),
    );
    let cfg = load(&path);
    assert_eq!(cfg.lsp.servers.len(), 2);
    let usable = cfg.usable_lsp_servers();
    assert_eq!(usable.len(), 1, "{:?}", cfg.lsp_warnings());
    assert_eq!(usable[0].name, "local");
    let warnings = cfg.lsp_warnings();
    assert!(
        warnings.iter().any(|warning| warning.contains("ghost")),
        "{warnings:?}"
    );
}

/// A default backend that names nothing registered would route every child to a
/// name that no one answers. Refusing at load time means the operator finds out
/// before the first delegation, not after.
#[test]
fn a_default_backend_that_is_not_registered_is_refused() {
    let dir = TempDir::new("subagent-backend-missing");
    let path = dir.file("config.json", r#"{"subagent": {"backend": "ghost"}}"#);
    let cfg = load(&path);
    let err = cfg
        .validate()
        .expect_err("an unregistered default is a config error");
    assert!(
        err.message().contains("not in subagent.providers"),
        "{}",
        err.message()
    );
}

/// Two providers with one name make "which one ran my child" depend on
/// registration order, which is not a property anyone can debug.
#[test]
fn duplicate_provider_names_are_refused() {
    let dir = TempDir::new("subagent-providers-dup");
    let path = dir.file(
        "config.json",
        r#"{"subagent": {"providers": [
            {"name": "a", "program": "h-agent"},
            {"name": "a", "program": "other"}
        ]}}"#,
    );
    let cfg = load(&path);
    let err = cfg
        .validate()
        .expect_err("a duplicate name is a config error");
    assert!(err.message().contains("twice"), "{}", err.message());
}

/// An entry with a name but no program is a typo that would otherwise read as
/// "configured" while nothing is.
#[test]
fn a_provider_without_a_program_is_refused() {
    let dir = TempDir::new("subagent-providers-empty");
    let path = dir.file(
        "config.json",
        r#"{"subagent": {"providers": [{"name": "a"}]}}"#,
    );
    let cfg = load(&path);
    let err = cfg
        .validate()
        .expect_err("a nameless program is a config error");
    assert!(
        err.message().contains("name and program"),
        "{}",
        err.message()
    );
}

/// Absent providers and an absent default mean the in-process path, and neither
/// is written back into a config file that did not have them.
#[test]
fn no_providers_configured_stays_off_the_disk() {
    let dir = TempDir::new("subagent-providers-absent");
    let path = dir.file("config.json", r#"{"model": "m"}"#);
    let cfg = load(&path);
    assert!(cfg.subagent.providers.is_empty());
    assert_eq!(cfg.subagent.backend, "");
    let json = serde_json::to_value(&cfg).expect("serialises");
    assert!(
        json["subagent"].get("providers").is_none(),
        "an unset list must not be written back: {json}"
    );
    assert!(json["subagent"].get("backend").is_none());
}

// ---------------------------------------------------------------------------
// web resident-host capacity
// ---------------------------------------------------------------------------

#[test]
fn web_capacity_defaults_are_bounded_but_generous() {
    let config = Config::defaults();
    assert_eq!(config.web.max_resident_sessions, 64);
    assert_eq!(config.web.resident_idle_secs, 1800);
    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(value["web"]["maxResidentSessions"], 64);
    assert_eq!(value["web"]["residentIdleSecs"], 1800);
}

/// Zero is the documented "no limit" value, not a typo: a desktop operator
/// may want every session warm. The loader must preserve it rather than
/// treating it as absent and restoring the default.
#[test]
fn web_capacity_zero_means_unbounded_not_default() {
    let dir = TempDir::new("web-zero");
    let path = dir.file(
        "config.json",
        r#"{"web": {"maxResidentSessions": 0, "residentIdleSecs": 60}}"#,
    );
    let config = load(&path);
    assert_eq!(config.web.max_resident_sessions, 0);
    assert_eq!(config.web.resident_idle_secs, 60);
    let value = serde_json::to_value(&config).expect("config serializes");
    assert_eq!(value["web"]["maxResidentSessions"], 0);
}

/// An old config with no `web` object, and an explicitly empty one, both keep
/// the bounded defaults. Forward compatibility is a stated promise of this
/// loader; a new section must not change what an untouched file does.
#[test]
fn an_absent_or_empty_web_object_keeps_the_defaults() {
    let dir = TempDir::new("web-absent");
    let path = dir.file("config.json", r#"{"model": "m"}"#);
    let config = load(&path);
    assert_eq!(config.web.max_resident_sessions, 64);
    assert_eq!(config.web.resident_idle_secs, 1800);

    let path = dir.file("config.json", r#"{"web": {}}"#);
    let config = load(&path);
    assert_eq!(config.web.max_resident_sessions, 64);
    assert_eq!(config.web.resident_idle_secs, 1800);
}
#[test]
fn a_cache_declaration_is_read_and_the_trim_is_off_by_default() {
    let dir = TempDir::new("cache-section");
    let path = dir.file(
        "config.json",
        r#"{"cache":{"providers":[{"host":"gateway.example.com","mode":"explicit","scope":"account","ttlMs":300000,"staticPrefix":true,"allowsHistoryRewrite":true}],"prune":{"enabled":true,"keepRecent":2,"maxOutputBytes":1024}}}"#,
    );
    let config = load(&path);
    config
        .validate()
        .expect("a well-formed declaration is valid");
    let decl = &config.cache.providers[0];
    assert_eq!(decl.host, "gateway.example.com");
    assert_eq!(decl.mode, h_agent_config::CACHE_MODE_EXPLICIT);
    assert_eq!(decl.ttl_ms, Some(300_000));
    assert!(decl.allows_history_rewrite);
    assert!(config.cache.prune.enabled);
    assert_eq!(config.cache.prune.keep_recent, 2);

    // No section at all: a trim nobody asked for must stay off, and the policy
    // lookup keeps using the built-in table.
    let plain = load(&dir.file("plain.json", "{}"));
    assert!(plain.cache.providers.is_empty());
    assert!(!plain.cache.prune.enabled);
    assert_eq!(plain.cache.prune.max_output_bytes, 2048);
}

#[test]
fn a_cache_declaration_typo_is_refused_instead_of_silently_downgraded() {
    let dir = TempDir::new("cache-typo");
    let path = dir.file(
        "config.json",
        r#"{"cache":{"providers":[{"host":"gateway.example.com","mode":"auto"}]}}"#,
    );
    let err = load(&path).validate().expect_err("auto is not a mode");
    assert_eq!(err.kind(), ErrorKind::Invalid);
    assert!(
        err.message()
            .contains("not one of automatic|explicit|unknown"),
        "{}",
        err.message()
    );
}

#[test]
fn two_declarations_for_one_host_and_a_zero_byte_cap_are_both_refused() {
    let dir = TempDir::new("cache-dupes");
    let twice = dir.file(
        "twice.json",
        r#"{"cache":{"providers":[{"host":"a.example"},{"host":"A.Example"}]}}"#,
    );
    let err = load(&twice).validate().expect_err("one host, one row");
    assert!(err.message().contains("twice"), "{}", err.message());

    let zero = dir.file(
        "zero.json",
        r#"{"cache":{"prune":{"enabled":true,"maxOutputBytes":0}}}"#,
    );
    let err = load(&zero)
        .validate()
        .expect_err("a zero cap trims nothing");
    assert!(
        err.message().contains("maxOutputBytes"),
        "{}",
        err.message()
    );
}

#[test]
fn base_url_reads_from_config_json_and_round_trips() {
    let dir = TempDir::new("base-url");
    let cfg = load(&dir.file("config.json", r#"{"baseUrl":"https://gateway.example/v1"}"#));
    assert_eq!(cfg.base_url, "https://gateway.example/v1");
}

#[test]
fn oauth_is_off_until_a_client_id_is_present() {
    let dir = TempDir::new("oauth-default");
    let plain = load(&dir.file("plain.json", "{}"));
    assert!(!plain.oauth.is_configured());
    plain.validate().expect("empty oauth is valid");

    let valid = load(&dir.file(
        "valid.json",
        r#"{"oauth":{"clientId":"client-1","tokenUrl":"https://id.example/token","deviceAuthorizationUrl":"https://id.example/device","scope":"read write","tokenFile":"auth/token.json"}}"#,
    ));
    valid.validate().expect("a complete device client is valid");
    assert!(valid.oauth.is_configured());
    assert_eq!(valid.oauth.scope, "read write");
}

#[test]
fn oauth_refuses_a_partial_client_and_plain_http_off_loopback() {
    let dir = TempDir::new("oauth-partial");
    let no_client = load(&dir.file(
        "no-client.json",
        r#"{"oauth":{"tokenUrl":"https://id.example/token","deviceAuthorizationUrl":"https://id.example/device"}}"#,
    ));
    let err = no_client.validate().expect_err("client id is required");
    assert!(err.message().contains("clientId"), "{}", err.message());

    let plain_http = load(&dir.file(
        "http.json",
        r#"{"oauth":{"clientId":"client-1","tokenUrl":"http://id.example/token","deviceAuthorizationUrl":"http://id.example/device"}}"#,
    ));
    let err = plain_http.validate().expect_err("token over HTTP leaks");
    assert!(err.message().contains("HTTPS"), "{}", err.message());

    let no_flow = load(&dir.file(
        "no-flow.json",
        r#"{"oauth":{"clientId":"client-1","tokenUrl":"https://id.example/token"}}"#,
    ));
    let err = no_flow.validate().expect_err("one flow is required");
    assert!(
        err.message().contains("deviceAuthorizationUrl"),
        "{}",
        err.message()
    );
}

#[test]
fn verify_after_edit_is_opt_in_and_validates_its_group() {
    let dir = TempDir::new("verify");
    let default = load(&dir.file("default.json", "{}"));
    assert!(!default.verify.after_edit);
    assert_eq!(default.verify.only, "test");

    let enabled = load(&dir.file(
        "enabled.json",
        r#"{"verify":{"afterEdit":true,"only":"lint"}}"#,
    ));
    assert!(enabled.verify.after_edit);
    assert_eq!(enabled.verify.only, "lint");
    assert!(enabled.validate().is_ok());

    let bad = load(&dir.file(
        "bad.json",
        r#"{"verify":{"afterEdit":true,"only":"deploy"}}"#,
    ));
    let err = bad.validate().expect_err("unknown verify group");
    assert!(err.message().contains("verify.only"), "{}", err.message());
}

#[test]
fn memory_embedding_is_opt_in_and_requires_both_halves() {
    let dir = TempDir::new("memory-embedding");
    let absent = load(&dir.file("absent.json", "{}"));
    assert!(!absent.memory.embedding.is_enabled());
    assert!(absent.validate().is_ok());

    let enabled = load(&dir.file(
        "enabled.json",
        r#"{"memory":{"embedding":{
            "endpoint":"https://api.example/v1/embeddings",
            "model":"text-embedding-test",
            "apiKeyEnv":"MEMORY_KEY",
            "timeoutSecs":5,
            "maxEntries":16
        }}}"#,
    ));
    assert!(enabled.memory.embedding.is_enabled());
    assert_eq!(enabled.memory.embedding.timeout_secs, 5);
    assert_eq!(enabled.memory.embedding.max_entries, 16);
    assert!(enabled.validate().is_ok());
    let json = serde_json::to_value(&enabled).expect("serialises");
    let embedding = &json["memory"]["embedding"];
    assert_eq!(embedding["apiKeyEnv"], "MEMORY_KEY");
    assert_eq!(embedding["timeoutSecs"], 5);
    assert_eq!(embedding["maxEntries"], 16);

    let half = load(&dir.file(
        "half.json",
        r#"{"memory":{"embedding":{"endpoint":"https://api.example/v1/embeddings"}}}"#,
    ));
    let error = half
        .validate()
        .expect_err("an endpoint without a model is a typo");
    assert!(
        error.message().contains("memory.embedding"),
        "{}",
        error.message()
    );
}

#[test]
fn fallback_routes_are_ordered_named_and_validated() {
    let dir = TempDir::new("fallback");
    let good = load(&dir.file(
        "good.json",
        r#"{"fallback":[
            {"name":"backup","provider":"anthropic","model":"claude-x","baseUrl":"https://api.example/v1","apiKeyEnv":"BACKUP_KEY"}
        ]}"#,
    ));
    assert_eq!(good.fallback.len(), 1);
    assert_eq!(good.fallback[0].name, "backup");
    assert!(good.validate().is_ok());

    let unnamed = load(&dir.file("unnamed.json", r#"{"fallback":[{"name":""}]}"#));
    let err = unnamed.validate().expect_err("a route needs a name");
    assert!(err.message().contains("name"), "{}", err.message());

    let duplicate = load(&dir.file(
        "duplicate.json",
        r#"{"fallback":[{"name":"a"},{"name":"A"}]}"#,
    ));
    let err = duplicate.validate().expect_err("names must be unique");
    assert!(err.message().contains("twice"), "{}", err.message());

    let plain_http = load(&dir.file(
        "http.json",
        r#"{"fallback":[{"name":"a","baseUrl":"http://api.example/v1"}]}"#,
    ));
    let err = plain_http
        .validate()
        .expect_err("a key must not travel over plain HTTP");
    assert!(err.message().contains("https"), "{}", err.message());
}

#[test]
fn a_custom_provider_round_trips_and_can_be_the_current_line() {
    let dir = TempDir::new("custom-provider");
    let config = load(&dir.file(
        "config.json",
        r#"{
            "provider": "company-gateway",
            "model": "deepseek-chat",
            "customProviders": [{
                "id": "company-gateway",
                "label": "公司网关",
                "api": "openai",
                "baseUrl": "https://gateway.example.com/v1",
                "apiKeyEnv": "COMPANY_LLM_KEY",
                "models": [
                    {"id": "deepseek-chat", "name": "DeepSeek Chat"},
                    {"id": "deepseek-reasoner"}
                ]
            }]
        }"#,
    ));
    config
        .validate()
        .expect("a complete custom provider validates");
    let custom = config
        .custom_provider("company-gateway")
        .expect("the row is addressable by id");
    assert_eq!(custom.label, "公司网关");
    assert_eq!(
        config.custom_provider_api("company-gateway"),
        Some("openai")
    );
    assert_eq!(custom.models.len(), 2);
    assert_eq!(custom.models[1].name, "");
    assert_eq!(config.provider, "company-gateway");
}

#[test]
fn a_custom_provider_is_validated_before_it_can_reach_the_wire() {
    let dir = TempDir::new("custom-invalid");
    let base = r#"{"customProviders":[{
        "id":"company-gateway",
        "label":"公司网关",
        "api":"openai",
        "baseUrl":"https://gateway.example.com/v1",
        "apiKeyEnv":"COMPANY_LLM_KEY",
        "models":[{"id":"m"}]
    }]}"#;
    assert!(load(&dir.file("ok.json", base)).validate().is_ok());

    let upper = base.replace("company-gateway", "Company-Gateway");
    let err = load(&dir.file("upper.json", &upper))
        .validate()
        .expect_err("an id is lowercase by contract");
    assert!(err.message().contains("lowercase"), "{}", err.message());

    let collision = base.replace("company-gateway", "anthropic");
    let err = load(&dir.file("collision.json", &collision))
        .validate()
        .expect_err("a custom id cannot shadow a built-in line");
    assert!(err.message().contains("collides"), "{}", err.message());

    let protocol_collision = base.replace("company-gateway", "openai-compatible");
    let err = load(&dir.file("protocol-collision.json", &protocol_collision))
        .validate()
        .expect_err("a custom id cannot shadow a protocol name either");
    assert!(err.message().contains("collides"), "{}", err.message());

    let no_models = base.replace(r#""models":[{"id":"m"}]"#, r#""models":[]"#);
    let err = load(&dir.file("no-models.json", &no_models))
        .validate()
        .expect_err("a platform needs at least one model");
    assert!(
        err.message().contains("at least one model"),
        "{}",
        err.message()
    );

    let plain_http = base.replace(
        "https://gateway.example.com/v1",
        "http://gateway.example.com/v1",
    );
    let err = load(&dir.file("plain-http.json", &plain_http))
        .validate()
        .expect_err("a key must not travel over plain HTTP");
    assert!(err.message().contains("https"), "{}", err.message());

    let bad_env = base.replace("COMPANY_LLM_KEY", "COMPANY-LLM-KEY");
    let err = load(&dir.file("bad-env.json", &bad_env))
        .validate()
        .expect_err("an environment name is not a free string");
    assert!(err.message().contains("environment"), "{}", err.message());
}

#[test]
fn model_defaults_round_trip_and_match_exactly() {
    let dir = TempDir::new("model-defaults");
    let path = dir.file(
        "config.json",
        r#"{
            "modelDefaults": [
                {"model": "alpha", "temperature": 0.4, "topP": 0.9, "maxOutputTokens": 4096, "reasoningEffort": "high"},
                {"model": "beta", "temperature": 1.0}
            ]
        }"#,
    );
    let config = load(&path);
    config.validate().expect("saved defaults are valid");

    let alpha = config.model_defaults_for("alpha").expect("alpha row");
    assert_eq!(alpha.temperature, Some(0.4));
    assert_eq!(alpha.top_p, Some(0.9));
    assert_eq!(alpha.max_output_tokens, 4096);
    assert_eq!(alpha.reasoning_effort, "high");
    assert!(config.model_defaults_for("alp").is_none());
    assert_eq!(config.max_output_tokens_for("alpha"), 4096);
    assert_eq!(config.max_output_tokens_for("missing"), 0);

    let encoded = serde_json::to_value(&config).expect("encode");
    assert_eq!(encoded["modelDefaults"][0]["topP"], 0.9);
    assert_eq!(encoded["modelDefaults"][1]["temperature"], 1.0);
}

#[test]
fn an_out_of_range_model_default_is_refused() {
    let dir = TempDir::new("bad-model-defaults");
    let path = dir.file(
        "config.json",
        r#"{"modelDefaults":[{"model":"alpha","temperature":3.0}]}"#,
    );
    let error = load(&path)
        .validate()
        .expect_err("temperature 3 is invalid");
    assert!(
        error.message().contains("temperature"),
        "{}",
        error.message()
    );

    let path = dir.file(
        "duplicate.json",
        r#"{"modelDefaults":[{"model":"alpha"},{"model":"alpha","topP":0.5}]}"#,
    );
    let error = load(&path).validate().expect_err("duplicates are invalid");
    assert!(error.message().contains("twice"), "{}", error.message());
}

#[test]
fn workspace_skill_roots_are_off_by_default_and_only_name_directories_that_exist() {
    let dir = TempDir::new("skill-roots");
    let home = dir.path.join("home");
    fs::create_dir_all(home.join("skills")).expect("home skills");
    let configured = home.join("skills").to_string_lossy().into_owned();

    // Off by default: a repository cannot add instructions just by containing a
    // directory, so the workspace's own roots are not scanned at all.
    let path = dir.file(
        "config.json",
        &format!(
            r#"{{"dataDir":"{}","skills":{{"roots":["{}"]}}}}"#,
            dir.path
                .join("data")
                .to_string_lossy()
                .replace('\\', "\\\\"),
            configured.replace('\\', "\\\\")
        ),
    );
    let config = load(&path);
    assert!(!config.skills.workspace_roots);
    let workspace = dir.path.join("repo");
    fs::create_dir_all(workspace.join(".agents").join("skills")).expect("agents skills");
    fs::create_dir_all(workspace.join(".skills")).expect("skills");
    assert_eq!(
        config.skill_roots_for(&workspace),
        vec![configured.clone()],
        "off means the configured roots only"
    );

    // On: the workspace roots are appended after the configured ones, so the
    // operator's set keeps its precedence.
    let path = dir.file(
        "on.json",
        &format!(
            r#"{{"dataDir":"{}","skills":{{"roots":["{}"],"workspaceRoots":true}}}}"#,
            dir.path
                .join("data")
                .to_string_lossy()
                .replace('\\', "\\\\"),
            configured.replace('\\', "\\\\")
        ),
    );
    let config = load(&path);
    let roots = config.skill_roots_for(&workspace);
    assert_eq!(roots.len(), 3, "{roots:?}");
    assert_eq!(roots[0], configured);
    assert!(roots[1].ends_with(".agents\\skills") || roots[1].ends_with(".agents/skills"));
    assert!(roots[2].ends_with(".skills"));

    // A workspace without those directories gains nothing: the scanner would
    // otherwise note a missing root on every turn.
    let bare = dir.path.join("bare");
    fs::create_dir_all(&bare).expect("bare");
    assert_eq!(config.skill_roots_for(&bare), vec![configured]);
}

#[test]
fn skill_roots_include_market_bundles_only_once_that_directory_exists() {
    let dir = TempDir::new("skill-roots-market");
    let data = dir.path.join("data");
    fs::create_dir_all(&data).expect("data dir");
    let configured = dir.path.join("configured");
    fs::create_dir_all(&configured).expect("configured root");
    let path = dir.file(
        "config.json",
        &format!(
            r#"{{"dataDir":"{}","skills":{{"roots":["{}"]}}}}"#,
            data.to_string_lossy().replace('\\', "\\\\"),
            configured.to_string_lossy().replace('\\', "\\\\")
        ),
    );
    let config = load(&path);
    assert_eq!(
        config.skill_roots(),
        vec![configured.to_string_lossy().into_owned()],
        "no bundles directory yet: the configured root alone"
    );

    // Installing any bundle creates `<dataDir>/market/bundles`; from then on it
    // is a skill root, last, so installed skills are offered without a flag.
    let bundles = data.join("market").join("bundles");
    fs::create_dir_all(&bundles).expect("bundles dir");
    let roots = config.skill_roots();
    assert_eq!(roots.len(), 2, "{roots:?}");
    assert_eq!(roots[1], bundles.to_string_lossy());
}
