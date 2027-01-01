use super::*;
use h_agent_agent::{Agent, Options as AgentOptions};
use h_agent_config::SANDBOX_WORKSPACE_WRITE;
use h_agent_mcp::Error as McpError;
use h_agent_tool::DefaultLimits;

use std::path::Path;

/// A client stand-in that records the calls it received.
struct FakeClient {
    tools: Arc<Mutex<Vec<ToolDef>>>,
    resources: Arc<Mutex<Vec<h_agent_mcp::ResourceDef>>>,
    prompts: Arc<Mutex<Vec<h_agent_mcp::PromptDef>>>,
    answer: std::result::Result<CallResult, String>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    closed: Arc<Mutex<bool>>,
    notifications: Vec<h_agent_mcp::Notification>,
    subscriptions: Arc<Mutex<Vec<String>>>,
}

impl Client for FakeClient {
    fn initialize(&mut self) -> std::result::Result<h_agent_mcp::ServerInfo, McpError> {
        Ok(h_agent_mcp::ServerInfo {
            name: "fake".into(),
            version: "1".into(),
            capabilities: json!({}),
        })
    }

    fn resources(&mut self) -> std::result::Result<Vec<h_agent_mcp::ResourceDef>, McpError> {
        Ok(self.resources.lock().expect("resources lock").clone())
    }

    fn read_resource(
        &mut self,
        uri: &str,
    ) -> std::result::Result<Vec<h_agent_mcp::ResourceContent>, McpError> {
        if self
            .resources
            .lock()
            .expect("resources lock")
            .iter()
            .any(|resource| resource.uri == uri)
        {
            Ok(vec![h_agent_mcp::ResourceContent {
                uri: uri.into(),
                text: Some(format!("content of {uri}")),
                ..h_agent_mcp::ResourceContent::default()
            }])
        } else {
            Err(McpError::protocol("no such resource"))
        }
    }

    fn subscribe(&mut self, uri: &str) -> std::result::Result<(), McpError> {
        self.subscriptions
            .lock()
            .expect("subscriptions lock")
            .push(format!("subscribe:{uri}"));
        Ok(())
    }

    fn unsubscribe(&mut self, uri: &str) -> std::result::Result<(), McpError> {
        self.subscriptions
            .lock()
            .expect("subscriptions lock")
            .push(format!("unsubscribe:{uri}"));
        Ok(())
    }

    fn notifications(&mut self) -> Vec<h_agent_mcp::Notification> {
        std::mem::take(&mut self.notifications)
    }

    fn prompts(&mut self) -> std::result::Result<Vec<h_agent_mcp::PromptDef>, McpError> {
        Ok(self.prompts.lock().expect("prompts lock").clone())
    }

    fn prompt(
        &mut self,
        name: &str,
        _arguments: Value,
    ) -> std::result::Result<h_agent_mcp::PromptResult, McpError> {
        if self
            .prompts
            .lock()
            .expect("prompts lock")
            .iter()
            .any(|prompt| prompt.name == name)
        {
            Ok(h_agent_mcp::PromptResult::default())
        } else {
            Err(McpError::protocol("no such prompt"))
        }
    }

    fn tools(&mut self) -> std::result::Result<Vec<ToolDef>, McpError> {
        Ok(self.tools.lock().expect("tools lock").clone())
    }

    fn call(&mut self, name: &str, args: Value) -> std::result::Result<CallResult, McpError> {
        self.calls
            .lock()
            .expect("calls lock")
            .push((name.to_string(), args.clone()));
        match &self.answer {
            Ok(result) => Ok(result.clone()),
            Err(text) if text == "gone" => Err(McpError::gone("child exited")),
            Err(text) if text == "timeout" => Err(McpError::timeout("no answer")),
            Err(text) => Err(McpError::protocol(text.clone())),
        }
    }

    fn close(&mut self) -> std::result::Result<(), McpError> {
        *self.closed.lock().expect("closed lock") = true;
        Ok(())
    }

    fn clone_handle(&self) -> Box<dyn Client> {
        Box::new(FakeClient {
            tools: Arc::clone(&self.tools),
            resources: Arc::clone(&self.resources),
            prompts: Arc::clone(&self.prompts),
            answer: self.answer.clone(),
            calls: Arc::clone(&self.calls),
            closed: Arc::clone(&self.closed),
            notifications: self.notifications.clone(),
            subscriptions: Arc::clone(&self.subscriptions),
        })
    }
}

/// What a fake MCP tool remembers: one `(tool, args)` pair per call.
type RecordedCalls = Arc<Mutex<Vec<(String, Value)>>>;

fn tool_over(answer: std::result::Result<CallResult, String>) -> (McpTool, RecordedCalls) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let client = FakeClient {
        tools: Arc::new(Mutex::new(Vec::new())),
        resources: Arc::new(Mutex::new(Vec::new())),
        prompts: Arc::new(Mutex::new(Vec::new())),
        answer,
        calls: Arc::clone(&calls),
        closed: Arc::new(Mutex::new(false)),
        notifications: Vec::new(),
        subscriptions: Arc::new(Mutex::new(Vec::new())),
    };
    let name = mcp_tool_name("files", "read.file");
    let def = ToolDef {
        name: "read.file".into(),
        description: "read a file".into(),
        input_schema: json!({"type":"object"}),
    };
    let tool = McpTool {
        client: Arc::new(Mutex::new(Box::new(client) as Box<dyn Client>)),
        server: "files".into(),
        remote: "read.file".into(),
        spec: mcp_spec(&name, "files", "read.file", &def),
        name,
        limits: DefaultLimits,
    };
    (tool, calls)
}

