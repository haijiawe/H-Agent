use super::*;

#[test]
fn verify_reads_the_manifest_and_dry_run_executes_nothing() {
    let home = TempDir::new("verify-home");
    let _home = AgentHome::set(&home);
    let workspace = TempDir::new("verify-workspace");
    fs::create_dir_all(workspace.path.join(".h-agent")).expect("manifest dir");
    fs::write(
        workspace.path.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["echo test"],"lint":["echo lint"]}}"#,
    )
    .expect("manifest");
    let (code, stdout, stderr) = run_cli(&[
        "verify",
        "--workspace",
        workspace.path.to_str().expect("utf8 path"),
        "--sandbox",
        "full-access",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["total"], 2);
    assert_eq!(value["passed"], 0);
    assert_eq!(value["dryRun"], true);
    assert_eq!(value["commands"][0]["status"], "planned");
    assert_eq!(value["commands"][1]["status"], "planned");
}

#[test]
fn pr_renders_a_read_only_draft_from_a_session_and_a_git_diff() {
    let data = TempDir::new("pr-data");
    let repo = TempDir::new("pr-repo");
    init_dirty_repo(&repo);
    let log = write_session(&data, "pr-session", &repo.path);
    let before = fs::read(&log).expect("read session before");

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-session",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--diff",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        fs::read(&log).expect("read session after"),
        before,
        "pr must not repair or rewrite the session log"
    );
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr JSON");
    assert_eq!(value["session"]["id"], "pr-session");
    assert_eq!(value["session"]["title"], "Add a greeting");
    assert_eq!(value["session"]["goal"]["text"], "ship the greeting");
    assert_eq!(value["session"]["status"], "ended");
    assert_eq!(value["session"]["turns"], 1);
    assert_eq!(value["git"]["clean"], false);
    assert_eq!(value["git"]["changedFiles"], 2);
    assert!(value["git"]["stat"]
        .as_str()
        .expect("stat")
        .contains("file.txt"));
    assert!(value["git"]["diff"]
        .as_str()
        .expect("diff")
        .contains("-before"));
    assert!(value["verify"].is_null());
    assert!(value["publish"].is_null());
    let markdown = value["markdown"].as_str().expect("markdown");
    assert!(markdown.contains("# Add a greeting"));
    assert!(markdown.contains("## Verification"));
    assert!(markdown.contains("Verification was not run"));
    assert!(!markdown.contains("PASS"));

    // The browser panel is a cache of this same report, written by the command
    // rather than by a second renderer. Its wrapper must carry the version and
    // the report, not a differently-shaped copy.
    let recorded = fs::read_to_string(
        data.path
            .join("reports")
            .join("sessions")
            .join("pr-session")
            .join("pr.json"),
    )
    .expect("pr report cache");
    let cached: serde_json::Value = serde_json::from_str(&recorded).expect("pr cache JSON");
    assert_eq!(cached["version"], 1);
    assert!(cached["recordedAt"].as_i64().unwrap_or(0) > 0);
    assert_eq!(cached["report"]["session"]["id"], "pr-session");
    assert_eq!(cached["report"]["git"]["clean"], false);
    assert_eq!(cached["report"]["markdown"], value["markdown"]);
}

#[test]
fn pr_verify_runs_commands_and_reports_a_pass() {
    let home = TempDir::new("pr-verify-home");
    let _home = AgentHome::set(&home);
    let data = TempDir::new("pr-verify-data");
    let repo = TempDir::new("pr-verify-repo");
    init_dirty_repo(&repo);
    fs::create_dir_all(repo.path.join(".h-agent")).expect("manifest dir");
    fs::write(
        repo.path.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["echo test-ok"],"lint":["echo lint-ok"]}}"#,
    )
    .expect("manifest");
    write_session(&data, "pr-verify", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-verify",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--verify",
        "--sandbox",
        "full-access",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr JSON");
    assert_eq!(value["verify"]["ran"], true);
    assert_eq!(value["verify"]["passed"], 2);
    assert_eq!(value["verify"]["total"], 2);
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("Verification: 2/2 passed"));
}

#[test]
fn pr_verify_exits_one_when_a_command_fails_and_keeps_the_draft() {
    let home = TempDir::new("pr-fail-home");
    let _home = AgentHome::set(&home);
    let data = TempDir::new("pr-fail-data");
    let repo = TempDir::new("pr-fail-repo");
    init_dirty_repo(&repo);
    fs::create_dir_all(repo.path.join(".h-agent")).expect("manifest dir");
    fs::write(
        repo.path.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["echo test-ok"],"lint":["exit 3"]}}"#,
    )
    .expect("manifest");
    write_session(&data, "pr-fail", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-fail",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--verify",
        "--sandbox",
        "full-access",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr JSON");
    assert_eq!(value["verify"]["passed"], 1);
    assert_eq!(value["verify"]["total"], 2);
    let markdown = value["markdown"].as_str().expect("markdown");
    assert!(markdown.contains("Verification: 1/2 passed"));
    assert!(markdown.contains("lint`: FAIL"));
}

#[test]
fn pr_verify_without_a_manifest_fails_closed_but_still_prints_the_draft() {
    let home = TempDir::new("pr-nomanifest-home");
    let _home = AgentHome::set(&home);
    let data = TempDir::new("pr-nomanifest-data");
    let repo = TempDir::new("pr-nomanifest-repo");
    init_dirty_repo(&repo);
    write_session(&data, "pr-nomanifest", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-nomanifest",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--verify",
        "--sandbox",
        "full-access",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr JSON");
    assert_eq!(value["verify"]["ran"], true);
    assert_eq!(value["verify"]["passed"], 0);
    assert_eq!(value["verify"]["total"], 0);
    assert!(value["verify"]["error"]
        .as_str()
        .expect("verify error")
        .contains("no environment manifest"));
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("Verification FAILED"));
}

#[test]
fn pr_of_a_missing_session_is_a_failure_not_an_empty_draft() {
    let data = TempDir::new("pr-missing-data");
    let repo = TempDir::new("pr-missing-repo");
    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "nope",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--json",
    ]);
    assert_eq!(code, 1);
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr error JSON");
    assert!(value["session"].is_null());
    assert!(value["git"].is_null());
    assert!(value["error"]
        .as_str()
        .expect("error")
        .contains("no such session log"));

    let recorded = fs::read_to_string(
        data.path
            .join("reports")
            .join("sessions")
            .join("nope")
            .join("pr.json"),
    )
    .expect("failed pr report cache");
    let cached: serde_json::Value = serde_json::from_str(&recorded).expect("failed cache JSON");
    assert_eq!(cached["version"], 1);
    assert!(cached["report"]["error"]
        .as_str()
        .expect("cached error")
        .contains("no such session log"));
    assert!(cached["report"]["git"].is_null());
}

#[test]
fn pr_refuses_a_workspace_that_is_not_a_git_repository() {
    let data = TempDir::new("pr-nogit-data");
    let workspace = TempDir::new("pr-nogit-workspace");
    write_session(&data, "pr-nogit", &workspace.path);
    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-nogit",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        workspace.path.to_str().expect("utf8 workspace"),
        "--json",
    ]);
    assert_eq!(code, 1);
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr error JSON");
    assert_eq!(value["session"]["id"], "pr-nogit");
    assert!(value["git"].is_null());
    assert!(value["error"]
        .as_str()
        .expect("error")
        .contains("not a git repository"));
}