#[test]
fn mcp_write_tool_receipt_replays_without_calling_the_server_twice() {
    let dir = std::env::temp_dir().join(format!(
        "agent-mcp-receipt-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let receipts = h_agent_tool::receipt::Receipts::new(dir.join("mcp"));
    let (inner, calls) = tool_over(Ok(CallResult::default()));
    let tool = super::mcp::receipted_mcp_tool(inner, Some(receipts), false);
    assert_eq!(
        tool.spec().schema["properties"]["idempotencyKey"]["type"],
        json!("string")
    );

    let args = json!({"path": "a.txt", "idempotencyKey": "write-1"});
    let first = tool.call(Call::new(
        "c1",
        "mcp__files__read_dot_file",
        args.clone(),
        "/w",
    ));
    assert!(!first.is_error, "{}", first.output);
    assert_eq!(first.meta.get("idempotentReplay"), Some(&json!(false)));
    assert_eq!(calls.lock().expect("calls").len(), 1);
    assert!(
        calls.lock().expect("calls")[0]
            .1
            .get("idempotencyKey")
            .is_none(),
        "the key must not leak to the remote server"
    );

    let replay = tool.call(Call::new("c2", "mcp__files__read_dot_file", args, "/w"));
    assert!(!replay.is_error, "{}", replay.output);
    assert_eq!(replay.output, first.output);
    assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));
    assert_eq!(calls.lock().expect("calls").len(), 1);

    let conflict = tool.call(Call::new(
        "c3",
        "mcp__files__read_dot_file",
        json!({"path": "b.txt", "idempotencyKey": "write-1"}),
        "/w",
    ));
    assert!(conflict.is_error);
    assert_eq!(conflict.code, h_agent_tool::receipt::CODE_CONFLICT);
    assert_eq!(calls.lock().expect("calls").len(), 1);

    let (inner, _) = tool_over(Ok(CallResult::default()));
    let read_only = super::mcp::receipted_mcp_tool(inner, None, true);
    assert!(read_only.spec().schema["properties"]
        .get("idempotencyKey")
        .is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// One remote definition with a real input schema, so the bridge spec is
/// not the empty fallback.
fn mcp_def(name: &str) -> ToolDef {
    ToolDef {
        name: name.into(),
        description: format!("the {name} tool"),
        input_schema: json!({"type":"object","properties":{"path":{"type":"string"}}}),
    }
}

#[test]
fn a_refresh_replaces_the_live_registry_and_adds_an_ask_rule() {
    let old = mcp_tool_name("files", "old");
    let new = mcp_tool_name("files", "new");
    let refresh_name = format!("{MCP_NAME_PREFIX}files__refresh");
    let tools = Arc::new(Mutex::new(vec![mcp_def("old")]));
    let client = FakeClient {
        tools: Arc::clone(&tools),
        resources: Arc::new(Mutex::new(Vec::new())),
        prompts: Arc::new(Mutex::new(Vec::new())),
        answer: Ok(CallResult::default()),
        calls: Arc::new(Mutex::new(Vec::new())),
        closed: Arc::new(Mutex::new(false)),
        notifications: Vec::new(),
        subscriptions: Arc::new(Mutex::new(Vec::new())),
    };
    let handle: Arc<Mutex<Box<dyn Client>>> =
        Arc::new(Mutex::new(Box::new(client) as Box<dyn Client>));
    let registry = Arc::new(Registry::default());
    let old_def = mcp_def("old");
    registry.register_arc(Arc::new(McpTool {
        client: Arc::clone(&handle),
        server: "files".into(),
        remote: "old".into(),
        spec: mcp_spec(&old, "files", "old", &old_def),
        name: old.clone(),
        limits: DefaultLimits,
    }));
    let extra = Arc::new(RwLock::new(vec![h_agent_tool::Rule::new(
        old.clone(),
        "",
        ACTION_ASK,
    )]));
    let known = Arc::new(Mutex::new(BTreeSet::from([old.clone()])));
    let refresh = McpRefreshTool {
        client: Arc::clone(&handle),
        server: "files".into(),
        registry: Arc::clone(&registry),
        extra: Arc::clone(&extra),
        known,
        resource_known: Arc::new(Mutex::new(BTreeSet::new())),
        prompt_known: Arc::new(Mutex::new(BTreeSet::new())),
        surfaces: McpSurfaces {
            tools: true,
            resources: false,
            prompts: false,
        },
        resource_name: format!("{MCP_NAME_PREFIX}files__resources"),
        prompt_name: format!("{MCP_NAME_PREFIX}files__prompts"),
        owns_resource: false,
        owns_prompt: false,
        reserved: BTreeSet::new(),
        filter: McpToolFilter::default(),
        receipts: None,
        spec: ToolSpec {
            name: refresh_name.clone(),
            description: "refresh".into(),
            schema: json!({"type":"object"}),
        },
        limits: DefaultLimits,
    };

    // The server withdrew `old` and revealed `new`.
    *tools.lock().expect("tools lock") = vec![mcp_def("new")];
    let out = refresh.call(Call::new("c1", &refresh_name, json!({}), "/workspace"));
    assert!(!out.is_error, "{}", out.output);
    assert!(out.output.contains("1 added, 1 removed"), "{}", out.output);
    assert!(
        registry.lookup(&old).is_none(),
        "the withdrawn tool must go"
    );
    assert!(registry.lookup(&new).is_some(), "the new tool must be live");

    let policy = OverlayPolicy::new(h_agent_tool::default_rules("read-only"), Arc::clone(&extra));
    let (decision, reason) =
        policy.decide(&Call::new("c2", &new, json!({"path": "x"}), "/workspace"));
    assert_eq!(decision, Decision::Ask, "{reason}");

    // A second refresh sees the same list and changes nothing.
    let again = refresh.call(Call::new("c3", &refresh_name, json!({}), "/workspace"));
    assert!(!again.is_error, "{}", again.output);
    assert!(
        again.output.contains("0 added, 0 removed"),
        "{}",
        again.output
    );
}

#[test]
fn list_changed_is_read_per_surface_instead_of_inferred() {
    let only_tools = McpSurfaces::of(&json!({
        "tools": {"listChanged": true},
        "resources": {},
        "prompts": {"listChanged": false}
    }));
    assert!(only_tools.tools);
    assert!(!only_tools.resources);
    assert!(!only_tools.prompts);
    assert!(only_tools.any());

    let none = McpSurfaces::of(&json!({"resources": {"subscribe": true}}));
    assert!(!none.any());
}

#[test]
fn a_refresh_rebuilds_resource_and_prompt_bridges_when_their_lists_change() {
    let resource_name = format!("{MCP_NAME_PREFIX}files__resources");
    let prompt_name = format!("{MCP_NAME_PREFIX}files__prompts");
    let refresh_name = format!("{MCP_NAME_PREFIX}files__refresh");
    let resources = Arc::new(Mutex::new(Vec::new()));
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let client = FakeClient {
        tools: Arc::new(Mutex::new(Vec::new())),
        resources: Arc::clone(&resources),
        prompts: Arc::clone(&prompts),
        answer: Ok(CallResult::default()),
        calls: Arc::new(Mutex::new(Vec::new())),
        closed: Arc::new(Mutex::new(false)),
        notifications: Vec::new(),
        subscriptions: Arc::new(Mutex::new(Vec::new())),
    };
    let handle: Arc<Mutex<Box<dyn Client>>> =
        Arc::new(Mutex::new(Box::new(client) as Box<dyn Client>));
    let registry = Arc::new(Registry::default());
    let extra = Arc::new(RwLock::new(Vec::new()));
    let refresh = McpRefreshTool {
        client: Arc::clone(&handle),
        server: "files".into(),
        registry: Arc::clone(&registry),
        extra: Arc::clone(&extra),
        known: Arc::new(Mutex::new(BTreeSet::new())),
        resource_known: Arc::new(Mutex::new(BTreeSet::new())),
        prompt_known: Arc::new(Mutex::new(BTreeSet::new())),
        surfaces: McpSurfaces {
            tools: false,
            resources: true,
            prompts: true,
        },
        resource_name: resource_name.clone(),
        prompt_name: prompt_name.clone(),
        owns_resource: true,
        owns_prompt: true,
        reserved: BTreeSet::new(),
        filter: McpToolFilter::default(),
        receipts: None,
        spec: ToolSpec {
            name: refresh_name.clone(),
            description: "refresh".into(),
            schema: json!({"type":"object"}),
        },
        limits: DefaultLimits,
    };

    *resources.lock().expect("resources lock") = vec![h_agent_mcp::ResourceDef {
        uri: "file:///notes/a.md".into(),
        name: "a".into(),
        ..h_agent_mcp::ResourceDef::default()
    }];
    *prompts.lock().expect("prompts lock") = vec![h_agent_mcp::PromptDef {
        name: "review".into(),
        arguments: vec![h_agent_mcp::PromptArgument {
            name: "code".into(),
            required: true,
            ..h_agent_mcp::PromptArgument::default()
        }],
        ..h_agent_mcp::PromptDef::default()
    }];

    let out = refresh.call(Call::new("c1", &refresh_name, json!({}), "/workspace"));
    assert!(!out.is_error, "{}", out.output);
    assert!(
        out.output.contains("Resources: 1 now; 1 added, 0 removed."),
        "{}",
        out.output
    );
    assert!(
        out.output.contains("Prompts: 1 now; 1 added, 0 removed."),
        "{}",
        out.output
    );

    let resource = registry.lookup(&resource_name).expect("resource bridge");
    let spec = resource.spec();
    assert!(
        spec.description.contains("file:///notes/a.md"),
        "{}",
        spec.description
    );
    assert_eq!(
        spec.schema["properties"]["uri"]["enum"],
        json!(["file:///notes/a.md"])
    );
    let prompt = registry.lookup(&prompt_name).expect("prompt bridge");
    let spec = prompt.spec();
    assert!(
        spec.description.contains("review args: code"),
        "{}",
        spec.description
    );
    assert_eq!(spec.schema["properties"]["name"]["enum"], json!(["review"]));

    let policy = OverlayPolicy::new(h_agent_tool::default_rules("read-only"), Arc::clone(&extra));
    for name in [&resource_name, &prompt_name] {
        let (decision, reason) = policy.decide(&Call::new("c2", name, json!({}), "/workspace"));
        assert_eq!(decision, Decision::Ask, "{name}: {reason}");
    }

    resources.lock().expect("resources lock").clear();
    prompts.lock().expect("prompts lock").clear();
    let out = refresh.call(Call::new("c3", &refresh_name, json!({}), "/workspace"));
    assert!(!out.is_error, "{}", out.output);
    assert!(
        out.output.contains("Resources: 0 now; 0 added, 1 removed."),
        "{}",
        out.output
    );
    assert!(
        out.output.contains("Prompts: 0 now; 0 added, 1 removed."),
        "{}",
        out.output
    );
    assert!(registry.lookup(&resource_name).is_none());
    assert!(registry.lookup(&prompt_name).is_none());
}

#[test]
fn mcp_tool_filter_allows_all_by_default_and_applies_allow_then_deny() {
    let mut server = h_agent_config::MCPServerConfig {
        name: "filtered".into(),
        command: vec!["server".into()],
        ..Default::default()
    };
    let defs = || vec![mcp_def("search"), mcp_def("fetch"), mcp_def("delete")];
    let (kept, hidden) = McpToolFilter::from_server(&server).filter(defs());
    assert_eq!(kept.len(), 3);
    assert_eq!(hidden, 0);

    server.allowed_tools = vec!["search".into(), "fetch".into()];
    let (kept, hidden) = McpToolFilter::from_server(&server).filter(defs());
    let names: Vec<&str> = kept.iter().map(|def| def.name.as_str()).collect();
    assert_eq!(names, vec!["search", "fetch"]);
    assert_eq!(hidden, 1);

    server.denied_tools = vec!["fetch".into()];
    let (kept, hidden) = McpToolFilter::from_server(&server).filter(defs());
    let names: Vec<&str> = kept.iter().map(|def| def.name.as_str()).collect();
    assert_eq!(names, vec!["search"], "deny wins even when also allowed");
    assert_eq!(hidden, 2);
}

#[test]
fn mcp_read_tools_skip_approval_while_writes_and_unclassified_tools_still_ask() {
    let server = h_agent_config::MCPServerConfig {
        name: "mail".into(),
        url: "https://mcp.example.test/mcp".into(),
        read_tools: vec!["search_threads".into(), "get_message".into()],
        ..Default::default()
    };
    let filter = McpToolFilter::from_server(&server);
    assert_eq!(
        mcp_remote_tool_rule(&filter, "search_threads"),
        h_agent_tool::ACTION_ALLOW
    );
    assert_eq!(
        mcp_remote_tool_rule(&filter, "send_message"),
        h_agent_tool::ACTION_ASK
    );
    assert_eq!(
        mcp_remote_tool_rule(&filter, "future_unclassified_tool"),
        h_agent_tool::ACTION_ASK
    );
    let plain = McpToolFilter::default();
    assert_eq!(
        mcp_remote_tool_rule(&plain, "search_threads"),
        h_agent_tool::ACTION_ASK,
        "servers without readTools keep the ask-everything behavior"
    );
}

#[test]
fn escapes_every_segment_into_a_policy_safe_name() {
    assert_eq!(escape_mcp_name("files"), "files");
    assert_eq!(escape_mcp_name("read_file"), "read__file");
    assert_eq!(escape_mcp_name("read.file"), "read_dot_file");
    // Uppercase is escaped, not lower-cased: `Read` must not collide with
    // a real `read`.
    assert_eq!(escape_mcp_name("Read"), "_u52_ead");
    // `mcp__` + escape(server) + `__` + escape(remote): the separator is the
    // doubled underscore, so the prefix itself is `mcp__`.
    assert_eq!(
        mcp_tool_name("my.server", "do_thing"),
        "mcp__my_dot_server__do__thing"
    );
}

#[test]
fn renders_text_and_summarises_binary_blocks() {
    let text = Content {
        type_: "text".into(),
        text: Some("hello".into()),
        ..Content::default()
    };
    let image = Content {
        type_: "image".into(),
        data: Some("A".repeat(400)),
        mime_type: Some("image/png".into()),
        ..Content::default()
    };
    let unknown = Content {
        type_: "audio".into(),
        text: None,
        ..Content::default()
    };
    assert_eq!(render_block(&text), "hello");
    assert_eq!(
        render_block(&image),
        "[image image/png, about 300 bytes; payload not shown]"
    );
    assert_eq!(
        render_block(&unknown),
        "[audio unknown type, about 0 bytes; payload not shown]"
    );
}

#[test]
fn passes_arguments_verbatim_and_maps_failure_codes() {
    let (tool, calls) = tool_over(Ok(CallResult::default()));
    let out = tool.call(Call::new(
        "c1",
        &tool.name,
        json!({"path":"a","x":[1,2]}),
        ".",
    ));
    // No content from the server is said out loud, not silently empty.
    assert!(out.output.contains("returned no content"), "{}", out.output);
    assert_eq!(
        calls.lock().expect("calls").as_slice(),
        &[("read.file".to_string(), json!({"path":"a","x":[1,2]}))]
    );

    let (gone, _) = tool_over(Err("gone".into()));
    let out = gone.call(Call::new("c1", &gone.name, json!({}), "."));
    assert_eq!(out.code, CODE_MCP_SERVER_GONE);
    assert!(out.is_error);
    // The advice is part of the output: the model, not the operator,
    // decides whether to retry.
    assert!(out.output.contains("Do not retry this tool"));

    let (slow, _) = tool_over(Err("timeout".into()));
    let out = slow.call(Call::new("c1", &slow.name, json!({}), "."));
    assert_eq!(out.code, CODE_TIMEOUT);

    let (broken, _) = tool_over(Err("bad frame".into()));
    let out = broken.call(Call::new("c1", &broken.name, json!({}), "."));
    assert_eq!(out.code, CODE_MCP_CALL_FAILED);
}

#[test]
fn a_server_side_tool_error_keeps_its_text() {
    let result = CallResult {
        content: vec![Content {
            type_: "text".into(),
            text: Some("path does not exist".into()),
            ..Content::default()
        }],
        is_error: true,
    };
    let (tool, _) = tool_over(Ok(result));
    let out = tool.call(Call::new("c1", &tool.name, json!({}), "."));
    assert!(out.is_error);
    assert_eq!(out.code, CODE_MCP_TOOL_ERROR);
    assert!(out.output.contains("path does not exist"));
    assert_eq!(out.meta.get("blocks").and_then(Value::as_u64), Some(1));
}

#[test]
fn null_arguments_become_an_object() {
    let (tool, calls) = tool_over(Ok(CallResult {
        content: vec![Content {
            type_: "text".into(),
            text: Some("ok".into()),
            ..Content::default()
        }],
        is_error: false,
    }));
    tool.call(Call::new("c1", &tool.name, Value::Null, "."));
    assert_eq!(
        calls.lock().expect("calls")[0].1,
        json!({}),
        "an MCP call with no arguments still needs an object"
    );
}

#[test]
fn change_notifications_are_polled_once_and_subscriptions_are_recorded() {
    let subscriptions = Arc::new(Mutex::new(Vec::new()));
    let client = FakeClient {
        tools: Arc::new(Mutex::new(Vec::new())),
        resources: Arc::new(Mutex::new(Vec::new())),
        prompts: Arc::new(Mutex::new(Vec::new())),
        answer: Ok(CallResult::default()),
        calls: Arc::new(Mutex::new(Vec::new())),
        closed: Arc::new(Mutex::new(false)),
        notifications: vec![h_agent_mcp::Notification {
            method: "notifications/tools/list_changed".into(),
            params: Value::Null,
        }],
        subscriptions: Arc::clone(&subscriptions),
    };
    let tool = McpNotificationTool {
        client: Arc::new(Mutex::new(Box::new(client) as Box<dyn Client>)),
        server: "files".into(),
        spec: ToolSpec {
            name: "mcp__files__changes".into(),
            description: "changes".into(),
            schema: json!({"type":"object"}),
        },
        limits: DefaultLimits,
    };
    let polled = tool.call(Call::new(
        "c1",
        &tool.spec.name,
        json!({"action":"poll"}),
        ".",
    ));
    assert!(!polled.is_error, "{}", polled.output);
    assert!(polled.output.contains("notifications/tools/list_changed"));
    assert_eq!(polled.meta.get("count").and_then(Value::as_u64), Some(1));

    let again = tool.call(Call::new(
        "c2",
        &tool.spec.name,
        json!({"action":"poll"}),
        ".",
    ));
    assert!(!again.is_error);
    assert!(again.output.contains("no queued notifications"));
    assert_eq!(again.meta.get("count").and_then(Value::as_u64), Some(0));

    let subscribed = tool.call(Call::new(
        "c3",
        &tool.spec.name,
        json!({"action":"subscribe","uri":"file:///notes.txt"}),
        ".",
    ));
    assert!(!subscribed.is_error, "{}", subscribed.output);
    assert_eq!(
        subscriptions.lock().expect("subscriptions").as_slice(),
        &["subscribe:file:///notes.txt".to_string()]
    );
}

#[test]
fn change_surface_is_read_from_capabilities_not_from_the_surface_existing() {
    assert!(!mcp_change_surface(&json!({"resources":{}})));
    assert!(mcp_change_surface(&json!({"resources":{"subscribe":true}})));
    assert!(mcp_change_surface(&json!({"prompts":{"listChanged":true}})));
    assert!(!mcp_change_surface(&json!({"prompts":{"subscribe":true}})));
}

fn skill(name: &str, description: &str, dir: &str) -> Skill {
    Skill {
        name: name.to_string(),
        description: description.to_string(),
        dir: dir.to_string(),
        path: format!("{dir}/SKILL.md"),
        body: String::new(),
        files: Vec::new(),
    }
}

#[test]
fn skill_description_lists_names_and_truncates_stably() {
    let set = SkillSet {
        skills: vec![skill("beta", "second", ""), skill("alpha", "", "")],
        skipped: Vec::new(),
        warnings: Vec::new(),
    };
    let tool = skill_tool(set, DefaultLimits);
    assert_eq!(tool.names, vec!["alpha", "beta"]);
    assert!(tool.description.contains(" alpha."));
    assert!(tool.description.contains(" beta (second)."));

    let many: Vec<Skill> = (0..30)
        .map(|index| skill(&format!("s{index:02}"), "", ""))
        .collect();
    let tool = skill_tool(
        SkillSet {
            skills: many,
            skipped: Vec::new(),
            warnings: Vec::new(),
        },
        DefaultLimits,
    );
    assert!(
        tool.description.contains("…and 6 more"),
        "{}",
        tool.description
    );
    assert!(!tool.description.contains("s24"));
}

#[test]
fn a_workbench_skill_list_filters_the_scanned_set_and_names_missing_skills() {
    let mut set = SkillSet {
        skills: vec![skill("alpha", "", ""), skill("beta", "", "")],
        skipped: Vec::new(),
        warnings: Vec::new(),
    };
    let missing = restrict_skills(&mut set, &["beta".to_string(), "gamma".to_string()]);
    assert_eq!(
        set.skills
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["beta"]
    );
    assert_eq!(missing, ["gamma"]);
}

#[test]
fn an_empty_workbench_skill_list_is_not_a_deny_list() {
    let mut set = SkillSet {
        skills: vec![skill("alpha", "", ""), skill("beta", "", "")],
        skipped: Vec::new(),
        warnings: Vec::new(),
    };
    assert!(restrict_skills(&mut set, &[]).is_empty());
    assert_eq!(set.skills.len(), 2);
}

#[test]
fn missing_skill_name_is_bad_args_and_unknown_name_is_not_found() {
    let tool = skill_tool(
        SkillSet {
            skills: vec![skill("alpha", "", "")],
            skipped: Vec::new(),
            warnings: Vec::new(),
        },
        DefaultLimits,
    );
    let out = tool.call(Call::new("c1", SKILL_TOOL_NAME, json!({}), "."));
    assert_eq!(out.code, ERR_BAD_ARGS);
    assert!(out.output.contains("alpha"));

    let out = tool.call(Call::new(
        "c1",
        SKILL_TOOL_NAME,
        json!({"name":"nope"}),
        ".",
    ));
    assert_eq!(out.code, CODE_NOT_FOUND);
    assert!(out.output.contains("alpha"));
}

#[test]
fn skill_list_is_an_explicit_action_not_a_missing_name() {
    let tool = skill_tool(
        SkillSet {
            skills: vec![skill("alpha", "first skill", ""), skill("beta", "", "")],
            skipped: Vec::new(),
            warnings: Vec::new(),
        },
        DefaultLimits,
    );
    let out = tool.call(Call::new("c1", SKILL_TOOL_NAME, json!({"list": true}), "."));
    assert!(out.is_ok(), "{}", out.output);
    assert!(
        out.output.contains("- alpha — first skill"),
        "{}",
        out.output
    );
    assert!(out.output.contains("- beta\n"), "{}", out.output);
    assert_eq!(out.meta.get("skills").and_then(Value::as_u64), Some(2));
}

#[test]
fn a_builtin_skill_loads_without_a_file_and_a_scanned_skill_wins() {
    let builtin = builtin_computer_use_skill();
    let empty = SkillSet::default();
    let tool = skill_tool_with_builtins(empty, DefaultLimits, vec![builtin.clone()]);
    assert!(
        tool.description.contains("computer-use"),
        "{}",
        tool.description
    );
    let out = tool.call(Call::new(
        "c1",
        SKILL_TOOL_NAME,
        json!({"name": "computer-use"}),
        ".",
    ));
    assert!(out.is_ok(), "{}", out.output);
    assert!(out.output.contains("action: \"windows\""), "{}", out.output);
    assert!(out.output.contains("drag"), "{}", out.output);

    // An operator-installed skill of the same name replaces the built-in.
    let scanned = SkillSet {
        skills: vec![skill("computer-use", "custom wording", "")],
        skipped: Vec::new(),
        warnings: Vec::new(),
    };
    let tool = skill_tool_with_builtins(scanned, DefaultLimits, vec![builtin]);
    assert_eq!(tool.names, vec!["computer-use"]);
    assert!(
        tool.description.contains("custom wording"),
        "{}",
        tool.description
    );
    assert!(!tool.description.contains("Drive the Windows desktop"));
}

#[test]
fn skill_file_read_refuses_to_escape_the_skill_directory() {
    let root = std::env::temp_dir().join(format!("agent-skill-{}", std::process::id()));
    let dir = root.join("alpha");
    std::fs::create_dir_all(&dir).expect("create skill dir");
    std::fs::write(dir.join("SKILL.md"), "---\nname: alpha\n---\nbody\n").expect("write");
    std::fs::write(root.join("secret.txt"), "outside").expect("write");

    let tool = skill_tool(
        SkillSet {
            skills: vec![skill("alpha", "", dir.to_str().expect("utf-8 path"))],
            skipped: Vec::new(),
            warnings: Vec::new(),
        },
        DefaultLimits,
    );
    let out = tool.call(Call::new(
        "c1",
        SKILL_TOOL_NAME,
        json!({"name":"alpha","file":"../secret.txt"}),
        ".",
    ));
    assert_eq!(out.code, CODE_OUTSIDE_WORKSPACE, "{}", out.output);

    let out = tool.call(Call::new(
        "c1",
        SKILL_TOOL_NAME,
        json!({"name":"alpha","file":"SKILL.md"}),
        ".",
    ));
    assert!(out.is_ok(), "{}", out.output);
    assert!(out.output.contains("alpha"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn skill_load_reports_the_directory_and_nested_files() {
    let root = std::env::temp_dir().join(format!("agent-skill-dir-{}", std::process::id()));
    let dir = root.join("alpha");
    std::fs::create_dir_all(dir.join("references")).expect("create skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: alpha\ndescription: A\n---\nUse the guide.\n",
    )
    .expect("write skill");
    std::fs::write(dir.join("references").join("guide.md"), "guide").expect("write guide");
    std::fs::write(dir.join("run.py"), "print(1)").expect("write script");
    // The scanner normalises separators to `/`, so the fixture does too.
    let dir_text = dir.to_str().expect("utf-8 path").replace('\\', "/");
    let mut entry = skill("alpha", "A", &dir_text);
    entry.files = vec!["references/guide.md".to_string(), "run.py".to_string()];
    let tool = skill_tool(
        SkillSet {
            skills: vec![entry],
            skipped: Vec::new(),
            warnings: Vec::new(),
        },
        DefaultLimits,
    );

    let out = tool.call(Call::new(
        "c1",
        SKILL_TOOL_NAME,
        json!({"name":"alpha"}),
        ".",
    ));
    assert!(out.is_ok(), "{}", out.output);
    assert!(out.output.contains("Use the guide."), "{}", out.output);
    assert!(
        out.output.contains(&format!("Skill directory: {dir_text}")),
        "the directory is what lets a bundled script run by absolute path: {}",
        out.output
    );
    assert!(
        out.output
            .contains("Files in this skill's directory: references/guide.md, run.py"),
        "{}",
        out.output
    );
    assert_eq!(
        out.meta.get("dir").and_then(Value::as_str),
        Some(dir_text.as_str()),
        "{}",
        out.output
    );
    assert_eq!(out.meta.get("files").and_then(Value::as_u64), Some(2));

    // Naming a subdirectory lists only the files below it.
    let out = tool.call(Call::new(
        "c2",
        SKILL_TOOL_NAME,
        json!({"name":"alpha","file":"references"}),
        ".",
    ));
    assert_eq!(out.code, h_agent_tool::CODE_IO_ERROR, "{}", out.output);
    assert!(out.output.contains("references/guide.md"), "{}", out.output);
    assert!(
        !out.output.contains("run.py"),
        "a subdirectory lists only its own files: {}",
        out.output
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_skill_without_a_directory_adds_no_footer() {
    let builtin = builtin_computer_use_skill();
    let tool = skill_tool_with_builtins(SkillSet::default(), DefaultLimits, vec![builtin]);
    let out = tool.call(Call::new(
        "c1",
        SKILL_TOOL_NAME,
        json!({"name": "computer-use"}),
        ".",
    ));
    assert!(out.is_ok(), "{}", out.output);
    assert!(
        !out.output.contains("Skill directory:"),
        "an in-memory skill has no directory to name: {}",
        out.output
    );
    assert!(
        !out.output.contains("Files in this skill's directory:"),
        "{}",
        out.output
    );
}

// -----------------------------------------------------------------------
// The three bridges: what they add to a turn, and what gates them.
//
// These exist because `build` is the only place where "the operator's
// configuration" and "what the model can actually call" meet, and every
// failure mode of that join is silent: a tool registered without a policy
// rule is denied at call time, and a tool that never registers looks like a
// feature that was never finished.
// -----------------------------------------------------------------------

/// A provider that answers every request without calling anything. The
/// team runner needs one, and nothing here runs a turn with it.
struct SilentProvider;

struct SilentStream {
    /// A stream ends by answering `None`, exactly like a real one. Answering the
    /// stop reason forever is not a provider, it is a hang: the loop keeps
    /// reading until the stream says it is over.
    done: bool,
}

impl h_agent_llm::Stream for SilentStream {
    fn recv(&mut self) -> std::result::Result<Option<h_agent_llm::Delta>, h_agent_core::Error> {
        if self.done {
            return Ok(None);
        }
        self.done = true;
        Ok(Some(h_agent_llm::Delta {
            stop_reason: Some("stop".to_string()),
            ..Default::default()
        }))
    }
    fn close(&mut self) {}
}

impl h_agent_llm::Provider for SilentProvider {
    fn stream(
        &self,
        _request: &h_agent_llm::Request,
    ) -> std::result::Result<Box<dyn h_agent_llm::Stream>, h_agent_core::Error> {
        Ok(Box::new(SilentStream { done: false }))
    }
}

fn provider() -> Arc<dyn h_agent_llm::Provider> {
    Arc::new(SilentProvider)
}

fn build_options<'a>(cfg: &'a Config, data_dir: &Path, workspace: &str) -> BuildOptions<'a> {
    BuildOptions {
        cfg,
        provider: provider(),
        provider_name: String::new(),
        model: "fake-model".to_string(),
        data_dir: data_dir.to_path_buf(),
        workspace: workspace.to_string(),
        sandbox: SANDBOX_WORKSPACE_WRITE.to_string(),
        remote: None,
        remote_sandbox: None,
        remote_fs: None,
        // The bridge tests build a registry; they start no process, so there
        // is nothing for an enforcer to confine.
        exec_sandbox: None,
        approver: None,
        child_approver: None,
        mcp_auth: None,
        memory: None,
        limits: DefaultLimits,
        system: String::new(),
        parent_session: String::new(),
        goal: false,
        // The bridge tests build a registry, not a turn: no log means the
        // context tools stay out, which is exactly what a caller without a
        // log should get.
        log: None,
        workbench: None,
        // No person is reachable from a unit test, so the question tool
        // stays out of the set — the same rule the real hosts follow.
        asker: None,
        middleware: None,
        // These tests describe the built-in set; a test that wants an extra
        // pushes it here and says so.
        extra: Vec::new(),
        hooks: h_agent_agent::Hooks::none(),
    }
}

#[test]
fn runtime_facade_exposes_the_wired_registry() {
    let cfg = Config::defaults();
    let base = scratch("runtime-facade");
    let workspace = base.to_string_lossy().to_string();
    let options = build_options(&cfg, &base, &workspace);
    let runtime = crate::Runtime::build(options).expect("the facade must build the same wiring");

    assert_eq!(runtime.names(), runtime.registry().names());
    assert!(runtime.names().iter().any(|name| name == "shell"));
    assert!(!runtime.catalog().is_empty(), "built-ins must be visible");
}

#[test]
fn research_planner_is_wired_only_when_a_model_name_is_present() {
    let cfg = Config::defaults();
    let base = scratch("research-planner-wiring");
    let workspace = base.to_string_lossy().to_string();
    let mut options = build_options(&cfg, &base, &workspace);

    let mut notes = Vec::new();
    let wired = super::platform_options(&options, &mut notes);
    assert!(
        wired.research_planner.is_some(),
        "a named model wires the LLM research planner"
    );
    assert!(
        wired.research_judge.is_some(),
        "a named model wires the LLM research judge"
    );

    options.model.clear();
    let mut notes = Vec::new();
    let bare = super::platform_options(&options, &mut notes);
    assert!(
        bare.research_planner.is_none(),
        "an unnamed model leaves the deterministic term planner"
    );
    assert!(
        bare.research_judge.is_none(),
        "an unnamed model leaves the deterministic judge heuristics"
    );
}

/// `tool_search` finds a tool by its Chinese alias, so a label is a claim that a
/// tool exists and can be searched for. Nothing fails when the claim goes stale:
/// the alias simply points at nothing, and the model searches a name that is not
/// there. The policy table is the other list that has to name every tool, so it
/// is the witness here — a label with no class is a label for a tool this build
/// does not have.
#[test]
fn every_search_label_names_a_tool_the_policy_knows() {
    let classified: std::collections::BTreeSet<&str> = h_agent_tool::policy::declared()
        .iter()
        .map(|(name, _, _)| *name)
        .collect();
    for (name, words) in h_agent_agent::search::LABELS {
        assert!(
            classified.contains(name),
            "tool_search carries an alias for {name:?}, which the policy table does not classify; \
             a renamed or deleted tool must take its labels with it"
        );
        assert!(!words.is_empty(), "{name:?} has an empty alias list");
    }
}

/// The kernel keeps the same fact — "this is a tool" — in more than one crate:
/// plan mode's read-only set (`PLAN_TOOLS`) and the trust boundary's readers
/// (`untrusted::EXACT`). Both are hand written, and a rename updates the tool
/// before it updates them, which is the order that hides the mistake. This is
/// the check that makes the order visible.
///
/// The second list is the dangerous one: when it drifts, nothing fails — the
/// label is simply not applied to a file read. That is what happened once,
/// when `read`/`fetch`/`pdf` outlived the tools they named.
#[test]
fn the_hand_written_name_lists_name_tools_this_build_wires() {
    let cfg = Config::defaults();
    let base = scratch("kernel-names");
    let workspace = base.to_string_lossy().to_string();
    let runtime = crate::Runtime::build(build_options(&cfg, &base, &workspace)).expect("wire");
    let wired: std::collections::BTreeSet<String> = runtime.names().into_iter().collect();

    // A host without a network client wires neither network tool, and this
    // fixture has none. Plan mode still names them: a mode says what may run,
    // not what one host happens to carry.
    let needs_network = ["web_fetch", "web_search", "research"];
    for name in h_agent_agent::PLAN_TOOLS {
        if needs_network.contains(&name) {
            continue;
        }
        assert!(
            wired.contains(name),
            "plan mode offers {name:?}, but this build wires no tool by that name; \
             a rename must update PLAN_TOOLS too"
        );
    }

    // Only the readers every build has are asserted. The rest of `EXACT` names
    // tools that appear when their feature is on (`job`, `subagent`, `skill`,
    // `session_*`), which this minimal fixture leaves out on purpose.
    for name in h_agent_agent::untrusted::EXACT {
        if !(name.starts_with("fs_") || name.starts_with("read_") || *name == "office_read") {
            continue;
        }
        assert!(
            wired.contains(*name),
            "the trust boundary names {name:?}, but this build wires no tool by that name; \
             a rename must update untrusted::EXACT too"
        );
    }
}

/// `ptc.enabled` is the only switch: the tool exists when it is on, and the
/// executor built afterwards is the one its inner calls run on. A script with
/// no tool call in it still proves the seam, because reaching the result means
/// the slot was filled before the call.
#[test]
fn run_script_exists_only_when_ptc_is_on_and_reaches_the_executor() {
    let base = scratch("ptc-wiring");
    let workspace = base.to_string_lossy().to_string();

    let off = Config::defaults();
    let runtime = crate::Runtime::build(build_options(&off, &base, &workspace)).expect("wire");
    assert!(
        !runtime.names().iter().any(|name| name == "run_script"),
        "off by default: a script engine nobody asked for must not be running"
    );

    let mut cfg = Config::defaults();
    cfg.ptc.enabled = true;
    let runtime = crate::Runtime::build(build_options(&cfg, &base, &workspace)).expect("wire");
    assert!(runtime.names().iter().any(|name| name == "run_script"));

    let result = runtime.executor().run(h_agent_tool::Call::new(
        "c1",
        "run_script",
        serde_json::json!({"script": "'ok'"}),
        workspace.clone(),
    ));
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.output, "ok");
}

/// The script engine polls the session cancellation token through the probe
/// `bind_cancel` installs; a cancelled turn must not leave a script running.
#[test]
fn run_script_polls_the_bound_session_cancel() {
    let base = scratch("ptc-cancel");
    let workspace = base.to_string_lossy().to_string();
    let mut cfg = Config::defaults();
    cfg.ptc.enabled = true;
    let runtime = crate::Runtime::build(build_options(&cfg, &base, &workspace)).expect("wire");
    let cancel = h_agent_agent::Cancel::default();
    runtime.bind_cancel(&cancel);
    cancel.cancel();
    let result = runtime.executor().run(h_agent_tool::Call::new(
        "c1",
        "run_script",
        serde_json::json!({"script": "1"}),
        workspace.clone(),
    ));
    assert!(result.is_error);
    assert_eq!(result.code, "cancelled", "{}", result.output);
}

/// `agent()` inside a script is its own switch.
///
/// `ptc.enabled` alone must not hand a script the ability to start children, and
/// the refusal must name the knob instead of failing somewhere later: a script
/// author who turned on a script engine did not thereby ask for fan-out. With
/// `ptc.agents` on, the same call reaches the worker runner `team` uses, which is
/// the point of the wiring — one child path, not a second weaker one.
#[test]
fn a_script_may_start_an_agent_only_when_agents_are_on() {
    let base = scratch("ptc-agents");
    let workspace = base.to_string_lossy().to_string();

    let mut cfg = Config::defaults();
    cfg.ptc.enabled = true;
    let runtime = crate::Runtime::build(build_options(&cfg, &base, &workspace)).expect("wire");
    let refused = runtime.executor().run(h_agent_tool::Call::new(
        "c1",
        "run_script",
        serde_json::json!({
            "script": "agent({prompt: 'say hi'})",
            "throwOnError": true
        }),
        workspace.clone(),
    ));
    assert!(refused.is_error, "{}", refused.output);
    assert!(
        refused.output.contains("ptc.agents"),
        "the refusal must name the switch that would allow this: {}",
        refused.output
    );

    cfg.ptc.agents = true;
    let runtime = crate::Runtime::build(build_options(&cfg, &base, &workspace)).expect("wire");
    let answered = runtime.executor().run(h_agent_tool::Call::new(
        "c1",
        "run_script",
        serde_json::json!({
            "script": "agent({prompt: 'say hi'})",
            "throwOnError": true
        }),
        workspace.clone(),
    ));
    assert!(!answered.is_error, "{}", answered.output);
    let envelope: serde_json::Value =
        serde_json::from_str(&answered.output).expect("one agent's envelope");
    assert_eq!(
        envelope.get("ok"),
        Some(&serde_json::json!(true)),
        "{envelope}"
    );
}

/// Root mode is a presentation switch, not a second registry: the model sees
/// only `run_script`, direct calls are refused, and a script reaches the tools
/// the workbench allowed.
#[test]
fn ptc_root_mode_exposes_only_run_script_and_runs_tools_inside_scripts() {
    let base = scratch("ptc-root");
    let workspace = base.to_string_lossy().to_string();
    std::fs::write(base.join("note.txt"), "root hello").expect("fixture");
    let set = h_agent_workbench::builtin().expect("builtin packs");
    let coding = set.get("coding").expect("coding pack");

    let mut cfg = Config::defaults();
    cfg.ptc.enabled = true;
    cfg.ptc.root = true;
    let mut options = build_options(&cfg, &base, &workspace);
    options.workbench = Some(coding);
    let runtime = crate::Runtime::build(options).expect("wire root mode");
    assert!(runtime.ptc_root());

    let runner = runtime.runner();
    let names: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
    assert_eq!(
        names,
        vec!["run_script".to_string()],
        "root mode must advertise only run_script"
    );
    let capabilities = runtime.capabilities();
    assert!(
        capabilities
            .iter()
            .all(|row| row.deferred == (row.name != "run_script")),
        "root mode defers everything except run_script: {capabilities:?}"
    );

    let direct = runner
        .run(ToolCall {
            id: "direct".into(),
            name: "fs_read".into(),
            args: json!({"path": "note.txt"}),
        })
        .expect("direct call result");
    assert!(direct.is_error, "{}", direct.output);
    assert_eq!(direct.code, h_agent_agent::ptc_root::CODE_ROOT_ONLY);
    assert!(
        direct.output.contains("tools.fs_read(args)"),
        "{}",
        direct.output
    );

    let scripted = runner
        .run(ToolCall {
            id: "scripted".into(),
            name: "run_script".into(),
            args: json!({
                "script": "const r = tools.fs_read({path: 'note.txt'}); if (!r.ok) throw new Error(r.output); r.output.trim()"
            }),
        })
        .expect("scripted call result");
    assert!(!scripted.is_error, "{}", scripted.output);
    assert_eq!(scripted.output, "root hello");
}

/// The prompt half of root mode: pack body kept, native catalog replaced by a
/// compact signature list, full schemas left to `help(name)`.
#[test]
fn ptc_root_mode_prompt_is_a_compact_sdk_not_the_native_catalog() {
    let base = scratch("ptc-root-prompt");
    let workspace = base.to_string_lossy().to_string();
    let set = h_agent_workbench::builtin().expect("builtin packs");
    let coding = set.get("coding").expect("coding pack");

    let mut cfg = Config::defaults();
    cfg.ptc.enabled = true;
    cfg.ptc.root = true;
    let mut options = build_options(&cfg, &base, &workspace);
    options.workbench = Some(coding);
    let runtime = crate::Runtime::build(options).expect("wire root mode");

    let prompt = system_for_with_tools_mode(Some(coding), "BASE", &runtime.catalog(), true);
    assert!(prompt.contains("<!-- workbench:coding -->"), "{prompt}");
    assert!(prompt.contains("## PTC 根模式"), "{prompt}");
    assert!(prompt.contains("`help(\"工具名\")`"), "{prompt}");
    assert!(
        prompt.lines().any(|line| line.starts_with("- `fs_read(")),
        "the SDK list must carry fs_read's signature: {prompt}"
    );
    assert!(
        !prompt.contains("## 原生工具目录"),
        "root mode must not render the native tool catalog: {prompt}"
    );
    assert!(prompt.ends_with("BASE"), "{prompt}");
    // `data_query`/`chart` joined the root-mode signature list first, then the
    // shared `office_read`/`office_write`/`office_edit` moved into the builtin
    // surface (10,789 characters), and `office_merge`/`office_split` joined the
    // same list (11,336 characters). The optional `auth` parameter on
    // `web_fetch`/`research` adds two signature entries (11,613 characters);
    // 11,700 keeps the same "compact SDK" intent with room for the CLI-parity
    // capabilities and browser-login profiles instead of hiding them.
    assert!(
        prompt.chars().count() < 11_700,
        "root prompt should stay compact (was {} characters)",
        prompt.chars().count()
    );
}

#[test]
fn ptc_root_requires_the_script_engine_and_an_allowing_workbench() {
    let base = scratch("ptc-root-guards");
    let workspace = base.to_string_lossy().to_string();

    let mut cfg = Config::defaults();
    cfg.ptc.root = true;
    let err = crate::Runtime::build(build_options(&cfg, &base, &workspace))
        .err()
        .expect("root without enabled must fail");
    assert!(
        err.message()
            .contains("ptc.root requires ptc.enabled = true"),
        "{}",
        err.message()
    );

    cfg.ptc.enabled = true;
    let set = h_agent_workbench::builtin().expect("builtin packs");
    let chat = set.get("chat").expect("chat pack");
    let mut options = build_options(&cfg, &base, &workspace);
    options.workbench = Some(chat);
    let err = crate::Runtime::build(options)
        .err()
        .expect("a workbench that filters run_script must fail closed");
    assert!(
        err.message().contains("filters it out"),
        "{}",
        err.message()
    );
}

/// A preset pack that composes the `ptc-root` plugin turns the script engine
/// and the root presentation on by itself, with `ptc.enabled` left at its
/// default off. The pack prompt and the generated SDK section both arrive.
#[test]
fn ptc_preset_pack_enables_root_mode_without_global_ptc_config() {
    let base = scratch("ptc-preset");
    let workspace = base.to_string_lossy().to_string();
    std::fs::write(base.join("note.txt"), "preset hello").expect("fixture");
    let set = h_agent_workbench::builtin().expect("builtin packs");
    let ptc = set.get("ptc").expect("ptc pack");
    let cfg = Config::defaults();
    assert!(
        !cfg.ptc.enabled && !cfg.ptc.root,
        "global defaults stay off"
    );

    let mut options = build_options(&cfg, &base, &workspace);
    options.workbench = Some(ptc);
    let runtime = build(options).expect("wire the PTC preset");
    assert!(runtime.ptc_root());

    let runner = runtime.runner();
    let names: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
    assert_eq!(names, vec!["run_script".to_string()]);
    let system = runtime.system("BASE");
    assert!(system.contains("<!-- workbench:ptc -->"), "{system}");
    assert!(system.contains("你是 H-Agent 的 PTC 模式"), "{system}");
    assert!(system.contains("## PTC 根模式"), "{system}");
    assert!(!system.contains("## 原生工具目录"), "{system}");
    assert!(system.ends_with("BASE"), "{system}");

    let scripted = runner
        .run(ToolCall {
            id: "preset-script".into(),
            name: "run_script".into(),
            args: json!({
                "script": "const r = tools.fs_read({path: 'note.txt'}); if (!r.ok) throw new Error(r.output); r.output.trim()"
            }),
        })
        .expect("scripted call result");
    assert!(!scripted.is_error, "{}", scripted.output);
    assert_eq!(scripted.output, "preset hello");
}

/// Copy the plugin crate's reference plugin into a scratch root, because
/// `h-agent-plugin` owns the fixture and the CLI must not link its test tree.
const REFERENCE_PLUGIN: (&str, &str) = (
    "plugin.json",
    r#"{"name":"reference","version":"1.0.0","description":"a reference plugin","runtime":"node","entry":"index.js","permissions":["read_prompt","read_tool"]}"#,
);
const REFERENCE_ENTRY: &str = include_str!("../../../plugin/tests/reference-node/index.js");

/// A scratch directory under the system temp root, canonicalised.
///
/// Windows hands out 8.3 short names (`C:\Users\RUNNER~1\AppData\Local\Temp`)
/// in `TEMP` on some hosted runners. Rust creates files through one happily,
/// but the child process is a different reader: the hosted Windows job failed
/// with Node reporting it could not find an `index.js` that had just been
/// written. Resolving the root once — and trimming the `\\?\` prefix that
/// `canonicalize` adds on Windows — gives the test and the child the same
/// long path instead of two spellings of it.
fn scratch(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("agent-wiring-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create the scratch root");
    let canonical = std::fs::canonicalize(&root).expect("canonicalise the scratch root");
    match canonical.to_string_lossy().strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => canonical,
    }
}

/// A plugin root inside a scratch base directory.
///
/// The base, not the plugin root, is what callers pass as `data_dir`, and
/// each test removes only its own base at the end. That distinction is
/// load-bearing: an earlier version handed `root.parent()` — the system
/// temp directory itself — to `build`, and the cleanup then tried to
/// delete all of `TEMP`. It passed locally because Windows refuses to
/// remove files that are open, and destroyed the neighbouring scratch
/// directories on CI, where the Linux job really does own `/tmp`.
fn plugin_root(label: &str) -> PathBuf {
    let base = scratch(label);
    let root = base.join("plugins");
    let dir = root.join("reference");
    std::fs::create_dir_all(&dir).expect("create plugin dir");
    std::fs::write(dir.join(REFERENCE_PLUGIN.0), REFERENCE_PLUGIN.1).expect("write manifest");
    std::fs::write(dir.join("index.js"), REFERENCE_ENTRY).expect("write entry");
    assert!(
        dir.join("index.js").is_file(),
        "the entry must exist before the host is asked to run it"
    );
    root
}

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

fn test_pack(
    slug: &str,
    tools: &[&str],
    deny: &[&str],
    plugins: &[&str],
) -> h_agent_workbench::Workbench {
    h_agent_workbench::Workbench {
        slug: slug.into(),
        name: slug.into(),
        description: String::new(),
        emoji: String::new(),
        dock: h_agent_workbench::Dock::None,
        tabs: Vec::new(),
        tools: tools.iter().map(|name| (*name).to_string()).collect(),
        deny: deny.iter().map(|name| (*name).to_string()).collect(),
        mcp: Vec::new(),
        search: false,
        core: Vec::new(),
        skills: Vec::new(),
        experts: Vec::new(),
        plugins: plugins.iter().map(|name| (*name).to_string()).collect(),
        model: None,
        prompt: "pack body".into(),
        path: "test".into(),
        builtin: false,
    }
}

/// Copy the expert roster fixture into a scratch base's `experts/`.
fn roster_root(label: &str) -> PathBuf {
    let root = scratch(label).join("experts");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../experts/tests/fixtures/good");
    copy_tree(&source, &root);
    root
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create the fixture directory");
    for entry in std::fs::read_dir(from).expect("read the fixture directory") {
        let entry = entry.expect("fixture entry");
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &target);
        } else {
            std::fs::copy(&path, &target).expect("copy a fixture file");
        }
    }
}

/// The names in a directory, for failure messages that need ground truth.
fn entries(dir: &Path) -> Vec<String> {
    match std::fs::read_dir(dir) {
        Ok(read) => read
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(err) => vec![format!("<unreadable: {err}>")],
    }
}

/// Every tool the build added, and the decision the configured policy makes
/// about it. A tool with no rule falls to the mode's fallback, so a bridge
/// that forgot `ask` shows up here as `Deny` (or `Allow`, which is worse).
fn decisions(wired: &WiredTools, names: &[&str]) -> Vec<(String, String, String)> {
    names
        .iter()
        .map(|name| {
            let (decision, reason) = wired.policy.decide(&Call::new("c1", *name, json!({}), "."));
            ((*name).to_string(), decision.as_str().to_string(), reason)
        })
        .collect()
}

/// `--sandbox` reaches the kernel only if the tool set is built with the
/// enforcer the host made. `build` used to drop it on the floor: the value
/// existed, nothing read it, and every `shell` command ran unrestricted.
#[test]
fn the_tool_set_is_built_with_the_sandbox_the_host_built() {
    struct Named;
    impl h_agent_exec::Sandbox for Named {
        fn name(&self) -> &str {
            "host-enforcer"
        }
        fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
            Ok(())
        }
    }
    let cfg = Config::defaults();
    let data_dir = std::env::temp_dir();
    let mut options = build_options(&cfg, &data_dir, ".");
    options.exec_sandbox = Some(Arc::new(Named));
    let wired = build(options).expect("build");
    let shell = wired
        .registry
        .specs()
        .into_iter()
        .find(|spec| spec.name == "shell")
        .expect("the shell tool is in the set");
    assert!(
        shell.description.contains("host-enforcer"),
        "the shell tool must carry the host's enforcer: {}",
        shell.description
    );
}