#[test]
fn pr_help_prints_its_usage() {
    let (code, stdout, stderr) = run_cli(&["pr", "--help"]);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("usage: h-agent pr --session <id> [flags]"),
        "{stdout}"
    );
    assert!(stdout.contains("--publish"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
}

#[test]
fn pr_publish_pushes_and_creates_a_pull_request() {
    let _token = token_env(Some("test-token"));
    let data = TempDir::new("pr-publish-data");
    let repo = TempDir::new("pr-publish-repo");
    let bare = TempDir::new("pr-publish-bare");
    init_publish_repo(&repo, &bare);
    write_session(&data, "pr-publish", &repo.path);
    let api = MockApi::respond(
        201,
        r#"{"number":12,"html_url":"https://github.com/test/fixture/pull/12","state":"open","draft":true,"title":"Publish greeting"}"#,
    );

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--title",
        "Publish greeting",
        "--publish",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/feature",
        "--api",
        &api.url,
        "--as-draft",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert!(!stdout.contains("test-token"), "token leaked into stdout");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr publish JSON");
    assert_eq!(value["publish"]["requested"], true);
    assert_eq!(value["publish"]["attempted"], true);
    assert_eq!(value["publish"]["pushed"], true);
    assert_eq!(value["publish"]["remote"], "origin");
    assert_eq!(value["publish"]["branch"], "pr/feature");
    assert_eq!(value["publish"]["repo"], "test/fixture");
    assert_eq!(value["publish"]["pullRequest"]["number"], 12);
    assert_eq!(value["publish"]["pullRequest"]["draft"], true);
    assert!(value["publish"]["error"].is_null());
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("h-agent pr --publish"));

    let request = api.request();
    assert!(
        request.starts_with("POST /repos/test/fixture/pulls HTTP/1.1"),
        "{request}"
    );
    assert!(
        request.contains("Authorization: Bearer test-token"),
        "{request}"
    );
    assert!(
        request.contains("Accept: application/vnd.github+json"),
        "{request}"
    );
    assert!(request.contains("\"head\":\"pr/feature\""), "{request}");
    assert!(request.contains("\"base\":\"main\""), "{request}");
    assert!(request.contains("\"draft\":true"), "{request}");
    assert!(request.contains("Publish greeting"), "{request}");
    api.finish();

    git_dir(
        &bare.path,
        &["rev-parse", "--verify", "refs/heads/pr/feature"],
    );
}

#[test]
fn pr_publish_keeps_stdout_markdown_and_reports_the_url_on_stderr() {
    let _token = token_env(Some("test-token"));
    let data = TempDir::new("pr-publish-human-data");
    let repo = TempDir::new("pr-publish-human-repo");
    let bare = TempDir::new("pr-publish-human-bare");
    init_publish_repo(&repo, &bare);
    write_session(&data, "pr-publish-human", &repo.path);
    let api = MockApi::respond(
        201,
        r#"{"number":13,"html_url":"https://github.com/test/fixture/pull/13","state":"open","draft":false,"title":"Add a greeting"}"#,
    );

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-human",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--publish",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/human",
        "--api",
        &api.url,
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    assert!(stdout.starts_with("# Add a greeting"), "{stdout}");
    assert!(!stdout.contains("published"), "{stdout}");
    assert!(stderr.contains("published #13"), "{stderr}");
    api.request();
    api.finish();
}

#[test]
fn pr_publish_refuses_a_dirty_working_tree_and_keeps_the_draft() {
    let data = TempDir::new("pr-publish-dirty-data");
    let repo = TempDir::new("pr-publish-dirty-repo");
    init_dirty_repo(&repo);
    write_session(&data, "pr-publish-dirty", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-dirty",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "master",
        "--publish",
        "--repo",
        "test/fixture",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr dirty JSON");
    assert_eq!(value["publish"]["attempted"], false);
    assert_eq!(value["publish"]["pushed"], false);
    assert!(value["publish"]["error"]
        .as_str()
        .expect("publish error")
        .contains("working tree is not clean"));
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("## Changes"));
}

#[test]
fn pr_publish_requires_a_token_and_does_not_create_a_branch() {
    let _token = token_env(None);
    let data = TempDir::new("pr-publish-token-data");
    let repo = TempDir::new("pr-publish-token-repo");
    let bare = TempDir::new("pr-publish-token-bare");
    init_publish_repo(&repo, &bare);
    write_session(&data, "pr-publish-token", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-token",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--publish",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/no-token",
        "--api",
        "http://127.0.0.1:9",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr token JSON");
    assert_eq!(value["publish"]["attempted"], false);
    assert_eq!(value["publish"]["pushed"], false);
    assert!(value["publish"]["error"]
        .as_str()
        .expect("publish error")
        .contains("no GitHub token"));
    let status = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "refs/heads/pr/no-token"])
        .current_dir(&repo.path)
        .status()
        .expect("check branch");
    assert!(
        !status.success(),
        "publish must not create a branch without a token"
    );
}

#[test]
fn pr_publish_reports_a_github_error_after_the_push() {
    let _token = token_env(Some("test-token"));
    let data = TempDir::new("pr-publish-422-data");
    let repo = TempDir::new("pr-publish-422-repo");
    let bare = TempDir::new("pr-publish-422-bare");
    init_publish_repo(&repo, &bare);
    write_session(&data, "pr-publish-422", &repo.path);
    let api = MockApi::respond(422, r#"{"message":"Validation Failed"}"#);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-422",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--publish",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/rejected",
        "--api",
        &api.url,
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr 422 JSON");
    assert_eq!(value["publish"]["attempted"], true);
    assert_eq!(value["publish"]["pushed"], true);
    assert!(value["publish"]["pullRequest"].is_null());
    let error = value["publish"]["error"].as_str().expect("publish error");
    assert!(error.contains("HTTP 422"), "{error}");
    assert!(error.contains("Validation Failed"), "{error}");
    assert!(value["markdown"]
        .as_str()
        .expect("markdown")
        .contains("This is the body"));

    api.request();
    api.finish();
    git_dir(
        &bare.path,
        &["rev-parse", "--verify", "refs/heads/pr/rejected"],
    );
}

#[test]
fn pr_publish_does_not_push_when_verification_failed() {
    let data = TempDir::new("pr-publish-verify-data");
    let repo = TempDir::new("pr-publish-verify-repo");
    let bare = TempDir::new("pr-publish-verify-bare");
    init_publish_repo(&repo, &bare);
    fs::create_dir_all(repo.path.join(".h-agent")).expect("manifest dir");
    fs::write(
        repo.path.join(".h-agent/environment.json"),
        r#"{"version":1,"verify":{"test":["exit 3"]}}"#,
    )
    .expect("manifest");
    git(&repo.path, &["add", ".h-agent/environment.json"]);
    git(&repo.path, &["commit", "-m", "manifest"]);
    write_session(&data, "pr-publish-verify", &repo.path);

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "pr-publish-verify",
        "--data-dir",
        data.path.to_str().expect("utf8 data path"),
        "--workspace",
        repo.path.to_str().expect("utf8 workspace"),
        "--base",
        "main",
        "--publish",
        "--verify",
        "--sandbox",
        "full-access",
        "--repo",
        "test/fixture",
        "--branch",
        "pr/gated",
        "--api",
        "http://127.0.0.1:9",
        "--json",
    ]);
    assert_eq!(code, 1, "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("pr gated JSON");
    assert_eq!(value["verify"]["passed"], 0);
    assert_eq!(value["verify"]["total"], 1);
    assert_eq!(value["publish"]["attempted"], false);
    assert_eq!(value["publish"]["pushed"], false);
    assert!(value["publish"]["error"]
        .as_str()
        .expect("publish error")
        .contains("verification did not pass"));
    let status = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "refs/heads/pr/gated"])
        .current_dir(&repo.path)
        .status()
        .expect("check gated branch");
    assert!(
        !status.success(),
        "verification failure must not create the branch"
    );
}