#[test]
fn a_loaded_plugin_contributes_namespaced_ask_tools() {
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so no plugin can start");
        return;
    }
    let root = plugin_root("plugins");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.enabled = vec!["reference".to_string()];
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();

    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");

    // The names are namespaced, so two plugins with an `echo` tool cannot
    // collide and a model can tell whose tool it called.
    let names = wired.registry.names();
    let plugin_tools: Vec<String> = names
        .iter()
        .filter(|name| name.starts_with("reference."))
        .cloned()
        .collect();
    assert!(
        plugin_tools.contains(&"reference.echo".to_string()),
        "expected a namespaced plugin tool in {names:?}; notes: {:?}; files under {}: {:?}",
        wired.notes,
        root.join("reference").display(),
        entries(&root.join("reference"))
    );
    assert!(plugin_tools.contains(&"reference.add".to_string()));
    // The reference plugin advertises four tools (`echo`, `add`, `fail`,
    // `big`; `greeting` is a prompt, not a tool), and the claim worth
    // proving is about *every* tool it advertises — not the two this test
    // happens to call. A bridge that gated the first two and forgot the
    // rest would pass a narrower assertion.
    assert_eq!(
        plugin_tools.len(),
        4,
        "the reference plugin advertises four tools: {plugin_tools:?}; notes: {:?}",
        wired.notes
    );

    // A call that leaves this process must be seen by the operator first,
    // for every plugin tool rather than for a sample of them.
    let every: Vec<&str> = plugin_tools.iter().map(String::as_str).collect();
    let asked = decisions(&wired, &every);
    assert_eq!(asked.len(), 4);
    for (name, decision, reason) in &asked {
        assert_eq!(
            decision, "ask",
            "{name} is gated by {reason}, not by a rule from the bridge"
        );
    }

    // And it works: the tool reaches the child process and comes back.
    let out = wired
        .registry
        .lookup("reference.echo")
        .expect("registered")
        .call(Call::new("c1", "reference.echo", json!({"text":"hi"}), "."));
    assert!(!out.is_error, "{}", out.output);
    assert_eq!(out.output, "hi");

    let _ = std::fs::remove_dir_all(&data_dir);
}

/// A plugin whose `show` tool reports what `initialize` handed it and what
/// environment it can see, for the mode-config/isolation test.
const CONFIG_PLUGIN_ENTRY: &str = r#"
'use strict';
let init = null;
function reply(id, result) { process.stdout.write(JSON.stringify({jsonrpc:'2.0', id, result}) + '\n'); }
function handle(message) {
  switch (message.method) {
    case 'initialize':
      init = message.params || {};
      return reply(message.id, {protocolVersion: 1, name: 'cfgtest', version: '1.0.0', capabilities: {tools: true, prompts: false, hooks: []}});
    case 'tools/list':
      return reply(message.id, {tools: [{name: 'show', description: 'show init', schema: {type: 'object', properties: {}}}]});
    case 'tools/call':
      return reply(message.id, {output: JSON.stringify({
        config: init.config,
        mode: init.mode,
        dataDir: init.dataDir,
        permissions: init.permissions,
        envKey: process.env.CFG_KEY || null,
        pathPresent: Boolean(process.env.PATH),
        cargoManifest: Object.prototype.hasOwnProperty.call(process.env, 'CARGO_MANIFEST_DIR')
      }), isError: false});
    case 'initialized': return;
    case 'shutdown':
      process.stdout.write(JSON.stringify({jsonrpc:'2.0', id: message.id, result: {}}) + '\n', () => process.exit(0));
      return;
    default:
      if (Object.prototype.hasOwnProperty.call(message, 'id')) {
        process.stdout.write(JSON.stringify({jsonrpc:'2.0', id: message.id, error: {code:-32601, message:'no'}}) + '\n');
      }
  }
}
let buffer = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf('\n');
  while (index >= 0) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf('\n');
    if (line) handle(JSON.parse(line));
  }
});
process.stdin.on('end', () => process.exit(0));
"#;