#[test]
fn pr_publish_flags_are_usage_errors_without_publish() {
    let (code, stdout, stderr) = run_cli(&["pr", "--session", "s", "--as-draft"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("require --publish"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&[
        "pr",
        "--session",
        "s",
        "--publish",
        "--repo",
        "test/fixture",
    ]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("requires --base"), "{stderr}");
}

#[test]
fn version_is_a_fast_path_that_does_not_read_a_broken_config() {
    let dir = TempDir::new("version-fast");
    dir.write("config.json", "{ this is not json at all");
    let _home = AgentHome::set(&dir);
    for flag in ["--version", "-v", "version"] {
        let (code, stdout, stderr) = run_cli(&[flag]);
        assert_eq!(code, 0, "{flag}");
        assert!(stderr.is_empty(), "{flag} wrote stderr: {stderr}");
        let expected = format!("h-agent {} (unknown) ", env!("CARGO_PKG_VERSION"));
        assert!(stdout.starts_with(&expected), "{flag}: {stdout}");
        assert!(stdout.ends_with('\n'));
        assert_eq!(stdout.lines().count(), 1);
    }
}

#[test]
fn mcp_help_prints_its_usage_and_missing_command_is_usage_error() {
    let (code, stdout, stderr) = run_cli(&["mcp", "--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("h-agent mcp login <server>"), "{stdout}");
    assert!(stdout.contains("--allow-tool <name>"), "{stdout}");
    assert!(
        stdout.contains("log                  show recent connection attempts"),
        "{stdout}"
    );
    assert!(stderr.is_empty(), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["mcp"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("h-agent mcp login <server>"), "{stderr}");
}

#[test]
fn mcp_update_can_move_an_entry_key_without_dropping_state() {
    let dir = TempDir::new("mcp-rename");
    dir.write(
        "config.json",
        r#"{"mcp":{"servers":[{"name":"old","transport":"stdio","command":["node"],"disabled":true,"oauth":{"token":"keep"}}]}}"#,
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&[
        "mcp",
        "update",
        "old",
        "--new-name",
        "new",
        "--command",
        "node",
        "--arg",
        "server.js",
    ]);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(stdout.contains("renamed old to new"), "{stdout}");
    let raw = fs::read_to_string(dir.path.join("config.json")).expect("config");
    let config: serde_json::Value = serde_json::from_str(&raw).expect("json");
    let server = &config["mcp"]["servers"][0];
    assert_eq!(server["name"], "new");
    assert_eq!(server["disabled"], true);
    assert_eq!(server["oauth"]["token"], "keep");
    assert_eq!(server["command"][1], "server.js");
}

#[test]
fn mcp_update_and_log_round_trip_tool_access_and_connection_records() {
    let dir = TempDir::new("mcp-tool-access");
    dir.write(
        "config.json",
        r#"{"mcp":{"servers":[{"name":"files","command":["node","server.js"]}]}}"#,
    );
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&[
        "mcp",
        "update",
        "files",
        "--command",
        "node",
        "--arg",
        "server.js",
        "--allow-tool",
        "read_file",
        "--deny-tool",
        "delete_file",
    ]);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    let raw = fs::read_to_string(dir.path.join("config.json")).expect("config");
    let config: serde_json::Value = serde_json::from_str(&raw).expect("json");
    let server = &config["mcp"]["servers"][0];
    assert_eq!(server["allowedTools"], serde_json::json!(["read_file"]));
    assert_eq!(server["deniedTools"], serde_json::json!(["delete_file"]));

    let (code, _stdout, stderr) = run_cli(&[
        "mcp",
        "update",
        "files",
        "--command",
        "node",
        "--allow-tool",
        "both",
        "--deny-tool",
        "both",
    ]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("both allowedTools and deniedTools"),
        "{stderr}"
    );

    fs::create_dir_all(dir.path.join("mcp")).expect("mcp log dir");
    fs::write(
        dir.path.join("mcp").join("connections.jsonl"),
        concat!(
            "{\"at\":\"2026-12-29T00:00:00Z\",\"server\":\"old\",\"transport\":\"stdio\",\"source\":\"runtime\",\"status\":\"dial_failed\",\"ok\":false,\"toolCount\":0,\"hiddenTools\":0,\"error\":\"boom\"}\n",
            "{\"at\":\"2026-12-29T00:00:01Z\",\"server\":\"files\",\"transport\":\"stdio\",\"source\":\"probe\",\"status\":\"connected\",\"ok\":true,\"toolCount\":2,\"hiddenTools\":1,\"error\":\"\"}\n"
        ),
    )
    .expect("seed log");
    let (code, stdout, stderr) = run_cli(&["mcp", "log", "--limit", "1", "--json"]);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    let entries: serde_json::Value = serde_json::from_str(&stdout).expect("log json");
    let entries = entries.as_array().expect("array");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["server"], "files");
    assert_eq!(entries[0]["hiddenTools"], 1);
    assert_eq!(entries[0]["source"], "probe");
}

#[test]
fn mcp_preset_list_and_install_split_read_only_and_read_write_access() {
    let (code, stdout, stderr) = run_cli(&["mcp", "preset", "list", "--json"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let listed: serde_json::Value = serde_json::from_str(&stdout).expect("preset list json");
    let presets = listed["presets"].as_array().expect("presets array");
    let ids: Vec<&str> = presets
        .iter()
        .map(|preset| preset["id"].as_str().expect("id"))
        .collect();
    assert_eq!(
        ids,
        vec!["gws-gmail", "gws-calendar", "gws-contacts", "m365-workiq"]
    );
    let gmail = &presets[0];
    assert_eq!(gmail["category"], "email");
    assert_eq!(gmail["url"], "https://gmailmcp.googleapis.com/mcp/v1");
    assert!(gmail["readTools"]
        .as_array()
        .expect("read tools")
        .iter()
        .any(|tool| tool == "search_threads"));
    assert!(gmail["writeTools"]
        .as_array()
        .expect("write tools")
        .iter()
        .any(|tool| tool == "send_message"));

    let (code, stdout, stderr) = run_cli(&["mcp", "preset", "list"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(
        stdout.contains("gws-calendar\tcalendar\tGoogle Calendar"),
        "{stdout}"
    );
    assert!(stdout.contains("read: get_event"), "{stdout}");

    let dir = TempDir::new("mcp-preset-install");
    let _home = AgentHome::set(&dir);
    let (code, stdout, stderr) = run_cli(&["mcp", "preset", "install", "gws-calendar"]);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(
        stdout.contains("installed preset gws-calendar as gws-calendar (read-only)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("h-agent mcp login gws-calendar"),
        "{stdout}"
    );
    let raw = fs::read_to_string(dir.path.join("config.json")).expect("config");
    let config: serde_json::Value = serde_json::from_str(&raw).expect("json");
    let server = &config["mcp"]["servers"][0];
    assert_eq!(server["transport"], "http");
    assert_eq!(server["url"], "https://calendarmcp.googleapis.com/mcp/v1");
    assert_eq!(server["oauth"], serde_json::json!({}));
    assert!(server["readTools"]
        .as_array()
        .expect("readTools")
        .iter()
        .any(|tool| tool == "list_events"));
    assert!(server["allowedTools"]
        .as_array()
        .expect("allowedTools")
        .iter()
        .any(|tool| tool == "list_events"));
    assert!(!server["allowedTools"]
        .as_array()
        .expect("allowedTools")
        .iter()
        .any(|tool| tool == "create_event"));
    assert!(server["deniedTools"]
        .as_array()
        .expect("deniedTools")
        .iter()
        .any(|tool| tool == "create_event"));
    assert!(server["readTools"]
        .as_array()
        .expect("readTools")
        .iter()
        .all(|tool| tool != "send_message"));

    let (code, _stdout, stderr) = run_cli(&["mcp", "preset", "install", "gws-calendar"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("already exists"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&[
        "mcp",
        "preset",
        "install",
        "gws-gmail",
        "--name",
        "mail",
        "--access",
        "read-write",
        "--oauth-client-id",
        "client-1",
        "--oauth-client-secret",
        "secret-1",
        "--json",
    ]);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    let reply: serde_json::Value = serde_json::from_str(&stdout).expect("reply json");
    assert_eq!(reply["name"], "mail");
    assert_eq!(reply["preset"], "gws-gmail");
    assert_eq!(reply["access"], "read-write");
    assert_eq!(reply["hiddenWriteTools"], 0);
    assert!(reply["writeTools"]
        .as_array()
        .expect("write tools")
        .iter()
        .any(|tool| tool == "send_message"));
    let raw = fs::read_to_string(dir.path.join("config.json")).expect("config");
    let config: serde_json::Value = serde_json::from_str(&raw).expect("json");
    let mail = config["mcp"]["servers"]
        .as_array()
        .expect("servers")
        .iter()
        .find(|server| server["name"] == "mail")
        .expect("mail server");
    assert_eq!(mail["url"], "https://gmailmcp.googleapis.com/mcp/v1");
    assert!(mail.get("allowedTools").is_none());
    assert!(mail.get("deniedTools").is_none());
    assert_eq!(mail["oauth"]["clientId"], "client-1");
    assert_eq!(mail["oauth"]["clientSecret"], "secret-1");
    assert!(mail["readTools"]
        .as_array()
        .expect("readTools")
        .iter()
        .any(|tool| tool == "get_message"));
    assert!(!mail["readTools"]
        .as_array()
        .expect("readTools")
        .iter()
        .any(|tool| tool == "send_message"));

    let (code, _stdout, stderr) = run_cli(&[
        "mcp",
        "preset",
        "install",
        "gws-gmail",
        "--name",
        "x",
        "--access",
        "write",
    ]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("--access must be read-only or read-write"),
        "{stderr}"
    );
    let (code, _stdout, stderr) = run_cli(&["mcp", "preset", "install", "missing"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("unknown preset"), "{stderr}");
}

#[test]
fn github_help_and_usage_errors() {
    let (code, stdout, stderr) = run_cli(&["github", "--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("h-agent github <command>"), "{stdout}");
    assert!(stdout.contains("save --token-stdin"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["github"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("h-agent github <command>"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["github", "save"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.contains("save requires --token-stdin"),
        "a token in argv must not be accepted: {stderr}"
    );

    let (code, _stdout, stderr) = run_cli(&["github", "status", "--token-stdin"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("only valid with `save`"), "{stderr}");
}

#[test]
fn office_help_and_usage_errors() {
    let (code, stdout, stderr) = run_cli(&["office", "--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("read <path>"), "{stdout}");
    assert!(stdout.contains("write <path> --spec"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["office"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("h-agent office <command>"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["office", "read"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("needs a .docx"), "{stderr}");

    let (code, stdout, stderr) = run_cli(&["office", "write", "out.docx", "--spec", "--json"]);
    assert_eq!(code, 2);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("--spec needs a file path"), "{stderr}");
}

#[test]
fn office_writes_and_reads_a_docx_without_python() {
    let dir = TempDir::new("office-docx");
    let path = dir.path.join("report.docx");
    dir.write(
        "spec.json",
        r#"{"format":"docx","blocks":[
            {"type":"heading","text":"Report","level":1},
            {"type":"paragraph","text":"hello"},
            {"type":"table","rows":[["north","1250"]]}
        ]}"#,
    );
    let (code, stdout, stderr) = run_cli(&[
        "office",
        "write",
        path.to_str().expect("utf-8 path"),
        "--spec",
        dir.path.join("spec.json").to_str().expect("utf-8 path"),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("write JSON");
    assert_eq!(report["format"], "docx");
    assert!(path.exists());

    let (code, stdout, stderr) = run_cli(&[
        "office",
        "read",
        path.to_str().expect("utf-8 path"),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let summary: serde_json::Value = serde_json::from_str(&stdout).expect("read JSON");
    assert_eq!(summary["format"], "docx");
    assert_eq!(summary["paragraphs"][1], "hello");
    assert_eq!(summary["tables"][0][0][0], "north");
    assert_eq!(summary["tables"][0][0][1], "1250");
}

#[test]
fn office_writes_and_reads_pptx() {
    let dir = TempDir::new("office-pptx");
    dir.write(
        "spec.json",
        r#"{"format":"pptx","slides":[{"title":"One","bullets":["a"]}]}"#,
    );
    let path = dir.path.join("deck.pptx");
    let (code, stdout, stderr) = run_cli(&[
        "office",
        "write",
        path.to_str().expect("utf-8 path"),
        "--spec",
        dir.path.join("spec.json").to_str().expect("utf-8 path"),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("write JSON");
    assert_eq!(report["format"], "pptx");
    assert!(path.exists());

    let (code, stdout, stderr) = run_cli(&[
        "office",
        "read",
        path.to_str().expect("utf-8 path"),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let summary: serde_json::Value = serde_json::from_str(&stdout).expect("read JSON");
    assert_eq!(summary["format"], "pptx");
    assert_eq!(summary["slides"][0]["text"][0], "One");
    assert_eq!(summary["slides"][0]["text"][1], "a");
}