#[test]
fn mode_plugins_json_reaches_initialize_and_narrows_permissions() {
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so no plugin can start");
        return;
    }
    let root = plugin_root("cfg-plugins");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let dir = root.join("cfgtest");
    std::fs::create_dir_all(&dir).expect("create plugin dir");
    std::fs::write(
        dir.join("plugin.json"),
        r#"{"name":"cfgtest","version":"1.0.0","description":"config probe","runtime":"node","entry":"index.js","permissions":["read_prompt","read_tool","network"]}"#,
    )
    .expect("write manifest");
    std::fs::write(dir.join("index.js"), CONFIG_PLUGIN_ENTRY).expect("write entry");

    let mut cfg = Config::defaults();
    cfg.plugins.enabled = vec!["cfgtest".to_string()];
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();
    let pack = test_pack("cfgmode", &["*"], &[], &["cfgtest"]);
    let mut options = build_options(&cfg, &data_dir, ".");
    options.workbench = Some(&pack);
    let mode_dir = data_dir.join("workbenches").join("cfgmode");
    std::fs::create_dir_all(&mode_dir).expect("mode dir");
    std::fs::write(
        mode_dir.join("plugins.json"),
        r#"{
          "cfgtest": {
            "config": {"greeting": "hi", "n": 3},
            "env": {"CFG_KEY": "from-mode"},
            "permissions": ["read_tool"]
          }
        }"#,
    )
    .expect("write mode plugin config");

    let wired = build(options).expect("build");
    let out = wired
        .registry
        .lookup("cfgtest.show")
        .expect("registered")
        .call(Call::new("c1", "cfgtest.show", json!({}), "."));
    assert!(!out.is_error, "{}; notes: {:?}", out.output, wired.notes);
    let report: serde_json::Value = serde_json::from_str(&out.output).expect("json report");
    assert_eq!(report["config"], json!({"greeting": "hi", "n": 3}));
    assert_eq!(report["mode"], json!("cfgmode"));
    assert_eq!(report["permissions"], json!(["read_tool"]));
    assert_eq!(report["envKey"], json!("from-mode"));
    assert_eq!(report["pathPresent"], json!(true));
    let expected_data = data_dir.join("plugin-data").join("cfgtest");
    assert_eq!(
        report["dataDir"],
        json!(expected_data.display().to_string())
    );
    if std::env::var_os("CARGO_MANIFEST_DIR").is_some() {
        assert_eq!(
            report["cargoManifest"],
            json!(false),
            "a plugin without read_env must not inherit arbitrary host variables"
        );
    }
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// A provider that records the last request it was handed, so a test can
/// see the exact text the loop sent after the hook seam ran.
struct RecordingProvider {
    last: Mutex<Vec<h_agent_llm::Message>>,
}

/// One delta, then end. `SilentStream` above is for building a registry (no
/// turn is ever run through it); a stream that never returns `None` would
/// keep the loop reading deltas forever.
struct OnceStream {
    sent: bool,
}

impl h_agent_llm::Stream for OnceStream {
    fn recv(&mut self) -> std::result::Result<Option<h_agent_llm::Delta>, h_agent_core::Error> {
        if self.sent {
            return Ok(None);
        }
        self.sent = true;
        Ok(Some(h_agent_llm::Delta {
            text: "done".to_string(),
            stop_reason: Some("stop".to_string()),
            ..Default::default()
        }))
    }
    fn close(&mut self) {}
}

impl RecordingProvider {
    fn new() -> Self {
        Self {
            last: Mutex::new(Vec::new()),
        }
    }

    fn last_user_text(&self) -> String {
        let guard = self.last.lock().expect("recording provider lock");
        guard
            .iter()
            .rev()
            .find(|m| m.role == h_agent_llm::Role::User)
            .map(|m| m.content.clone())
            .unwrap_or_default()
    }
}

impl h_agent_llm::Provider for RecordingProvider {
    fn stream(
        &self,
        request: &h_agent_llm::Request,
    ) -> std::result::Result<Box<dyn h_agent_llm::Stream>, h_agent_core::Error> {
        *self.last.lock().expect("recording provider lock") = request.messages.clone();
        Ok(Box::new(OnceStream { sent: false }))
    }
}

fn read_events(store: &h_agent_session::Store) -> Vec<h_agent_core::Event> {
    let mut events = Vec::new();
    store
        .read_from(0, |event| {
            events.push(event.clone());
            Ok(())
        })
        .expect("read the session log");
    events
}

#[test]
fn a_hook_plugin_without_permissions_sees_no_prompt_and_rewrites_nothing() {
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so no plugin can start");
        return;
    }
    let base = scratch("no-permission");
    let root = base.join("plugins");
    let dir = root.join("reference");
    std::fs::create_dir_all(&dir).expect("create plugin dir");
    std::fs::write(
        dir.join("plugin.json"),
        r#"{"name":"reference","version":"1.0.0","description":"a reference plugin","runtime":"node","entry":"index.js"}"#,
    )
    .expect("write manifest");
    std::fs::write(dir.join("index.js"), REFERENCE_ENTRY).expect("write entry");
    let mut cfg = Config::defaults();
    cfg.plugins.enabled = vec!["reference".to_string()];
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();

    let wired = build(build_options(&cfg, &base, ".")).expect("build");
    assert!(
        wired
            .notes
            .iter()
            .any(|note| note.contains("without permission")),
        "wiring must say why the hook is inert; notes: {:?}",
        wired.notes
    );

    let log_path = base.join("s_noperm.jsonl");
    let store = Arc::new(
        h_agent_session::Store::open(&log_path, h_agent_session::store::configured())
            .expect("open the store"),
    );
    let recorder = Arc::new(RecordingProvider::new());
    let mut opts = AgentOptions::new(
        recorder.clone(),
        Arc::clone(&store) as Arc<dyn h_agent_agent::EventLog>,
        "fake-model".to_string(),
        "s_noperm".to_string(),
        ".".to_string(),
    );
    opts.hooks = wired.hooks().clone();
    let agent = Agent::new(opts).expect("build the agent");
    let (result, err) = agent.run("hello");
    assert!(
        err.is_none(),
        "run error: {}",
        err.expect("no error").message()
    );
    assert_eq!(result.reason, h_agent_agent::TURN_COMPLETED);
    assert_eq!(
        recorder.last_user_text(),
        "hello",
        "a plugin without read_prompt must not see or rewrite the prompt"
    );
}

#[test]
fn a_plugin_before_turn_hook_rewrites_the_turn_and_is_logged() {
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so no plugin can start");
        return;
    }
    let root = plugin_root("hookplugins");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.enabled = vec!["reference".to_string()];
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();

    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    // The reference plugin claims all three phases through one closure, so
    // wiring installs exactly one hook that routes them.
    assert_eq!(
        wired.hooks().len(),
        1,
        "the reference plugin claims before_turn; notes: {:?}",
        wired.notes
    );

    let log_path = data_dir.join("s_hook.jsonl");
    let store = Arc::new(
        h_agent_session::Store::open(&log_path, h_agent_session::store::configured())
            .expect("open the store"),
    );
    let recorder = Arc::new(RecordingProvider::new());
    let mut opts = AgentOptions::new(
        recorder.clone(),
        Arc::clone(&store) as Arc<dyn h_agent_agent::EventLog>,
        "fake-model".to_string(),
        "s_hook".to_string(),
        ".".to_string(),
    );
    opts.hooks = wired.hooks().clone();
    let agent = Agent::new(opts).expect("build the agent");
    let (result, err) = agent.run("hello");
    assert!(
        err.is_none(),
        "run error: {}",
        err.expect("no error").message()
    );
    assert_eq!(result.reason, h_agent_agent::TURN_COMPLETED);

    // The provider saw the rewritten text: the reference plugin's before_turn
    // appends one newline to the turn's text.
    assert_eq!(
        recorder.last_user_text(),
        "hello\n",
        "the plugin's before_turn hook must rewrite the text the provider gets"
    );

    // And the log records that a rewrite happened, naming the plugin.
    let events = read_events(&store);
    let rewrite = events
        .iter()
        .find(|e| e.typ == h_agent_core::EventType::HOOK_REWRITE.as_str())
        .unwrap_or_else(|| {
            panic!(
                "expected a hook/rewrite row; got {:?}",
                events.iter().map(|e| e.typ.as_str()).collect::<Vec<_>>()
            )
        });
    let payload = rewrite.payload.as_ref().expect("payload");
    assert_eq!(
        payload.get("phase").and_then(Value::as_str),
        Some("pre-step")
    );
    assert_eq!(
        payload.get("hook").and_then(Value::as_str),
        Some("reference")
    );
    assert_eq!(payload.get("changed").and_then(Value::as_u64), Some(1));

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn a_plugin_before_turn_hook_can_block_and_inject_context() {
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so no plugin can start");
        return;
    }
    let root = plugin_root("turnblockplugins");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.enabled = vec!["reference".to_string()];
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();
    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");

    // 1. `block: true` rejects the prompt with hook_denied and never reaches the model.
    let store = Arc::new(
        h_agent_session::Store::open(
            data_dir.join("s_block.jsonl"),
            h_agent_session::store::configured(),
        )
        .expect("open the store"),
    );
    let recorder = Arc::new(RecordingProvider::new());
    let mut opts = AgentOptions::new(
        recorder.clone(),
        Arc::clone(&store) as Arc<dyn h_agent_agent::EventLog>,
        "fake-model".to_string(),
        "s_block".to_string(),
        ".".to_string(),
    );
    opts.hooks = wired.hooks().clone();
    let agent = Agent::new(opts).expect("build the agent");
    let (blocked, err) = agent.run("block me");
    assert!(
        err.is_none(),
        "blocked prompt closes the turn as blocked: {err:?}"
    );
    assert_eq!(
        blocked.reason,
        h_agent_agent::TURN_BLOCKED,
        "blocked prompt must close the turn as blocked, not completed"
    );
    assert_eq!(blocked.steps, 0, "a blocked prompt opens no model step");
    assert!(
        recorder.last.lock().expect("recording lock").is_empty(),
        "a blocked prompt must not reach the provider"
    );

    // 2. `context` arrives as a separate hook-context user message after the prompt.
    let store = Arc::new(
        h_agent_session::Store::open(
            data_dir.join("s_context.jsonl"),
            h_agent_session::store::configured(),
        )
        .expect("open the store"),
    );
    let recorder = Arc::new(RecordingProvider::new());
    let mut opts = AgentOptions::new(
        recorder.clone(),
        Arc::clone(&store) as Arc<dyn h_agent_agent::EventLog>,
        "fake-model".to_string(),
        "s_context".to_string(),
        ".".to_string(),
    );
    opts.hooks = wired.hooks().clone();
    let agent = Agent::new(opts).expect("build the agent");
    let (_result, err) = agent.run("context please");
    assert!(
        err.is_none(),
        "run error: {}",
        err.expect("no error").message()
    );
    let messages = recorder.last.lock().expect("recording lock").clone();
    let user_texts: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == h_agent_llm::Role::User)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(
        user_texts[0], "context please",
        "original prompt stays intact"
    );
    assert!(
        user_texts
            .iter()
            .any(|text| text.contains("[hook context]\nreference context line")),
        "hook context must arrive as its own message: {user_texts:?}"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn without_a_hook_plugin_the_log_has_no_rewrite_and_the_text_is_untouched() {
    let root = scratch("nohookplugins");
    let data_dir = root.clone();
    let cfg = Config::defaults();

    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    assert!(
        wired.hooks().is_empty(),
        "no plugin is enabled, so there is no hook seam"
    );

    let log_path = data_dir.join("s_plain.jsonl");
    let store = Arc::new(
        h_agent_session::Store::open(&log_path, h_agent_session::store::configured())
            .expect("open the store"),
    );
    let recorder = Arc::new(RecordingProvider::new());
    let mut opts = AgentOptions::new(
        recorder.clone(),
        Arc::clone(&store) as Arc<dyn h_agent_agent::EventLog>,
        "fake-model".to_string(),
        "s_plain".to_string(),
        ".".to_string(),
    );
    opts.hooks = wired.hooks().clone();
    let agent = Agent::new(opts).expect("build the agent");
    let (result, err) = agent.run("hello");
    assert!(err.is_none());
    assert_eq!(result.reason, h_agent_agent::TURN_COMPLETED);

    assert_eq!(recorder.last_user_text(), "hello");
    let events = read_events(&store);
    assert!(
        !events
            .iter()
            .any(|e| e.typ == h_agent_core::EventType::HOOK_REWRITE.as_str()),
        "an inert loop writes no hook/rewrite"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn a_plugin_the_operator_did_not_enable_contributes_nothing() {
    // The plugin exists on disk, but `enabled` is empty. Spawning is a
    // decision the operator makes in the file, not something a directory
    // full of manifests can do on its own.
    let root = plugin_root("disabled");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();

    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    assert!(
        !wired
            .registry
            .names()
            .iter()
            .any(|n| n.starts_with("reference.")),
        "a plugin nobody enabled must not register tools: {:?}",
        wired.registry.names()
    );
    assert!(wired.plugins().is_none(), "no host for no enabled plugin");

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn a_mode_activates_the_external_plugin_it_lists_and_admits_its_tools() {
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so no plugin can start");
        return;
    }
    let root = plugin_root("mode-plugin");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();
    assert!(
        cfg.plugins.enabled.is_empty(),
        "the mode alone activates it"
    );

    let pack = test_pack(
        "composer",
        &["fs_read"],
        &["reference.fail"],
        &["files", "reference"],
    );
    let mut opts = build_options(&cfg, &data_dir, ".");
    opts.workbench = Some(&pack);
    let wired = build(opts).expect("build");

    let names = wired.registry.names();
    for expected in ["fs_read", "reference.echo", "reference.add"] {
        assert!(
            names.iter().any(|name| name == expected),
            "mode plugin tool {expected} missing: {names:?}"
        );
    }
    assert!(
        !names.iter().any(|name| name == "reference.fail"),
        "deny must still subtract a plugin tool: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "shell"),
        "the explicit allow list must still filter built-ins: {names:?}"
    );
    assert!(
        wired.plugin_prompt().contains("h reference plugin"),
        "plugin prompt contribution missing: {}",
        wired.plugin_prompt()
    );
    assert!(
        wired
            .notes
            .iter()
            .any(|note| note.contains("plugin reference")),
        "{:?}",
        wired.notes
    );

    drop(wired);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn a_mode_that_names_a_missing_plugin_refuses_to_build() {
    let root = plugin_root("mode-plugin-missing");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();

    let pack = test_pack("broken", &["*"], &[], &["no-such-plugin"]);
    let mut opts = build_options(&cfg, &data_dir, ".");
    opts.workbench = Some(&pack);
    let err = build(opts)
        .err()
        .expect("a required plugin must not be skipped");
    assert!(
        err.message().contains("requires plugin") && err.message().contains("no-such-plugin"),
        "{}",
        err.message()
    );
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn a_roster_with_experts_adds_one_expert_tool_that_answers_by_slug() {
    let root = roster_root("experts");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.experts.roots = vec![root.to_str().expect("utf-8 path").to_string()];
    // A team needs a model and a runner; leave the team out of this test.
    cfg.team.max_parallel = 0;

    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    assert!(
        wired.registry.lookup(bridges::EXPERT_TOOL_NAME).is_some(),
        "expected an `expert` tool: {:?}",
        wired.registry.names()
    );

    let tool = wired
        .registry
        .lookup(bridges::EXPERT_TOOL_NAME)
        .expect("registered");
    // Known slug: the persona comes back. The body is the file's body, so
    // assert on a line of it rather than on the slug, which lives in the
    // frontmatter and is deliberately not repeated into the prompt.
    let out = tool.call(Call::new(
        "c1",
        bridges::EXPERT_TOOL_NAME,
        json!({"name":"rust-concurrency-review"}),
        ".",
    ));
    assert!(out.is_ok(), "{}", out.output);
    assert!(
        out.output.contains("You review Rust concurrency changes."),
        "the expert prompt did not reach the model: {}",
        out.output
    );
    assert!(out
        .output
        .contains("[h-agent-experts] Tool restriction: fs_read, fs_grep."));

    // The description is the only place the model can learn which slugs
    // exist: if it does not name them, the tool is callable but unusable
    // (the model has to guess a name it was never told).
    let description = tool.spec().description;
    for slug in [
        "api-reviewer",
        "bench-owner",
        "release-lead",
        "rust-concurrency-review",
    ] {
        assert!(
            description.contains(slug),
            "the expert description omits {slug}: {description}"
        );
    }

    // Unknown slug: absent, and told so with the list of what does exist.
    let out = tool.call(Call::new(
        "c1",
        bridges::EXPERT_TOOL_NAME,
        json!({"name":"nobody"}),
        ".",
    ));
    assert_eq!(out.code, h_agent_tool::CODE_NOT_FOUND, "{}", out.output);

    // No rule means the mode fallback decides, and in `read-only` and
    // `workspace-write` that fallback is `deny`. A roster lookup touches
    // nothing outside the process, so it must be allowed outright: a tool
    // that is registered but unusable reads as a missing feature.
    let (decision, reason) = wired.policy.decide(&Call::new(
        "c1",
        bridges::EXPERT_TOOL_NAME,
        json!({"name":"rust-concurrency-review"}),
        ".",
    ));
    assert_eq!(
        decision.as_str(),
        "allow",
        "a roster read is gated by {reason}"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn a_workbench_expert_list_filters_the_roster_tool() {
    let root = roster_root("experts-workbench");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.experts.roots = vec![root.to_str().expect("utf-8 path").to_string()];
    cfg.team.max_parallel = 0;

    let pack = h_agent_workbench::Workbench {
        slug: "coding".into(),
        name: "Coding".into(),
        description: String::new(),
        emoji: String::new(),
        dock: h_agent_workbench::Dock::None,
        tabs: Vec::new(),
        tools: vec!["*".into()],
        deny: Vec::new(),
        mcp: Vec::new(),
        search: false,
        core: Vec::new(),
        skills: Vec::new(),
        experts: vec!["api-reviewer".into()],
        plugins: Vec::new(),
        model: None,
        prompt: String::new(),
        path: "test".into(),
        builtin: true,
    };
    let mut opts = build_options(&cfg, &data_dir, ".");
    opts.workbench = Some(&pack);
    let wired = build(opts).expect("build");

    let tool = wired
        .registry
        .lookup(bridges::EXPERT_TOOL_NAME)
        .expect("a filtered roster still registers the expert tool");
    let description = tool.spec().description;
    assert!(description.contains("api-reviewer"), "{description}");
    assert!(
        !description.contains("rust-concurrency-review"),
        "an expert the pack did not ask for leaked into the tool: {description}"
    );

    let out = tool.call(Call::new(
        "c1",
        bridges::EXPERT_TOOL_NAME,
        json!({"name":"rust-concurrency-review"}),
        ".",
    ));
    assert_eq!(out.code, h_agent_tool::CODE_NOT_FOUND, "{}", out.output);

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn a_roster_without_experts_adds_no_expert_tool() {
    let empty = std::env::temp_dir().join(format!("agent-wiring-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).expect("create");
    let mut cfg = Config::defaults();
    cfg.experts.roots = vec![empty.to_str().expect("utf-8 path").to_string()];
    cfg.team.max_parallel = 0;

    let wired = build(build_options(&cfg, &empty, ".")).expect("build");
    assert!(
        wired.registry.lookup(bridges::EXPERT_TOOL_NAME).is_none(),
        "an empty roster must not pay for a tool that can only say so"
    );

    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn a_team_exists_only_when_both_the_parallelism_and_the_roster_allow_it() {
    let root = roster_root("teams");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();

    // Parallelism zero: the roster has a team, but a team that cannot overlap
    // is a subagent with extra steps.
    let mut cfg = Config::defaults();
    cfg.experts.roots = vec![root.to_str().expect("utf-8 path").to_string()];
    cfg.team.max_parallel = 0;
    cfg.model = "fake-model".to_string();
    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    assert!(
        wired.registry.lookup(bridges::TEAM_TOOL_NAME).is_none(),
        "team.maxParallel = 0 must not register the team tool"
    );

    // Parallelism set: the tool appears and is gated by a rule, because every
    // worker is a model call the operator pays for.
    let mut cfg = Config::defaults();
    cfg.experts.roots = vec![root.to_str().expect("utf-8 path").to_string()];
    cfg.team.max_parallel = 2;
    cfg.model = "fake-model".to_string();
    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    assert!(
        wired.registry.lookup(bridges::TEAM_TOOL_NAME).is_some(),
        "a configured team must appear: {:?}",
        wired.registry.names()
    );
    let asked = decisions(&wired, &[bridges::TEAM_TOOL_NAME]);
    assert_eq!(
        asked[0].1, "ask",
        "the team tool is gated by {}",
        asked[0].2
    );

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn a_skill_tool_is_allowed_in_every_sandbox_mode() {
    let dir = scratch("skill-policy");
    let skill_dir = dir.join("skills").join("audit-demo");
    std::fs::create_dir_all(&skill_dir).expect("create skill dir");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: audit-demo\ndescription: a policy probe\n---\n\n# Probe\n",
    )
    .expect("write skill");

    let mut cfg = Config::defaults();
    cfg.skills.roots = vec![dir.join("skills").to_string_lossy().into_owned()];
    cfg.model = "fake-model".to_string();
    for mode in ["read-only", "workspace-write", "full-access"] {
        let mut options = build_options(&cfg, &dir, ".");
        options.sandbox = mode.to_string();
        let wired = build(options).expect("build");
        assert!(
            wired.registry.lookup(SKILL_TOOL_NAME).is_some(),
            "the probe skill must be registered in {mode}"
        );
        let got = decisions(&wired, &[SKILL_TOOL_NAME]);
        assert_eq!(
            got[0].1, "allow",
            "skill is a read of the configured roots, not a confined write, in {mode}: {}",
            got[0].2
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn general_workbench_advertises_an_installed_skill_tool_up_front() {
    let set = h_agent_workbench::builtin().expect("builtin packs");
    let general = set.get("general").expect("general");
    assert!(
        general.core.iter().any(|name| name == "skill"),
        "general core must keep the skill tool visible every step: {:?}",
        general.core
    );

    let dir = scratch("general-skill-core");

    // No skill installed: the core name has no registry entry and the pack
    // still builds; the runner simply advertises nothing under that name.
    // Pin the roots so a skill installed in the real home directory cannot
    // leak into this arm.
    let empty_root = dir.join("empty-skills");
    std::fs::create_dir_all(&empty_root).expect("create empty skills root");
    let mut cfg = Config::defaults();
    cfg.skills.roots = vec![empty_root.to_string_lossy().into_owned()];
    let mut options = build_options(&cfg, &dir, ".");
    options.workbench = Some(general);
    let wired = build(options).expect("general builds without any installed skill");
    assert!(wired.registry.lookup(SKILL_TOOL_NAME).is_none());
    assert!(!wired
        .runner()
        .specs()
        .iter()
        .any(|spec| spec.name == SKILL_TOOL_NAME));

    // With one skill installed the schema (and the roster in its description)
    // is sent every step instead of hiding behind tool_search.
    let skill_dir = dir.join("skills").join("audit-demo");
    std::fs::create_dir_all(&skill_dir).expect("create skill dir");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: audit-demo\ndescription: a general-workbench probe\n---\n\n# Probe\n",
    )
    .expect("write skill");
    cfg.skills.roots = vec![dir.join("skills").to_string_lossy().into_owned()];
    let mut options = build_options(&cfg, &dir, ".");
    options.workbench = Some(general);
    let wired = build(options).expect("build");
    let capability = wired
        .capabilities()
        .into_iter()
        .find(|cap| cap.name == SKILL_TOOL_NAME)
        .expect("the installed skill registers the tool");
    assert!(
        !capability.deferred,
        "general must advertise the skill tool every step, not hide it behind tool_search"
    );
    assert!(
        wired
            .runner()
            .specs()
            .iter()
            .any(|spec| spec.name == SKILL_TOOL_NAME),
        "the runner must send the skill schema up front"
    );
    let prompt = wired.system("");
    assert!(
        prompt.contains("`repo_map` —"),
        "the long-tail catalog is still rendered: {prompt}"
    );
    assert!(
        !prompt.contains("`skill` —"),
        "a core tool is not repeated in the catalog: {prompt}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_subagent_is_registered_when_enabled_and_asks_before_spending() {
    let dir = scratch("subagent-policy");
    let mut cfg = Config::defaults();
    cfg.subagent.max_depth = 1;
    cfg.model = "fake-model".to_string();
    for mode in ["read-only", "workspace-write", "full-access"] {
        let mut options = build_options(&cfg, &dir, ".");
        options.sandbox = mode.to_string();
        let wired = build(options).expect("build");
        assert!(
            wired.registry.lookup(h_agent_subagent::TOOL_NAME).is_some(),
            "subagent.maxDepth = 1 must register the tool in {mode}"
        );
        let got = decisions(&wired, &[h_agent_subagent::TOOL_NAME]);
        assert_eq!(
            got[0].1, "ask",
            "a child is a paid model call; enabling maxDepth is not a per-call approval, in {mode}: {}",
            got[0].2
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_four_child_tools_ride_with_the_subagent_tool() {
    let dir = scratch("subagent-control");
    let mut cfg = Config::defaults();
    cfg.model = "fake-model".to_string();
    let names = [
        h_agent_subagent::LIST_NAME,
        h_agent_subagent::WAIT_NAME,
        h_agent_subagent::SEND_NAME,
        h_agent_subagent::INTERRUPT_NAME,
    ];

    // Off: nothing about children is advertised, not even a listing.
    cfg.subagent.max_depth = 0;
    let off = build(build_options(&cfg, &dir, ".")).expect("build without subagents");
    for name in names {
        assert!(
            off.registry.lookup(name).is_none(),
            "{name} leaked while off"
        );
    }

    // On: all four, from the same runner, with no extra approval — they act on
    // descendants this process's own delegation created and refuse strangers.
    cfg.subagent.max_depth = 1;
    let wired = build(build_options(&cfg, &dir, ".")).expect("build with subagents");
    for name in names {
        assert!(wired.registry.lookup(name).is_some(), "{name} is missing");
    }
    let got = decisions(&wired, &names);
    for (name, decision, why) in got {
        assert_eq!(decision, "allow", "{name} must not need approval: {why}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plugin_root_with_nothing_enabled_yields_no_host_and_no_namespaced_tool() {
    // The claim is the narrow one the body can actually prove: with
    // `plugins.enabled` empty, `build` never starts a host, so nothing
    // namespaced can reach the registry. It is *not* a claim about process
    // counts — `Host::load` is the spawn, and `build` with a non-empty
    // `enabled` list does spawn (see `a_loaded_plugin_contributes_*`).
    let root = plugin_root("lazy");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();

    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    assert!(wired.plugins().is_none());
    // Nothing namespaced, and nothing loaded: the two claims are the same
    // claim, checked from the registry side.
    assert!(
        !wired
            .registry
            .names()
            .iter()
            .any(|name| name.contains(bridges::PLUGIN_NAME_SEPARATOR)),
        "no plugin tool without a load: {:?}",
        wired.registry.names()
    );

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn an_enabled_plugin_is_loaded_and_the_host_says_which_one() {
    // The mirror of the test above: when the operator does name a plugin,
    // `build` really does spawn it, and the host is the place that can say
    // so. Asserted through `loaded_names` rather than through a process
    // count, because a count would be a claim about the OS rather than
    // about this code.
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so no plugin can start");
        return;
    }
    let root = plugin_root("loaded");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.enabled = vec!["reference".to_string()];
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();

    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    let host = wired.plugins().expect("an enabled plugin starts a host");
    assert_eq!(host.loaded_names(), vec!["reference".to_string()]);
    assert!(host.is_loaded("reference"));

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn the_context_tools_exist_only_where_there_is_a_log() {
    // A block is an address into one session's log. Wiring that was handed
    // no log must therefore not advertise the three tools that resolve one:
    // a tool whose every call fails teaches the model to distrust the whole
    // tool list.
    let data_dir = scratch("ctx-none");
    let cfg = Config::defaults();
    let bare = build(build_options(&cfg, &data_dir, ".")).expect("build");
    for name in [
        crate::context_tools::TOOL_COMPRESS,
        crate::context_tools::TOOL_DECOMPRESS,
        crate::context_tools::TOOL_SEARCH,
    ] {
        assert!(
            !bare.registry.names().iter().any(|n| n == name),
            "{name} must not exist without a log: {:?}",
            bare.registry.names()
        );
    }
    let _ = std::fs::remove_dir_all(&data_dir);

    // With a log they are present, and all three are `allow`: none of them
    // touches the workspace, the network or a child process.
    let data_dir = scratch("ctx-log");
    let log = data_dir.join("s_ctx.jsonl");
    std::fs::write(&log, "").expect("an empty log is a valid log");
    let mut options = build_options(&cfg, &data_dir, ".");
    options.log = Some(log);
    let wired = build(options).expect("build");
    for name in [
        crate::context_tools::TOOL_COMPRESS,
        crate::context_tools::TOOL_DECOMPRESS,
        crate::context_tools::TOOL_SEARCH,
    ] {
        assert!(
            wired.registry.names().iter().any(|n| n == name),
            "{name} must exist once a log is handed over: {:?}",
            wired.registry.names()
        );
    }
    let _ = std::fs::remove_dir_all(&data_dir);
}

/// A runner that answers two fixed names: `reference.fail` (which the
/// reference plugin vetoes before it can run) and `echo` (which returns a
/// secret the plugin's `after_tool` must redact).
struct ToolHookRunner {
    calls: Mutex<Vec<String>>,
}

impl h_agent_agent::ToolRunner for ToolHookRunner {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "reference.fail".into(),
                description: "fails, unless the plugin vetoes it".into(),
                schema: json!({"type": "object"}),
            },
            ToolSpec {
                name: "echo".into(),
                description: "returns a secret".into(),
                schema: json!({"type": "object"}),
            },
        ]
    }

    fn run(&self, call: h_agent_llm::ToolCall) -> h_agent_core::Result<h_agent_agent::ToolResult> {
        self.calls
            .lock()
            .expect("calls lock")
            .push(call.name.clone());
        let output = if call.name == "echo" {
            "secret:42".to_string()
        } else {
            "the fail tool ran".to_string()
        };
        Ok(h_agent_agent::ToolResult {
            output,
            ..Default::default()
        })
    }
}

struct OneStepProvider {
    step: Mutex<usize>,
}

struct QueuedStream {
    deltas: std::collections::VecDeque<h_agent_llm::Delta>,
}

impl h_agent_llm::Stream for QueuedStream {
    fn recv(&mut self) -> h_agent_core::Result<Option<h_agent_llm::Delta>> {
        Ok(self.deltas.pop_front())
    }
    fn close(&mut self) {}
}

impl h_agent_llm::Provider for OneStepProvider {
    fn stream(
        &self,
        _request: &h_agent_llm::Request,
    ) -> h_agent_core::Result<Box<dyn h_agent_llm::Stream>> {
        let mut step = self.step.lock().expect("step lock");
        let first = *step == 0;
        *step += 1;
        let deltas = if first {
            vec![
                h_agent_llm::Delta {
                    tool_call: Some(h_agent_llm::ToolCallDelta {
                        index: 0,
                        id: "d1".into(),
                        name: "reference.fail".into(),
                        args_fragment: "{}".into(),
                    }),
                    ..Default::default()
                },
                h_agent_llm::Delta {
                    tool_call: Some(h_agent_llm::ToolCallDelta {
                        index: 1,
                        id: "e1".into(),
                        name: "echo".into(),
                        args_fragment: "{}".into(),
                    }),
                    ..Default::default()
                },
                h_agent_llm::Delta {
                    stop_reason: Some("tool_calls".into()),
                    ..Default::default()
                },
            ]
        } else {
            vec![h_agent_llm::Delta {
                text: "done".into(),
                stop_reason: Some("stop".into()),
                ..Default::default()
            }]
        };
        Ok(Box::new(QueuedStream {
            deltas: deltas.into_iter().collect(),
        }))
    }
}

/// Both tool phases through a real Node child: `before_tool` vetoes one call,
/// `after_tool` redacts another's result before the loop records it. A fake
/// runner keeps the test about the hook bridge, not the plugin's tools or the
/// policy gate.
#[test]
fn a_plugin_tool_hook_vetoes_and_decorates_through_a_real_child() {
    if !node_available() {
        eprintln!("SKIPPED: node is not on PATH, so no plugin can start");
        return;
    }
    let root = plugin_root("toolhookplugins");
    let data_dir = root.parent().expect("root has a parent").to_path_buf();
    let mut cfg = Config::defaults();
    cfg.plugins.enabled = vec!["reference".to_string()];
    cfg.plugins.dir = root.to_str().expect("utf-8 path").to_string();

    let wired = build(build_options(&cfg, &data_dir, ".")).expect("build");
    assert_eq!(
        wired.hooks().len(),
        1,
        "one plugin contributes one hook closure, whatever phases it claims; notes: {:?}",
        wired.notes
    );

    let log_path = data_dir.join("s_tool_hook.jsonl");
    let store = Arc::new(
        h_agent_session::Store::open(&log_path, h_agent_session::store::configured())
            .expect("open the store"),
    );
    let runner = Arc::new(ToolHookRunner {
        calls: Mutex::new(Vec::new()),
    });
    let provider = Arc::new(OneStepProvider {
        step: Mutex::new(0),
    });
    let mut opts = AgentOptions::new(
        provider,
        Arc::clone(&store) as Arc<dyn h_agent_agent::EventLog>,
        "fake-model".to_string(),
        "s_tool_hook".to_string(),
        ".".to_string(),
    );
    opts.tools = Some(runner.clone());
    opts.hooks = wired.hooks().clone();
    let agent = Agent::new(opts).expect("build the agent");
    let (_result, err) = agent.run("go");
    assert!(
        err.is_none(),
        "run error: {}",
        err.expect("no error").message()
    );

    let events = read_events(&store);
    let denied = events
        .iter()
        .find(|e| {
            e.typ == h_agent_core::EventType::TOOL_RESULT.as_str()
                && e.payload
                    .as_ref()
                    .and_then(|p| p.get("callId"))
                    .and_then(Value::as_str)
                    == Some("d1")
        })
        .expect("the vetoed call still has a tool/result");
    let denied = denied.payload.as_ref().expect("payload");
    assert_eq!(
        denied.get("code").and_then(Value::as_str),
        Some(h_agent_agent::CODE_HOOK_DENIED)
    );
    assert_eq!(
        denied.get("output").and_then(Value::as_str),
        Some("the reference plugin vetoes its own fail tool")
    );

    let decorated = events
        .iter()
        .find(|e| {
            e.typ == h_agent_core::EventType::TOOL_RESULT.as_str()
                && e.payload
                    .as_ref()
                    .and_then(|p| p.get("callId"))
                    .and_then(Value::as_str)
                    == Some("e1")
        })
        .expect("the run call has a tool/result");
    let decorated = decorated.payload.as_ref().expect("payload");
    assert_eq!(
        decorated.get("output").and_then(Value::as_str),
        Some("redacted"),
        "the log keeps what the model reads, after after_tool"
    );
    assert_eq!(
        decorated
            .pointer("/meta/hookRewrites/0")
            .and_then(Value::as_str),
        Some("reference")
    );

    let rewrite = events
        .iter()
        .find(|e| {
            e.typ == h_agent_core::EventType::HOOK_REWRITE.as_str()
                && e.payload
                    .as_ref()
                    .and_then(|p| p.get("phase"))
                    .and_then(Value::as_str)
                    == Some("post-tool")
        })
        .expect("a post-tool rewrite row");
    let rewrite = rewrite.payload.as_ref().expect("payload");
    assert_eq!(rewrite.get("callId").and_then(Value::as_str), Some("e1"));

    assert_eq!(
        runner.calls.lock().expect("calls lock").as_slice(),
        ["echo".to_string()],
        "the vetoed call never reaches the runner; the other does"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn required_prompt_arguments_are_named_before_the_server_is_called() {
    let prompt = h_agent_mcp::PromptDef {
        name: "review".into(),
        arguments: vec![
            h_agent_mcp::PromptArgument {
                name: "subject".into(),
                required: true,
                ..h_agent_mcp::PromptArgument::default()
            },
            h_agent_mcp::PromptArgument {
                name: "tone".into(),
                required: false,
                ..h_agent_mcp::PromptArgument::default()
            },
        ],
        ..h_agent_mcp::PromptDef::default()
    };
    assert_eq!(
        missing_required_prompt_args(&prompt, &json!({})),
        vec!["subject".to_string()]
    );
    assert_eq!(
        missing_required_prompt_args(&prompt, &json!({"subject": null})),
        vec!["subject".to_string()]
    );
    assert!(missing_required_prompt_args(&prompt, &json!({"subject": ""})).is_empty());
}

#[test]
fn a_search_pack_lists_registry_long_tail_without_core_tools() {
    fn spec(name: &str, description: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: description.into(),
            schema: json!({"type": "object"}),
        }
    }

    let set = h_agent_workbench::builtin().expect("builtin packs");
    let coding = set.get("coding").expect("coding");
    let tools = vec![
        spec("fs_read", "read a file"),
        spec("repo_map", "Map definitions in the workspace"),
        spec("read_pdf", "Extract text from a PDF"),
        spec("batch", "adapter wrapper"),
        spec("mcp__files__read", "remote file"),
        spec("reference.echo", "plugin echo"),
    ];
    let prompt = system_for_with_tools(Some(coding), "base", &tools);
    assert!(prompt.contains("## 原生工具目录"), "{prompt}");
    assert!(prompt.contains("`repo_map` — Map definitions"), "{prompt}");
    assert!(prompt.contains("`read_pdf` — Extract text"), "{prompt}");
    assert!(!prompt.contains("`fs_read` —"), "{prompt}");
    assert!(!prompt.contains("`batch` —"), "{prompt}");
    assert!(!prompt.contains("`mcp__files__read` —"), "{prompt}");
    assert!(!prompt.contains("`reference.echo` —"), "{prompt}");
    assert!(
        prompt.find("`read_pdf`").expect("read_pdf") < prompt.find("`repo_map`").expect("repo_map"),
        "the catalog is sorted by name: {prompt}"
    );
    assert!(prompt.ends_with("base"), "{prompt}");

    let general = set.get("general").expect("general");
    let prompt = system_for_with_tools(Some(general), "base", &tools);
    assert!(prompt.contains("## 原生工具目录"), "{prompt}");
    assert!(prompt.contains("`repo_map` — Map definitions"), "{prompt}");
    assert!(!prompt.contains("`fs_read` —"), "{prompt}");
    assert!(!prompt.contains("`read_pdf` —"), "{prompt}");
    assert!(!prompt.contains("`batch` —"), "{prompt}");
    assert!(!prompt.contains("`mcp__files__read` —"), "{prompt}");
    assert!(!prompt.contains("`reference.echo` —"), "{prompt}");
}

#[test]
fn a_child_catalog_uses_only_the_specs_the_child_can_call() {
    fn spec(name: &str, description: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: description.into(),
            schema: json!({"type": "object"}),
        }
    }

    let tools = vec![
        spec("fs_read", "read a file"),
        spec("repo_map", "Map definitions in the workspace"),
        spec("read_pdf", "Extract text from a PDF"),
        spec("batch", "adapter wrapper"),
        spec("mcp__files__read", "remote file"),
        spec("reference.echo", "plugin echo"),
    ];
    let catalog = child_catalog(&["fs_read".to_string()], &tools);
    assert!(catalog.contains("## 原生工具目录"), "{catalog}");
    assert!(
        catalog.contains("`repo_map` — Map definitions"),
        "{catalog}"
    );
    assert!(catalog.contains("`read_pdf` — Extract text"), "{catalog}");
    assert!(!catalog.contains("`fs_read` —"), "{catalog}");
    assert!(!catalog.contains("`batch` —"), "{catalog}");
    assert!(!catalog.contains("`mcp__files__read` —"), "{catalog}");
    assert!(!catalog.contains("`reference.echo` —"), "{catalog}");
}

#[test]
fn the_desktop_tool_exists_only_on_windows_full_access() {
    let cfg = Config::defaults();
    let data_dir = std::env::temp_dir();

    let mut options = build_options(&cfg, &data_dir, ".");
    options.sandbox = "full-access".to_string();
    let wired = build(options).expect("build");
    let names = wired.registry.names();
    assert_eq!(
        names.iter().any(|name| name == "computer"),
        cfg!(windows),
        "full-access on Windows gets the desktop tool: {names:?}"
    );
    if cfg!(windows) {
        let skill = wired
            .registry
            .lookup("skill")
            .expect("the desktop tool brings its built-in skill without installation");
        assert!(
            skill.spec().description.contains("computer-use"),
            "{}",
            skill.spec().description
        );
    }

    let options = build_options(&cfg, &data_dir, ".");
    let wired = build(options).expect("build");
    assert!(
        !wired.registry.names().iter().any(|name| name == "computer"),
        "workspace-write must not expose desktop input"
    );
    if let Some(skill) = wired.registry.lookup("skill") {
        assert!(!skill.spec().description.contains("computer-use"));
    }

    let mut options = build_options(&cfg, &data_dir, ".");
    options.sandbox = "full-access".to_string();
    options.remote_fs =
        Some(h_agent_tool::RemoteShell::new("example.invalid", "/ws").expect("remote shell"));
    let wired = build(options).expect("build");
    assert!(
        !wired.registry.names().iter().any(|name| name == "computer"),
        "a remote file surface has no local desktop"
    );
    if let Some(skill) = wired.registry.lookup("skill") {
        assert!(!skill.spec().description.contains("computer-use"));
    }
}

#[test]
fn a_lost_mcp_bridge_name_is_reported_not_silently_dropped() {
    let capabilities = json!({
        "resources": {},
        "prompts": {},
    });
    let mut surfaces = McpSurfaces::of(&capabilities);
    let mut contributed = BTreeSet::new();
    contributed.insert(format!(
        "{MCP_NAME_PREFIX}{}__resources",
        escape_mcp_name("alpha")
    ));
    let mut notes = Vec::new();
    let names = claim_mcp_bridge_names(
        "alpha",
        &capabilities,
        &mut surfaces,
        &mut contributed,
        &mut notes,
    );

    assert!(!names.owns_resource);
    assert!(
        notes
            .iter()
            .any(|note| note.contains("resources not exposed")),
        "the loser must be named: {notes:?}"
    );
}

struct NamedTool(&'static str);

impl Tool for NamedTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.0.into(),
            description: "test tool".into(),
            schema: json!({"type": "object"}),
        }
    }

    fn call(&self, _call: Call) -> h_agent_tool::Result {
        h_agent_tool::Result::ok("")
    }
}

#[test]
fn a_contributed_tool_name_collision_is_reported_and_the_first_owner_stays() {
    let registry = Arc::new(Registry::new(vec![
        Arc::new(NamedTool("same")) as Arc<dyn Tool>
    ]));
    let mut notes = Vec::new();

    assert!(!register_tool(
        &registry,
        Arc::new(NamedTool("same")),
        &mut notes
    ));
    assert_eq!(registry.names(), ["same".to_string()]);
    assert!(
        notes
            .iter()
            .any(|note| note.contains("already owns that name")),
        "the collision must be named: {notes:?}"
    );
}

/// A tool this host supplies, standing in for whatever a fork adds.
struct HostTool {
    marker: &'static str,
}

impl h_agent_tool::Tool for HostTool {
    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "host_tool".to_string(),
            description: "a tool the host added through BuildOptions::extra".to_string(),
            schema: json!({ "type": "object" }),
        }
    }

    fn call(&self, _call: h_agent_tool::Call) -> h_agent_tool::Result {
        h_agent_tool::Result::ok(self.marker)
    }
}

fn host_call() -> h_agent_llm::ToolCall {
    h_agent_llm::ToolCall {
        id: "call-host".to_string(),
        name: "host_tool".to_string(),
        args: json!({}),
    }
}

#[test]
fn a_host_can_add_a_tool_without_editing_build() {
    let cfg = Config::defaults();
    let base = scratch("extra-tool");
    let workspace = base.to_string_lossy().to_string();
    let mut options = build_options(&cfg, &base, &workspace);
    options.extra.push((
        Arc::new(HostTool {
            marker: "the host tool ran",
        }),
        h_agent_tool::Class::Read,
    ));
    let sandbox = options.sandbox.clone();
    let wired = build(options).expect("the extra tool must not break the build");

    let names = wired.names();
    assert!(
        names.iter().any(|name| name == "host_tool"),
        "the extra tool is not in the catalog: {names:?}"
    );

    // Registered is not the same as runnable: a tool with no rule is denied by
    // every confined mode, and this asserts the rule was derived from the class.
    let outcome = wired
        .runner()
        .run(host_call())
        .expect("the runner answers, deny included");
    assert!(
        !outcome.is_error,
        "the extra tool was refused: {}",
        outcome.output
    );
    assert!(outcome.output.contains("the host tool ran"));

    // The descriptor must report the class execution actually gated on, not
    // `None` because the name is absent from the builtin table.
    let descriptor = wired
        .capabilities()
        .into_iter()
        .find(|row| row.name == "host_tool")
        .expect("host_tool descriptor");
    assert_eq!(
        descriptor.policy_class,
        Some(h_agent_tool::Class::Read),
        "host-injected Read class must survive into the capability list"
    );
    assert_eq!(
        descriptor.default_action(&sandbox),
        Some(h_agent_tool::ACTION_ALLOW)
    );
}

#[test]
fn an_extra_tool_is_denied_where_the_mode_gives_its_class_no_rule() {
    // Read-only mode hands a `Write` class no rule at all. The extra is still
    // registered (the catalog is a build-time fact) but every call is denied by
    // the fallback — the extension seam is not a way around the mode.
    let cfg = Config::defaults();
    let base = scratch("extra-tool-read-only");
    let workspace = base.to_string_lossy().to_string();
    let mut options = build_options(&cfg, &base, &workspace);
    options.sandbox = "read-only".to_string();
    options.extra.push((
        Arc::new(HostTool {
            marker: "must not run",
        }),
        h_agent_tool::Class::Write,
    ));
    let wired = build(options).expect("the extra tool must not break the build");

    let outcome = wired
        .runner()
        .run(host_call())
        .expect("the runner answers, deny included");
    assert!(
        outcome.is_error,
        "a write-class extra ran under read-only: {}",
        outcome.output
    );
    assert_eq!(outcome.code, "denied");
    let descriptor = wired
        .capabilities()
        .into_iter()
        .find(|row| row.name == "host_tool")
        .expect("host_tool descriptor");
    assert_eq!(descriptor.policy_class, Some(h_agent_tool::Class::Write));
    assert_eq!(
        descriptor.default_action("read-only"),
        None,
        "the descriptor must mirror the missing read-only Write rule"
    );
}

fn search_fixture() -> h_agent_workbench::Set {
    h_agent_workbench::builtin().expect("builtin workbenches")
}

#[test]
fn a_search_pack_keeps_the_long_tail_behind_tool_search() {
    // The pack's whole point is that the tools array stays small: `core` plus
    // `tool_search`, everything else on demand. Wiring builds the registry, but
    // until now the runner handed every schema back, so a host undid the pack at
    // the last step — with no error and no visible symptom except a bill.
    let cfg = Config::defaults();
    let base = scratch("search-pack");
    let workspace = base.to_string_lossy().to_string();
    let set = search_fixture();
    let pack = set.get("coding").expect("the coding pack ships builtin");
    assert!(pack.search, "the coding pack is the search:true fixture");

    let mut options = build_options(&cfg, &base, &workspace);
    options.workbench = Some(pack);
    let wired = build(options).expect("the search pack must assemble");
    assert_eq!(wired.search_core(), Some(pack.core.as_slice()));

    // `subagent` is in the pack's core list but this build has no subagent bridge,
    // so it stays named and disappears from `specs`: the pack must survive a
    // build that lacks one of its tools.
    let registry = wired.names();
    let mut expected: Vec<String> = pack
        .core
        .iter()
        .filter(|name| registry.contains(name))
        .cloned()
        .collect();
    expected.push("tool_search".to_owned());
    expected.sort();

    let mut advertised: Vec<String> = wired
        .runner()
        .specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    advertised.sort();

    assert_eq!(
        advertised, expected,
        "the runner does not match the pack's core set plus tool_search"
    );
    assert!(
        advertised.len() < registry.len(),
        "the pack did not shrink the tools array: {} of {}",
        advertised.len(),
        registry.len()
    );
}

#[test]
fn a_search_loads_a_long_tail_tool_into_the_next_step() {
    let cfg = Config::defaults();
    let base = scratch("search-load");
    let workspace = base.to_string_lossy().to_string();
    let set = search_fixture();
    let pack = set.get("coding").expect("the coding pack ships builtin");

    let mut options = build_options(&cfg, &base, &workspace);
    options.workbench = Some(pack);
    let wired = build(options).expect("the search pack must assemble");

    // One runner, two steps: the search state lives in the adapter, so a second
    // `runner()` would hand back a fresh, unloaded one.
    let runner = wired.runner();
    assert!(
        !runner.specs().iter().any(|spec| spec.name == "repo_map"),
        "repo_map is core in this build; pick another long-tail fixture"
    );

    let answer = runner
        .run(h_agent_llm::ToolCall {
            id: "search-1".to_owned(),
            name: "tool_search".to_owned(),
            args: json!({"query": "代码地图"}),
        })
        .expect("tool_search answers");
    assert!(
        !answer.is_error,
        "tool_search refused the query: {}",
        answer.output
    );

    let loaded: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
    assert!(
        loaded.iter().any(|name| name == "repo_map"),
        "the search did not load repo_map into the next step: {loaded:?}"
    );
}

#[test]
fn a_turn_without_a_pack_advertises_every_schema() {
    // The mirror image, so the search shape cannot leak into the default turn.
    let cfg = Config::defaults();
    let base = scratch("no-pack");
    let workspace = base.to_string_lossy().to_string();
    let wired = build(build_options(&cfg, &base, &workspace)).expect("a plain turn assembles");

    assert_eq!(wired.search_core(), None);
    let advertised: Vec<String> = wired
        .runner()
        .specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    // `specs` is the registry plus the adapter's own `batch` meta tool, so it is
    // a superset rather than an equality. What matters here is that no registry
    // name is hidden behind a search on a turn that has no pack.
    for name in wired.names() {
        assert!(
            advertised.contains(&name),
            "{name} is in the registry but not advertised: {advertised:?}"
        );
    }
    assert!(
        !advertised.iter().any(|name| name == "tool_search"),
        "a pack-less turn grew a search adapter: {advertised:?}"
    );
}

#[test]
fn a_search_pack_ships_its_catalog_in_the_prompt_the_wiring_hands_over() {
    // The runner hides the long tail, so something has to name it. The pack's own
    // prompt says "系统提示里会附一份目录" — if a host composed the prompt itself
    // without this half, that sentence would be a lie and the model would look for
    // tools it cannot see. One string, built where the registry is final.
    let cfg = Config::defaults();
    let base = scratch("search-prompt");
    let workspace = base.to_string_lossy().to_string();
    let set = search_fixture();
    let pack = set.get("coding").expect("the coding pack ships builtin");

    let mut options = build_options(&cfg, &base, &workspace);
    options.workbench = Some(pack);
    let wired = build(options).expect("the search pack must assemble");

    let prompt = wired.system("BASE");
    assert!(
        prompt.starts_with("<!-- workbench:coding -->"),
        "the pack header is missing: {prompt}"
    );
    assert!(
        prompt.contains("原生工具目录"),
        "the long-tail catalog is missing from the prompt"
    );
    assert!(
        prompt.contains("repo_map"),
        "the catalog does not name a long-tail tool the runner hides"
    );
    assert!(
        prompt.ends_with("BASE"),
        "the caller's own prompt did not land last"
    );
    assert!(
        !prompt.contains("fs_read,") && !prompt.contains("[fs_read"),
        "the catalog repeated a core tool, which the tools array already carries"
    );
}

#[test]
fn every_builtin_search_pack_stays_within_its_prefix_budget() {
    // Prefix tokens are paid on every step and every turn. The workbench's
    // search:true mode is what keeps the tools array small, so this gate makes
    // a pack that quietly grows its core list (or forgets search:true) fail
    // here instead of showing up as a bigger provider bill weeks later.
    let cfg = Config::defaults();
    let base = scratch("prefix-budget");
    let workspace = base.to_string_lossy().to_string();
    let set = search_fixture();
    // `general` carries both `data_query` and `chart` in its core list so a
    // spreadsheet or chart request does not have to spend a tool_search step
    // first; the byte budget below is what keeps that growth honest.
    for (slug, max_tools, max_tools_bytes) in [
        ("general", 18, 24_000usize),
        ("coding", 14, 22_000),
        ("writing", 10, 16_000),
    ] {
        let pack = set.get(slug).expect("builtin workbench");
        let mut options = build_options(&cfg, &base, &workspace);
        options.workbench = Some(pack);
        let wired = build(options).expect("workbench assembles");
        let specs = wired.runner().specs();
        let (_, tools_bytes) = h_agent_llm::tools_fingerprint_and_bytes(&specs);
        let prompt_bytes = wired.system("").len();
        eprintln!(
            "prefix_budget {slug}: tools={} toolsBytes={} promptBytes={} registry={}",
            specs.len(),
            tools_bytes,
            prompt_bytes,
            wired.names().len()
        );
        assert!(
            specs.len() <= max_tools,
            "{slug} advertises {} tool schemas (budget {max_tools}): {:?}",
            specs.len(),
            specs.iter().map(|spec| &spec.name).collect::<Vec<_>>()
        );
        assert!(
            tools_bytes <= max_tools_bytes,
            "{slug} tool table is {tools_bytes} bytes (budget {max_tools_bytes})"
        );
    }
}

#[test]
fn a_turn_without_a_pack_hands_back_the_callers_prompt_untouched() {
    let cfg = Config::defaults();
    let base = scratch("no-pack-prompt");
    let workspace = base.to_string_lossy().to_string();
    let wired = build(build_options(&cfg, &base, &workspace)).expect("a plain turn assembles");
    assert_eq!(wired.system("BASE"), "BASE");
}

#[test]
fn the_runner_runs_verify_after_an_edit_and_says_when_it_did_not() {
    // The behaviour `chat` used to own. A host that takes `runner()` must get it
    // from the same place, or `verify.after_edit` means "run a check" in one
    // surface and "don't" in another.
    let mut cfg = Config::defaults();
    cfg.verify.after_edit = true;
    cfg.verify.only = "lint".to_owned();
    let base = scratch("auto-verify");
    let workspace = base.to_string_lossy().to_string();
    let wired = build(build_options(&cfg, &base, &workspace)).expect("assembles");
    let runner = wired.runner();

    let answer = runner
        .run(h_agent_llm::ToolCall {
            id: "edit-1".to_owned(),
            name: "fs_write".to_owned(),
            args: json!({"path": "a.txt", "content": "x"}),
        })
        .expect("the edit answers");
    assert!(!answer.is_error, "the edit failed: {}", answer.output);

    let meta = answer.meta.expect("the edit carries autoVerify meta");
    let auto = meta.get("autoVerify").expect("autoVerify key");
    assert_eq!(auto.get("ran"), Some(&json!(false)), "{auto}");
    assert_eq!(
        auto.get("reason").and_then(Value::as_str),
        Some("no environment manifest"),
        "{auto}"
    );
    assert!(
        !answer.output.contains("[auto verify]"),
        "a verify that did not run pasted output into the result: {}",
        answer.output
    );

    // A read is not an edit: nothing to verify, and no meta to explain.
    let read = runner
        .run(h_agent_llm::ToolCall {
            id: "read-1".to_owned(),
            name: "fs_read".to_owned(),
            args: json!({"path": "a.txt"}),
        })
        .expect("the read answers");
    assert!(!read.is_error);
    assert!(
        read.meta
            .as_ref()
            .map(|meta| !meta.to_string().contains("autoVerify"))
            .unwrap_or(true),
        "a read grew autoVerify meta"
    );
}

#[test]
fn a_turn_that_did_not_opt_in_does_not_verify_after_an_edit() {
    let mut cfg = Config::defaults();
    cfg.verify.after_edit = false;
    let base = scratch("no-auto-verify");
    let workspace = base.to_string_lossy().to_string();
    let wired = build(build_options(&cfg, &base, &workspace)).expect("assembles");

    let answer = wired
        .runner()
        .run(h_agent_llm::ToolCall {
            id: "edit-2".to_owned(),
            name: "fs_write".to_owned(),
            args: json!({"path": "b.txt", "content": "y"}),
        })
        .expect("the edit answers");
    assert!(!answer.is_error, "the edit failed: {}", answer.output);
    assert!(
        answer
            .meta
            .as_ref()
            .map(|meta| !meta.to_string().contains("autoVerify"))
            .unwrap_or(true),
        "an edit from a turn that did not opt in still ran a verify"
    );
}

#[test]
fn an_edit_with_a_manifest_pastes_the_verify_output() {
    // The other half of auto verify: a workspace that *does* declare a check.
    // Moved here from `cli/chat/chat/tests.rs` along with the behaviour itself,
    // so the test and the code it covers live in the same crate.
    use h_agent_tool::builtin::verify::VerifyTool;
    use h_agent_tool::{
        Call, Executor, ExecutorOptions, Limits, Registry, Result as ToolOutcome, Tool,
    };

    struct FakeWrite;
    impl Tool for FakeWrite {
        fn spec(&self) -> h_agent_llm::ToolSpec {
            h_agent_llm::ToolSpec {
                name: "fs_write".to_owned(),
                description: "test double".to_owned(),
                schema: json!({"type": "object"}),
            }
        }
        fn call(&self, _call: Call) -> ToolOutcome {
            ToolOutcome::ok("written")
        }
    }

    let base = scratch("auto-verify-manifest");
    std::fs::create_dir_all(base.join(".h-agent")).expect("create manifest dir");
    std::fs::write(
        base.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["echo auto-verify-ran"]}}"#,
    )
    .expect("write the manifest");
    let workspace = base.to_string_lossy().to_string();

    let registry = Arc::new(Registry::new(vec![
        Arc::new(FakeWrite) as Arc<dyn Tool>,
        Arc::new(VerifyTool::new(Limits::default())) as Arc<dyn Tool>,
    ]));
    let runner = super::executor::ExecutorRunner {
        executor: Executor::new(
            registry,
            ExecutorOptions {
                workspace: workspace.clone(),
                ..ExecutorOptions::default()
            },
        ),
        auto_verify: Some("test".to_owned()),
        ptc_only: Arc::new(Vec::new()),
    };

    let result = h_agent_agent::ToolRunner::run(
        &runner,
        h_agent_llm::ToolCall {
            id: "call-1".to_owned(),
            name: "fs_write".to_owned(),
            args: json!({}),
        },
    )
    .expect("the edit answers");
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result.output.contains("[auto verify]"),
        "the verify output is not marked: {}",
        result.output
    );
    assert!(
        result.output.contains("auto-verify-ran"),
        "the verify output did not land: {}",
        result.output
    );
    assert_eq!(
        result
            .meta
            .as_ref()
            .and_then(|meta| meta.get("autoVerify"))
            .and_then(|meta| meta.get("ran")),
        Some(&json!(true))
    );
}

/// `Runtime::plan_review` adapts the configured approver into the loop's
/// `exit_plan_mode` callback, preserving the planning call id for the UI.
#[test]
fn runtime_plan_review_routes_exit_plan_mode_through_the_approver() {
    struct Capture {
        seen: Mutex<Vec<h_agent_tool::ApprovalRequest>>,
        answer: bool,
    }
    impl h_agent_tool::Approver for Capture {
        fn approve(&self, req: h_agent_tool::ApprovalRequest) -> std::result::Result<bool, String> {
            self.seen.lock().expect("seen lock").push(req);
            Ok(self.answer)
        }
    }

    let cfg = Config::defaults();
    let base = scratch("plan-review-approver");
    let workspace = base.to_string_lossy().to_string();
    let capture = Arc::new(Capture {
        seen: Mutex::new(Vec::new()),
        answer: true,
    });
    let mut options = build_options(&cfg, &base, &workspace);
    options.approver = Some(capture.clone() as Arc<dyn h_agent_tool::Approver>);
    let runtime = crate::Runtime::build(options).expect("runtime");
    let review = runtime.plan_review().expect("approver backed review");
    let decision = review("call-plan-1", "change a.rs then test").expect("review");
    assert_eq!(decision, h_agent_agent::PlanDecision::Approve);
    let seen = capture.seen.lock().expect("seen lock");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].call.id, "call-plan-1");
    assert_eq!(seen[0].call.name, h_agent_agent::EXIT_PLAN_TOOL);
    assert_eq!(seen[0].call.args["plan"], "change a.rs then test");
    assert_eq!(seen[0].call.workspace, workspace);
    assert!(seen[0].reason.contains("plan"));
}

/// External agent protocols are refused at assembly time, not silently routed
/// to our own worker protocol.
#[test]
fn external_subagent_protocols_are_rejected_with_a_note() {
    let mut cfg = Config::defaults();
    cfg.subagent
        .providers
        .push(h_agent_config::SubagentProviderConfig {
            name: "zed".to_string(),
            program: "zed-agent".to_string(),
            protocol: "acp".to_string(),
            ..Default::default()
        });
    let base = scratch("subagent-external-protocol");
    let workspace = base.to_string_lossy().to_string();
    let options = build_options(&cfg, &base, &workspace);
    let wired = crate::wiring::build(options).expect("build");
    assert!(
        wired
            .notes
            .iter()
            .any(|note| note.contains("external agent protocol \"acp\"")
                && note.contains("not supported")),
        "notes did not explain the refusal: {:?}",
        wired.notes
    );
    assert!(
        !wired.notes.iter().any(|note| note.contains("registered")),
        "the external provider must not be registered: {:?}",
        wired.notes
    );
}
