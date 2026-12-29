//! `POST` control routes against a real loopback listener.
//!
//! The fixture replaces the CLI with a fake [`Admin`]: the server's job is the
//! policy (does this child belong to this parent, is it continuable, is the
//! board name one segment), and the fake proves the request reaches a process
//! boundary at all. Interrupt is real: it writes the same marker file the
//! runner polls.

use h_agent_protocol::{PluginCatalog, PluginInfo};
use h_agent_server::api::Options;
use h_agent_server::control_route::{
    Admin, CiActionReply, CiCheck, CiCommentRequest, CiMergeRequest, CiRerunReply, CiRerunRequest,
    CiReviewRequest, CiRun, CiStatusReply, CiStatusRequest, GithubCredentialStatus,
    MarketMutationReply, McpEntry, McpInstallRequest, McpOAuthStatus, McpProbeReply, McpReport,
    McpServerFields, McpTool, McpUpdateRequest, MutationReply, PluginImportReply,
    PluginImportRequest, PluginPromptPreview, PluginUpdateReply, PrPublishReply, PrPublishRequest,
    Problem, PromptReply, SkillCreateRequest, SkillDetail, SkillEntry, SkillInstallRequest,
    SkillOpenReply, SkillRootsUpdateRequest, SkillUpdateRequest, SkillsReport, SubagentSpawnReply,
    SubagentSpawnRequest, TeamDispatchReply, TeamDispatchRequest, TeamEnqueueRequest, TeamRoster,
    TeamRosterEntry, TeamStopReply, TeamTaskReply,
};
use h_agent_server::Server;
use h_agent_subagent::{CatalogEntry, Mode};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const NOT_FOUND: Problem = Problem::NotFound("no such child or board");

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct FakeAdmin {
    prompts: Mutex<Vec<(String, String, String)>>,
    dispatches: Mutex<Vec<TeamDispatchRequest>>,
    stops: Mutex<Vec<String>>,
    rosters: Mutex<u32>,
    publishes: Mutex<Vec<(String, PrPublishRequest)>>,
    ci_statuses: Mutex<Vec<CiStatusRequest>>,
    ci_reruns: Mutex<Vec<CiRerunRequest>>,
    ci_reviews: Mutex<Vec<CiReviewRequest>>,
    ci_comments: Mutex<Vec<CiCommentRequest>>,
    ci_merges: Mutex<Vec<CiMergeRequest>>,
    spawns: Mutex<Vec<(String, String, String, SubagentSpawnRequest)>>,
    skill_toggles: Mutex<Vec<(String, bool)>>,
    skill_updates: Mutex<Vec<(String, SkillUpdateRequest)>>,
    skill_creates: Mutex<Vec<SkillCreateRequest>>,
    skill_deletes: Mutex<Vec<String>>,
    skill_opens: Mutex<Vec<(String, String)>>,
    mcp_toggles: Mutex<Vec<(String, bool)>>,
    mcp_installs: Mutex<Vec<McpInstallRequest>>,
    mcp_updates: Mutex<Vec<McpUpdateRequest>>,
    mcp_removes: Mutex<Vec<String>>,
    mcp_probes: Mutex<Vec<String>>,
    mcp_oauth_logins: Mutex<Vec<String>>,
    mcp_oauth_logouts: Mutex<Vec<String>>,
    credential: Mutex<Option<String>>,
    credential_writes: Mutex<Vec<String>>,
    plugin_reloads: Mutex<u32>,
    plugin_toggles: Mutex<Vec<(String, bool)>>,
    plugin_removals: Mutex<Vec<String>>,
    plugin_imports: Mutex<Vec<PluginImportRequest>>,
    plugin_updates: Mutex<Vec<String>>,
    enqueues: Mutex<Vec<(String, TeamEnqueueRequest)>>,
    retry_tasks: Mutex<Vec<(String, String)>>,
    reopen_tasks: Mutex<Vec<(String, String)>>,
    market_rollbacks: Mutex<Vec<String>>,
    market_rollback_snapshots: Mutex<Vec<Option<String>>>,
}

impl FakeAdmin {
    fn plugin_catalog(&self, reloaded: bool) -> PluginCatalog {
        let mut notes = Vec::new();
        if reloaded {
            *self.plugin_reloads.lock().expect("plugin reloads") += 1;
            notes.push(
                "已重新扫描插件：1 个内置插件，1 个外部/界面插件；下一轮对话自动生效".to_string(),
            );
        }
        PluginCatalog {
            plugins: vec![
                PluginInfo {
                    id: "files".into(),
                    name: "文件工具".into(),
                    source: "builtin".into(),
                    status: "ready".into(),
                    enabled: true,
                    description: "read and write".into(),
                    version: "1.0.1".into(),
                    homepage: String::new(),
                    tools: vec!["fs_read".into()],
                    commands: Vec::new(),
                    permissions: Vec::new(),
                    ui: None,
                    client: None,
                    path: String::new(),
                },
                PluginInfo {
                    id: "weather".into(),
                    name: "weather".into(),
                    source: "process".into(),
                    status: "ready".into(),
                    enabled: false,
                    description: "forecast".into(),
                    version: "0.2.0".into(),
                    homepage: "https://example.invalid/weather".into(),
                    tools: Vec::new(),
                    commands: Vec::new(),
                    permissions: vec!["read_prompt".into()],
                    ui: Some(h_agent_protocol::PluginUi {
                        entry: "index.html".into(),
                        title: "天气".into(),
                        revision: "rev-1".into(),
                    }),
                    client: None,
                    path: "C:/data/plugins/weather".into(),
                },
            ],
            errors: Vec::new(),
            notes,
        }
    }
}

impl Admin for FakeAdmin {
    fn plugins(&self) -> Result<PluginCatalog, Problem> {
        Ok(self.plugin_catalog(false))
    }

    fn reload_plugins(&self) -> Result<PluginCatalog, Problem> {
        Ok(self.plugin_catalog(true))
    }

    fn set_plugin_enabled(
        &self,
        name: &str,
        enabled: bool,
        _trust_native_ui: bool,
    ) -> Result<MutationReply, Problem> {
        match name {
            "weather" => {
                self.plugin_toggles
                    .lock()
                    .expect("plugin toggles")
                    .push((name.to_string(), enabled));
                Ok(MutationReply {
                    name: name.to_string(),
                    enabled,
                    message: "toggled".into(),
                })
            }
            "files" => Err(Problem::Invalid(
                "built-in plugin is composed by a mode".into(),
            )),
            _ => Err(NOT_FOUND),
        }
    }

    fn remove_plugin(&self, name: &str) -> Result<MutationReply, Problem> {
        match name {
            "weather" => {
                self.plugin_removals
                    .lock()
                    .expect("plugin removals")
                    .push(name.to_string());
                Ok(MutationReply {
                    name: name.to_string(),
                    enabled: false,
                    message: "removed".into(),
                })
            }
            "files" => Err(Problem::Invalid(
                "built-in plugin is composed by a mode".into(),
            )),
            _ => Err(NOT_FOUND),
        }
    }

    fn import_plugin(&self, request: &PluginImportRequest) -> Result<PluginImportReply, Problem> {
        if request.path.trim().is_empty() {
            return Err(Problem::Invalid("a plugin directory is required".into()));
        }
        self.plugin_imports
            .lock()
            .expect("plugin imports")
            .push(request.clone());
        Ok(PluginImportReply {
            name: "imported-demo".into(),
            version: "1.2.3".into(),
            description: "imported from a local directory".into(),
            plugin_dir: format!("C:/plugins/{}", request.path.trim()),
            dry_run: request.dry_run,
            partial: false,
            native_ui: false,
            permissions: vec!["read_tool".into()],
            files: vec!["SKILL.md".into(), "plugin.json".into()],
            files_truncated: false,
            prompts: vec![PluginPromptPreview {
                kind: "skill".into(),
                name: "demo-skill".into(),
                source: "SKILL.md".into(),
                text: "Review the diff.".into(),
                truncated: false,
            }],
            prompts_truncated: false,
            skills: vec!["demo-skill".into()],
            experts: Vec::new(),
            mcp_servers: Vec::new(),
            warnings: Vec::new(),
            skipped: Vec::new(),
            compatibility: None,
        })
    }

    fn update_plugin(
        &self,
        name: &str,
        _trust_native_ui: bool,
    ) -> Result<PluginUpdateReply, Problem> {
        match name {
            "weather" => {
                self.plugin_updates
                    .lock()
                    .expect("plugin updates")
                    .push(name.to_string());
                Ok(PluginUpdateReply {
                    name: name.to_string(),
                    version: "1.2.0".into(),
                    description: "forecast".into(),
                    partial: false,
                    native_ui: false,
                    warnings: Vec::new(),
                    compatibility: None,
                })
            }
            "files" => Err(Problem::Invalid(
                "built-in plugin is composed by a mode".into(),
            )),
            _ => Err(NOT_FOUND),
        }
    }

    fn team_roster(&self) -> Result<TeamRoster, Problem> {
        *self.rosters.lock().expect("rosters") += 1;
        Ok(TeamRoster {
            roots: vec!["C:/roster".into()],
            teams: vec![TeamRosterEntry {
                slug: "reviewers".into(),
                name: "Reviewers".into(),
                description: "read the diff".into(),
                members: vec!["reviewer".into()],
            }],
        })
    }

    fn spawn_subagent(
        &self,
        parent: &str,
        child: &str,
        name: &str,
        request: &SubagentSpawnRequest,
    ) -> Result<SubagentSpawnReply, Problem> {
        self.spawns.lock().expect("spawns").push((
            parent.to_string(),
            child.to_string(),
            name.to_string(),
            request.clone(),
        ));
        Ok(SubagentSpawnReply {
            session: parent.to_string(),
            child: child.to_string(),
            name: name.to_string(),
            accepted: true,
            log: format!("C:/data/subagents/{child}.log"),
        })
    }

    fn prompt_child(&self, parent: &str, child: &str, text: &str) -> Result<PromptReply, Problem> {
        self.prompts.lock().expect("prompts").push((
            parent.to_string(),
            child.to_string(),
            text.to_string(),
        ));
        Ok(PromptReply {
            child: child.to_string(),
            accepted: true,
        })
    }

    fn skills(&self) -> Result<SkillsReport, Problem> {
        Ok(SkillsReport {
            roots: vec!["C:/skills".into()],
            skills: vec![
                SkillEntry {
                    name: "review".into(),
                    description: "read the diff".into(),
                    root: "C:/skills".into(),
                    dir: "C:/skills/review".into(),
                    path: "C:/skills/review/SKILL.md".into(),
                    enabled: true,
                },
                SkillEntry {
                    name: "quiet".into(),
                    description: String::new(),
                    root: "C:/skills".into(),
                    dir: "C:/skills/quiet".into(),
                    path: "C:/skills/quiet/SKILL.md.disabled".into(),
                    enabled: false,
                },
            ],
            ..SkillsReport::default()
        })
    }

    fn skill_detail(&self, name: &str) -> Result<SkillDetail, Problem> {
        Ok(SkillDetail {
            name: name.to_string(),
            description: "read the diff".into(),
            body: "# Review\n\nRead the diff.".into(),
            root: "C:/skills".into(),
            dir: format!("C:/skills/{name}"),
            path: format!("C:/skills/{name}/SKILL.md"),
            enabled: true,
            ..SkillDetail::default()
        })
    }

    fn set_skill_roots(&self, request: &SkillRootsUpdateRequest) -> Result<SkillsReport, Problem> {
        Ok(SkillsReport {
            roots: request.roots.clone(),
            skills: self.skills()?.skills,
            ..SkillsReport::default()
        })
    }

    fn set_skill_enabled(&self, name: &str, enabled: bool) -> Result<MutationReply, Problem> {
        self.skill_toggles
            .lock()
            .expect("skill toggles")
            .push((name.to_string(), enabled));
        Ok(MutationReply {
            name: name.to_string(),
            enabled,
            message: format!("{name}: {}", if enabled { "enabled" } else { "disabled" }),
        })
    }

    fn update_skill(
        &self,
        name: &str,
        request: &SkillUpdateRequest,
    ) -> Result<MutationReply, Problem> {
        self.skill_updates
            .lock()
            .expect("skill updates")
            .push((name.to_string(), request.clone()));
        Ok(MutationReply {
            name: if request.new_name.trim().is_empty() {
                name.to_string()
            } else {
                request.new_name.clone()
            },
            enabled: true,
            message: "updated".into(),
        })
    }

    fn install_skill(&self, request: &SkillInstallRequest) -> Result<MutationReply, Problem> {
        if request.from.trim().is_empty() {
            return Err(Problem::Invalid(
                "an install needs a source directory".into(),
            ));
        }
        Ok(MutationReply {
            name: "installed".into(),
            enabled: true,
            message: "copied".into(),
        })
    }

    fn create_skill(&self, request: &SkillCreateRequest) -> Result<MutationReply, Problem> {
        self.skill_creates
            .lock()
            .expect("skill creates")
            .push(request.clone());
        Ok(MutationReply {
            name: request.name.clone(),
            enabled: true,
            message: "created".into(),
        })
    }

    fn delete_skill(&self, name: &str) -> Result<MutationReply, Problem> {
        self.skill_deletes
            .lock()
            .expect("skill deletes")
            .push(name.to_string());
        Ok(MutationReply {
            name: name.to_string(),
            enabled: false,
            message: "deleted".into(),
        })
    }

    fn open_skill(&self, name: &str, target: &str) -> Result<SkillOpenReply, Problem> {
        self.skill_opens
            .lock()
            .expect("skill opens")
            .push((name.to_string(), target.to_string()));
        Ok(SkillOpenReply {
            name: name.to_string(),
            target: target.to_string(),
            path: format!("C:/skills/{name}/SKILL.md"),
            opened: true,
            message: "opened".into(),
        })
    }

    fn mcp(&self) -> Result<McpReport, Problem> {
        Ok(McpReport {
            servers: vec![McpEntry {
                name: "filesystem".into(),
                config: McpServerFields {
                    transport: "stdio".into(),
                    command: vec!["npx".into(), "-y".into(), "server".into()],
                    url: String::new(),
                    env: Vec::new(),
                    headers: std::collections::BTreeMap::new(),
                    timeout_ms: 0,
                    allowed_tools: vec!["read_file".into()],
                    denied_tools: vec!["write_file".into()],
                },
                oauth: false,
                enabled: true,
                complete: true,
                problem: String::new(),
            }],
        })
    }

    fn set_mcp_enabled(&self, name: &str, enabled: bool) -> Result<MutationReply, Problem> {
        self.mcp_toggles
            .lock()
            .expect("mcp toggles")
            .push((name.to_string(), enabled));
        Ok(MutationReply {
            name: name.to_string(),
            enabled,
            message: format!("{name}: {}", if enabled { "enabled" } else { "disabled" }),
        })
    }

    fn install_mcp(&self, request: &McpInstallRequest) -> Result<MutationReply, Problem> {
        self.mcp_installs
            .lock()
            .expect("mcp installs")
            .push(request.clone());
        Ok(MutationReply {
            name: request.name.clone(),
            enabled: true,
            message: "written".into(),
        })
    }

    fn update_mcp(&self, request: &McpUpdateRequest) -> Result<MutationReply, Problem> {
        self.mcp_updates
            .lock()
            .expect("mcp updates")
            .push(request.clone());
        Ok(MutationReply {
            name: if request.new_name.trim().is_empty() {
                request.name.clone()
            } else {
                request.new_name.clone()
            },
            enabled: true,
            message: "updated".into(),
        })
    }

    fn remove_mcp(&self, name: &str) -> Result<MutationReply, Problem> {
        self.mcp_removes
            .lock()
            .expect("mcp removes")
            .push(name.to_string());
        Ok(MutationReply {
            name: name.to_string(),
            enabled: false,
            message: "removed".into(),
        })
    }

    fn probe_mcp(&self, name: &str) -> Result<McpProbeReply, Problem> {
        self.mcp_probes
            .lock()
            .expect("mcp probes")
            .push(name.to_string());
        Ok(McpProbeReply {
            name: name.to_string(),
            ok: true,
            status: "connected".into(),
            server_name: "fake".into(),
            server_version: "1.0".into(),
            tools: vec![McpTool {
                name: "read_file".into(),
                description: "Read a file".into(),
                allowed: true,
            }],
            ..McpProbeReply::default()
        })
    }

    fn mcp_log(&self, limit: usize) -> Result<Vec<h_agent_config::MCPConnectionLogEntry>, Problem> {
        let mut entries = vec![h_agent_config::MCPConnectionLogEntry {
            at: "2026-12-29T00:00:00Z".into(),
            server: "filesystem".into(),
            transport: "stdio".into(),
            source: "runtime".into(),
            status: "connected".into(),
            ok: true,
            tool_count: 2,
            hidden_tools: 1,
            error: String::new(),
        }];
        if limit > 0 {
            entries.truncate(limit);
        }
        Ok(entries)
    }

    fn mcp_oauth_status(&self, name: &str) -> Result<McpOAuthStatus, Problem> {
        Ok(McpOAuthStatus {
            name: name.to_string(),
            configured: true,
            authorized: self
                .mcp_oauth_logins
                .lock()
                .expect("mcp oauth logins")
                .contains(&name.to_string()),
            token_path: format!("C:/data/mcp-oauth/{name}.json"),
            ..McpOAuthStatus::default()
        })
    }

    fn start_mcp_oauth(&self, name: &str) -> Result<MutationReply, Problem> {
        self.mcp_oauth_logins
            .lock()
            .expect("mcp oauth logins")
            .push(name.to_string());
        Ok(MutationReply {
            name: name.to_string(),
            enabled: true,
            message: "login started".into(),
        })
    }

    fn logout_mcp_oauth(&self, name: &str) -> Result<McpOAuthStatus, Problem> {
        self.mcp_oauth_logouts
            .lock()
            .expect("mcp oauth logouts")
            .push(name.to_string());
        Ok(McpOAuthStatus {
            name: name.to_string(),
            configured: true,
            authorized: false,
            ..McpOAuthStatus::default()
        })
    }

    fn dispatch_team(&self, request: &TeamDispatchRequest) -> Result<TeamDispatchReply, Problem> {
        self.dispatches
            .lock()
            .expect("dispatches")
            .push(request.clone());
        Ok(TeamDispatchReply {
            team: request.team.clone(),
            board: format!("{}-20261203-120000", request.team),
            pid: 4242,
            log: "C:/data/teams/demo.log".into(),
        })
    }

    fn retry_team(
        &self,
        board: &str,
        request: &TeamDispatchRequest,
    ) -> Result<TeamDispatchReply, Problem> {
        self.dispatches
            .lock()
            .expect("dispatches")
            .push(request.clone());
        if board == "missing-20261203-120000" {
            return Err(NOT_FOUND);
        }
        Ok(TeamDispatchReply {
            team: request.team.clone(),
            board: board.to_string(),
            pid: 4243,
            log: "C:/data/teams/demo.log".into(),
        })
    }

    fn stop_team(&self, board: &str) -> Result<TeamStopReply, Problem> {
        self.stops.lock().expect("stops").push(board.to_string());
        if board == "gone-20261203-120000" {
            return Err(Problem::Conflict("the team already finished".into()));
        }
        if board == "old-20261203-120000" {
            return Ok(TeamStopReply {
                board: board.to_string(),
                stopped: false,
                requested: true,
            });
        }
        Ok(TeamStopReply {
            board: board.to_string(),
            stopped: true,
            requested: true,
        })
    }

    fn enqueue_team_task(
        &self,
        board: &str,
        request: &TeamEnqueueRequest,
    ) -> Result<TeamTaskReply, Problem> {
        if board == "missing-20261203-120000" {
            return Err(NOT_FOUND);
        }
        self.enqueues
            .lock()
            .expect("enqueues")
            .push((board.to_string(), request.clone()));
        Ok(TeamTaskReply {
            board: board.to_string(),
            id: "t-new".into(),
            subject: request.subject.clone(),
            status: "pending".into(),
            owner: None,
            blocked_by: request.blocked_by.clone(),
            waiting_on: Vec::new(),
            missing: Vec::new(),
            attempts: 0,
            last_error: None,
            max_attempts: request.max_attempts,
            ready: true,
        })
    }

    fn retry_team_task(&self, board: &str, id: &str) -> Result<TeamTaskReply, Problem> {
        if board == "missing-20261203-120000" {
            return Err(NOT_FOUND);
        }
        if id == "stuck" {
            return Err(Problem::Conflict("task is not failed".into()));
        }
        self.retry_tasks
            .lock()
            .expect("retry tasks")
            .push((board.to_string(), id.to_string()));
        Ok(TeamTaskReply {
            board: board.to_string(),
            id: id.to_string(),
            subject: "work".into(),
            status: "pending".into(),
            owner: None,
            blocked_by: Vec::new(),
            waiting_on: Vec::new(),
            missing: Vec::new(),
            attempts: 1,
            last_error: Some("broke".into()),
            max_attempts: Some(2),
            ready: true,
        })
    }

    fn reopen_team_task(&self, board: &str, id: &str) -> Result<TeamTaskReply, Problem> {
        if board == "missing-20261203-120000" {
            return Err(NOT_FOUND);
        }
        if id == "stuck" {
            return Err(Problem::Conflict("task is not in_progress".into()));
        }
        self.reopen_tasks
            .lock()
            .expect("reopen tasks")
            .push((board.to_string(), id.to_string()));
        Ok(TeamTaskReply {
            board: board.to_string(),
            id: id.to_string(),
            subject: "work".into(),
            status: "pending".into(),
            owner: None,
            blocked_by: Vec::new(),
            waiting_on: Vec::new(),
            missing: Vec::new(),
            attempts: 1,
            last_error: None,
            max_attempts: Some(2),
            ready: true,
        })
    }

    fn github_credential(&self) -> Result<GithubCredentialStatus, Problem> {
        let saved = self
            .credential
            .lock()
            .expect("credential")
            .as_ref()
            .is_some();
        Ok(GithubCredentialStatus {
            available: true,
            saved,
            backend: "fake-credential-store".into(),
            note: if saved {
                "saved".into()
            } else {
                "none saved".into()
            },
        })
    }

    fn set_github_credential(&self, token: &str) -> Result<GithubCredentialStatus, Problem> {
        if token.trim().is_empty() {
            return Err(Problem::Invalid("a credential needs a token".into()));
        }
        *self.credential.lock().expect("credential") = Some(token.to_string());
        self.credential_writes
            .lock()
            .expect("credential writes")
            .push(token.to_string());
        self.github_credential()
    }

    fn remove_github_credential(&self) -> Result<GithubCredentialStatus, Problem> {
        *self.credential.lock().expect("credential") = None;
        self.github_credential()
    }

    fn publish_pr(
        &self,
        session: &str,
        request: &PrPublishRequest,
    ) -> Result<PrPublishReply, Problem> {
        self.publishes
            .lock()
            .expect("publishes")
            .push((session.to_string(), request.clone()));
        Ok(PrPublishReply {
            session: session.to_string(),
            accepted: true,
            log: format!("C:/data/pull-requests/{session}.log"),
        })
    }

    fn ci_status(&self, request: &CiStatusRequest) -> Result<CiStatusReply, Problem> {
        self.ci_statuses
            .lock()
            .expect("ci statuses")
            .push(request.clone());
        Ok(CiStatusReply {
            repo: request.repo.clone(),
            reference: request.reference.clone(),
            sha: "abc123".into(),
            branch: "main".into(),
            state: "failure".into(),
            legacy_state: "failure".into(),
            checks: vec![CiCheck {
                source: "check".into(),
                name: "build".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                ..CiCheck::default()
            }],
            checks_truncated: false,
            runs: vec![CiRun {
                id: 42,
                name: "CI".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
                ..CiRun::default()
            }],
            pr: None,
            fetched_at: 1_700_000_000_000,
        })
    }

    fn ci_rerun(&self, request: &CiRerunRequest) -> Result<CiRerunReply, Problem> {
        self.ci_reruns
            .lock()
            .expect("ci reruns")
            .push(request.clone());
        Ok(CiRerunReply {
            repo: request.repo.clone(),
            run_id: request.run_id,
            failed_only: request.failed_only,
            accepted: true,
        })
    }

    fn ci_review(&self, request: &CiReviewRequest) -> Result<CiActionReply, Problem> {
        self.ci_reviews
            .lock()
            .expect("ci reviews")
            .push(request.clone());
        Ok(CiActionReply {
            action: "review".into(),
            repo: request.repo.clone(),
            pr: request.pr,
            state: "APPROVED".into(),
            url: "https://example.invalid/pr/12#pullrequestreview-1".into(),
            ..CiActionReply::default()
        })
    }

    fn ci_comment(&self, request: &CiCommentRequest) -> Result<CiActionReply, Problem> {
        self.ci_comments
            .lock()
            .expect("ci comments")
            .push(request.clone());
        Ok(CiActionReply {
            action: "comment".into(),
            repo: request.repo.clone(),
            pr: request.pr,
            state: "created".into(),
            url: "https://example.invalid/pr/12#issuecomment-1".into(),
            ..CiActionReply::default()
        })
    }

    fn ci_merge(&self, request: &CiMergeRequest) -> Result<CiActionReply, Problem> {
        self.ci_merges
            .lock()
            .expect("ci merges")
            .push(request.clone());
        Ok(CiActionReply {
            action: "merge".into(),
            repo: request.repo.clone(),
            pr: request.pr,
            state: "merged".into(),
            sha: "abc123".into(),
            message: "Pull Request successfully merged".into(),
            ..CiActionReply::default()
        })
    }

    fn market_rollback(
        &self,
        name: &str,
        snapshot_id: Option<&str>,
    ) -> Result<MarketMutationReply, Problem> {
        self.market_rollbacks
            .lock()
            .expect("market rollbacks")
            .push(name.to_string());
        self.market_rollback_snapshots
            .lock()
            .expect("market rollback snapshots")
            .push(snapshot_id.map(str::to_string));
        if name == "missing" {
            return Err(Problem::NotFound(
                "market: no previous version is kept for that bundle",
            ));
        }
        Ok(MarketMutationReply {
            name: name.to_string(),
            version: "1.0.0".into(),
            message: format!("{name} 1.0.0 restored (rolled back from 2.0.0)"),
        })
    }
}

struct Fixture {
    addr: String,
    token: String,
    server: Server,
    data_dir: PathBuf,
    admin: Arc<FakeAdmin>,
    _temp: TempGuard,
}

impl Fixture {
    fn start(label: &str, wired: bool) -> Self {
        let data_dir = std::env::temp_dir().join(format!(
            "agent-control-route-{}-{}-{}",
            label,
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let admin = Arc::new(FakeAdmin::default());
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "control-route-test".to_string(),
            poll_interval: Duration::from_millis(2),
            delta_interval: Duration::from_millis(2),
            control_admin: if wired {
                Some(admin.clone() as Arc<dyn Admin>)
            } else {
                None
            },
            ..Options::default()
        };
        let server = Server::new(options).expect("start server");
        let worker = server.clone();
        thread::spawn(move || {
            let _ = worker.listen_and_serve();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let addr = loop {
            if let Some(addr) = server.addr() {
                break addr;
            }
            assert!(Instant::now() < deadline, "server did not bind");
            thread::sleep(Duration::from_millis(2));
        };
        Self {
            addr,
            token: server.token().to_string(),
            server,
            data_dir: data_dir.clone(),
            admin,
            _temp: TempGuard(data_dir),
        }
    }

    fn api(&self, method: &str, path: &str) -> (u16, Vec<u8>) {
        self.api_body(method, path, None)
    }

    fn api_body(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Vec<u8>) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let bytes = body.map(|body| serde_json::to_vec(body).expect("encode"));
        let length = bytes.as_ref().map(Vec::len).unwrap_or(0);
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-H-Agent-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {length}\r\n\r\n",
            self.addr
        );
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write request");
        if let Some(bytes) = bytes {
            stream.write_all(&bytes).expect("write body");
        }
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator");
        let head = std::str::from_utf8(&response[..split]).expect("utf8 head");
        let status = head
            .split("\r\n")
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status");
        (status, response[split + 4..].to_vec())
    }

    fn api_without_origin(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Vec<u8>) {
        let bearer = format!("Bearer {}", self.token);
        let bytes = body.map(|body| serde_json::to_vec(body).expect("encode"));
        let length = bytes.as_ref().map(Vec::len).unwrap_or(0);
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-H-Agent-Protocol: 1\r\nAuthorization: {bearer}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {length}\r\n\r\n",
            self.addr
        );
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write request");
        if let Some(bytes) = bytes {
            stream.write_all(&bytes).expect("write body");
        }
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator");
        let head = std::str::from_utf8(&response[..split]).expect("utf8 head");
        let status = head
            .split("\r\n")
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status");
        (status, response[split + 4..].to_vec())
    }

    fn create_session(&self) -> String {
        let workspace = self.data_dir.join("workspace");
        let _ = fs::create_dir_all(&workspace);
        let body = json!({
            "workspace": workspace.to_string_lossy(),
            "model": "control-route-model",
        });
        let (status, bytes) = self.api_body("POST", "/api/sessions", Some(&body));
        assert_eq!(
            status,
            201,
            "create failed: {}",
            String::from_utf8_lossy(&bytes)
        );
        let value: Value = serde_json::from_slice(&bytes).expect("decode create");
        value["session"]["id"].as_str().expect("id").to_string()
    }

    fn catalog(&self, parent: &str, child: &str, mode: Mode) {
        let entry = CatalogEntry::new(child, mode).with_name(child);
        self.server
            .append_event(parent, &entry.event(parent))
            .expect("append catalog");
        // A catalog row can outlive its log; the prompt route checks the log is
        // there before starting a process, so the fixture creates an empty one.
        let sessions = self.data_dir.join("sessions");
        fs::create_dir_all(&sessions).expect("sessions dir");
        fs::write(sessions.join(format!("{child}.jsonl")), "").expect("child log");
    }

    fn child_prompt(&self, child: &str, text: &str, tools: &[&str], label: &str) {
        let path = self
            .data_dir
            .join("sessions")
            .join(format!("{child}.jsonl"));
        let store = h_agent_session::Store::open(&path, h_agent_session::store::configured())
            .expect("open child log");
        let mut descriptor = h_agent_subagent::Descriptor::one_shot("local").with_tool_filter(
            h_agent_subagent::ToolFilter {
                allow: Some(tools.iter().map(|name| (*name).to_string()).collect()),
                deny: None,
            },
        );
        descriptor.label = Some(label.to_string());
        let descriptor_event = descriptor.event(child);
        store.append(&descriptor_event).expect("append descriptor");
        let user = h_agent_core::Event::new(
            child,
            h_agent_core::event::EventType::USER_MESSAGE,
            Some(json!({"text": text})),
        );
        store.append(&user).expect("append prompt");
    }
}

#[test]
fn plugin_catalog_route_lists_every_source_and_reload_is_a_guarded_post() {
    let fixture = Fixture::start("plugins", true);
    let (status, bytes) = fixture.api("GET", "/api/plugins");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    let plugins = value["plugins"].as_array().expect("plugins array");
    assert_eq!(plugins.len(), 2);
    assert_eq!(plugins[0]["id"], json!("files"));
    assert_eq!(plugins[0]["source"], json!("builtin"));
    assert_eq!(plugins[0]["enabled"], json!(true));
    assert!(
        plugins[0].get("prompt").is_none(),
        "catalog must stay prompt-free"
    );
    assert_eq!(plugins[1]["id"], json!("weather"));
    assert_eq!(plugins[1]["source"], json!("process"));
    assert_eq!(plugins[1]["enabled"], json!(false));
    assert_eq!(plugins[1]["ui"]["title"], json!("天气"));
    assert_eq!(*fixture.admin.plugin_reloads.lock().expect("reloads"), 0);

    // Reload without Origin is refused before it reaches the admin.
    let (status, _) = fixture.api_without_origin("POST", "/api/plugins/reload", Some(&json!({})));
    assert_eq!(status, 403);
    assert_eq!(*fixture.admin.plugin_reloads.lock().expect("reloads"), 0);

    let (status, bytes) = fixture.api_body("POST", "/api/plugins/reload", Some(&json!({})));
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(*fixture.admin.plugin_reloads.lock().expect("reloads"), 1);
    assert!(value["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .any(|note| note.as_str().unwrap_or("").contains("下次")
            || note.as_str().unwrap_or("").contains("下一轮对话自动生效")));
    assert_eq!(value["plugins"].as_array().map(Vec::len), Some(2));

    let (status, _) = fixture.api("POST", "/api/plugins");
    assert!(status == 404 || status == 405, "unexpected status {status}");

    // Toggling is a guarded POST, mirrors skill/MCP enable/disable, and answers
    // with the canonical enabled flag rather than the whole catalog.
    let (status, _) =
        fixture.api_without_origin("POST", "/api/plugins/weather/enable", Some(&json!({})));
    assert_eq!(status, 403);
    assert!(fixture
        .admin
        .plugin_toggles
        .lock()
        .expect("plugin toggles")
        .is_empty());

    let (status, bytes) = fixture.api_body("POST", "/api/plugins/weather/enable", Some(&json!({})));
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["name"], json!("weather"));
    assert_eq!(value["enabled"], json!(true));
    assert_eq!(
        *fixture.admin.plugin_toggles.lock().expect("plugin toggles"),
        vec![("weather".to_string(), true)]
    );

    let (status, bytes) =
        fixture.api_body("POST", "/api/plugins/weather/disable", Some(&json!({})));
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["enabled"], json!(false));
    assert_eq!(
        *fixture.admin.plugin_toggles.lock().expect("plugin toggles"),
        vec![
            ("weather".to_string(), true),
            ("weather".to_string(), false)
        ]
    );

    let (status, bytes) = fixture.api_body("POST", "/api/plugins/files/disable", Some(&json!({})));
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    let (status, _) = fixture.api_body("POST", "/api/plugins/ghost/enable", Some(&json!({})));
    assert_eq!(status, 404);

    // Uninstalling is the same guarded POST shape, reaches the admin with the
    // plugin name, and refuses built-ins and unknown names like toggling does.
    let (status, _) = fixture.api_without_origin("POST", "/api/plugins/weather/remove", None);
    assert_eq!(status, 403);
    assert!(fixture
        .admin
        .plugin_removals
        .lock()
        .expect("plugin removals")
        .is_empty());

    let (status, bytes) = fixture.api_body("POST", "/api/plugins/weather/remove", None);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["name"], json!("weather"));
    assert_eq!(value["enabled"], json!(false));
    assert_eq!(
        *fixture
            .admin
            .plugin_removals
            .lock()
            .expect("plugin removals"),
        vec!["weather".to_string()]
    );

    let (status, bytes) = fixture.api_body("POST", "/api/plugins/files/remove", None);
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    let (status, _) = fixture.api_body("POST", "/api/plugins/ghost/remove", None);
    assert_eq!(status, 404);
    let (status, _) = fixture.api("GET", "/api/plugins/weather/remove");
    assert!(status == 404 || status == 405, "unexpected status {status}");

    // Import is a guarded POST with a JSON body: the dry-run flag and path reach
    // the admin unchanged, and a missing path is refused before it does.
    let (status, _) = fixture.api_without_origin(
        "POST",
        "/api/plugins/import",
        Some(&json!({"path": "C:/src/demo"})),
    );
    assert_eq!(status, 403);
    let (status, bytes) = fixture.api_body(
        "POST",
        "/api/plugins/import",
        Some(&json!({"path": "C:/src/demo", "dryRun": true})),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["name"], json!("imported-demo"));
    assert_eq!(value["dryRun"], json!(true));
    assert_eq!(value["skills"], json!(["demo-skill"]));
    assert_eq!(value["permissions"], json!(["read_tool"]));
    assert_eq!(value["files"], json!(["SKILL.md", "plugin.json"]));
    assert_eq!(value["filesTruncated"], json!(false));
    assert_eq!(value["prompts"][0]["kind"], json!("skill"));
    assert_eq!(value["prompts"][0]["text"], json!("Review the diff."));
    assert_eq!(value["promptsTruncated"], json!(false));
    {
        let imports = fixture.admin.plugin_imports.lock().expect("plugin imports");
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].path, "C:/src/demo");
        assert!(imports[0].dry_run);
        assert!(!imports[0].force);
    }
    let (status, bytes) =
        fixture.api_body("POST", "/api/plugins/import", Some(&json!({"path": ""})));
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));

    // Updating re-imports from the recorded local source; unknown plugins 404
    // and built-ins stay refused.
    let (status, _) = fixture.api_without_origin("POST", "/api/plugins/weather/update", None);
    assert_eq!(status, 403);
    let (status, bytes) = fixture.api_body("POST", "/api/plugins/weather/update", None);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["name"], json!("weather"));
    assert_eq!(value["version"], json!("1.2.0"));
    assert_eq!(
        *fixture.admin.plugin_updates.lock().expect("plugin updates"),
        vec!["weather".to_string()]
    );
    let (status, bytes) = fixture.api_body("POST", "/api/plugins/files/update", None);
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    let (status, _) = fixture.api_body("POST", "/api/plugins/ghost/update", None);
    assert_eq!(status, 404);
}

#[test]
fn plugin_catalog_route_without_a_wired_admin_reports_not_implemented() {
    let fixture = Fixture::start("plugins-off", false);
    let (status, bytes) = fixture.api("GET", "/api/plugins");
    assert_eq!(status, 501);
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(value.to_string().contains("plugin catalog"));
}

#[test]
fn a_new_subagent_gets_an_id_a_name_and_a_catalog_row_before_the_process_starts() {
    let fixture = Fixture::start("spawn", true);
    let parent = fixture.create_session();
    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents"),
        Some(&json!({"prompt": "  summarise the tree  ", "label": "note"})),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["accepted"], json!(true));
    let child = value["child"].as_str().expect("child id").to_string();
    // The spawn route must mint a child id, not a session id. The subagent
    // runner rejects ids containing `_`, so an `s_…` value would pass this
    // route, write a catalog row, and then fail in a process nobody can see.
    assert!(
        h_agent_subagent::is_child_id(&child),
        "spawn returned a non-child id: {child:?}"
    );
    assert_eq!(value["name"], json!("agent-1"));
    assert!(value["log"].as_str().unwrap_or("").ends_with(".log"));

    let calls = fixture.admin.spawns.lock().expect("spawns");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, parent);
    assert_eq!(calls[0].1, child);
    assert_eq!(calls[0].2, "agent-1");
    assert_eq!(calls[0].3.prompt, "summarise the tree");
    assert_eq!(calls[0].3.label, "note");
    assert_eq!(calls[0].3.tools, "read-only");
    assert_eq!(calls[0].3.brief, "");
    drop(calls);

    // The parent log now carries the row, and the tree route reads it as a child
    // even though no process in this test ever writes the child log.
    let (status, bytes) =
        fixture.api_body("GET", &format!("/api/sessions/{parent}/subagents"), None);
    assert_eq!(status, 200);
    let tree: Value = serde_json::from_slice(&bytes).expect("tree");
    assert_eq!(tree["count"], json!(1), "tree: {tree}");
    assert_eq!(tree["subagents"][0]["sessionId"], json!(child));
    assert_eq!(tree["subagents"][0]["name"], json!("agent-1"));
}

#[test]
fn a_spawn_without_a_prompt_is_refused_before_any_process_starts() {
    let fixture = Fixture::start("spawn-empty", true);
    let parent = fixture.create_session();
    let (status, _) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents"),
        Some(&json!({"prompt": "   "})),
    );
    assert_eq!(status, 422);
    assert!(fixture.admin.spawns.lock().expect("spawns").is_empty());
}

#[test]
fn a_spawn_carries_the_chosen_tools_and_the_handoff_sheet() {
    let fixture = Fixture::start("spawn-tools-brief", true);
    let parent = fixture.create_session();
    let available = h_agent_subagent::tools::available_names(&fixture.data_dir);
    assert!(!available.is_empty());
    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents"),
        Some(&json!({
            "prompt": "列出目录",
            "mode": "continuable",
            "tools": ["all"],
            "brief": {"goal": "列出顶层目录", "files": ["Cargo.toml"], "context": "已经看过 README"}
        })),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    {
        let calls = fixture.admin.spawns.lock().expect("spawns");
        assert_eq!(calls.len(), 1);
        let spawn = &calls[0].3;
        assert_eq!(spawn.mode, "continuable");
        let wanted: Vec<&str> = spawn.tools.split(',').collect();
        assert_eq!(
            wanted,
            available.iter().map(String::as_str).collect::<Vec<_>>()
        );
        let brief: Value = serde_json::from_str(&spawn.brief).expect("brief json");
        assert_eq!(brief["goal"], json!("列出顶层目录"));
        assert_eq!(brief["files"], json!(["Cargo.toml"]));
    }

    let parent = fixture.create_session();
    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents"),
        Some(&json!({"prompt": "看看", "tools": ["fs_read"]})),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    {
        let calls = fixture.admin.spawns.lock().expect("spawns");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].3.tools, "fs_read");
        assert_eq!(calls[1].3.brief, "");
    }

    // An explicit empty list means "no tools at all", not the read-only default.
    let parent = fixture.create_session();
    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents"),
        Some(&json!({"prompt": "看看", "tools": []})),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let calls = fixture.admin.spawns.lock().expect("spawns");
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].3.tools, "none");
}

#[test]
fn a_spawn_with_an_unknown_tool_or_a_bad_brief_is_refused_before_any_process_starts() {
    let fixture = Fixture::start("spawn-bad-tools", true);
    let parent = fixture.create_session();
    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents"),
        Some(&json!({"prompt": "go", "tools": ["fs_teleport"]})),
    );
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    assert!(String::from_utf8_lossy(&bytes).contains("fs_teleport"));

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents"),
        Some(&json!({"prompt": "go", "brief": {"goals": "typo"}})),
    );
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    assert!(String::from_utf8_lossy(&bytes).contains("goals"));
    assert!(fixture.admin.spawns.lock().expect("spawns").is_empty());
}

#[test]
fn a_continuable_child_accepts_one_prompt_and_a_one_shot_child_does_not() {
    let fixture = Fixture::start("prompt", true);
    let parent = fixture.create_session();
    fixture.catalog(&parent, "agent-continuable", Mode::Continuable);
    fixture.catalog(&parent, "agent-one-shot", Mode::OneShot);

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents/agent-continuable/prompt"),
        Some(&json!({"text": "  keep going  "})),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["child"], "agent-continuable");
    assert_eq!(value["accepted"], true);
    let prompts = fixture.admin.prompts.lock().expect("prompts").clone();
    assert_eq!(
        prompts,
        vec![(
            parent.clone(),
            "agent-continuable".to_string(),
            "keep going".to_string()
        )]
    );

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents/agent-one-shot/prompt"),
        Some(&json!({"text": "again"})),
    );
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&bytes));

    let (status, _) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents/nobody/prompt"),
        Some(&json!({"text": "again"})),
    );
    assert_eq!(status, 404);
}

#[test]
fn a_settled_child_can_be_retried_with_its_original_prompt_label_tools_and_mode() {
    let fixture = Fixture::start("retry", true);
    let parent = fixture.create_session();
    let entry = CatalogEntry::new("agent-stuck", Mode::Continuable)
        .with_name("agent-1")
        .with_label("note");
    fixture
        .server
        .append_event(&parent, &entry.event(&parent))
        .expect("append catalog");
    fixture.child_prompt(
        "agent-stuck",
        "  original brief  ",
        &["fs_read", "fs_grep"],
        "note",
    );

    let (status, bytes) = fixture.api(
        "POST",
        &format!("/api/sessions/{parent}/subagents/agent-stuck/retry"),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    let retried = value["child"].as_str().expect("child id").to_string();
    assert_ne!(retried, "agent-stuck");
    assert_eq!(value["accepted"], json!(true));
    let calls = fixture.admin.spawns.lock().expect("spawns").clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, parent);
    assert_eq!(calls[0].1, retried);
    assert_eq!(calls[0].3.prompt, "original brief");
    assert_eq!(calls[0].3.label, "note");
    assert_eq!(calls[0].3.mode, "continuable");
    assert_eq!(calls[0].3.tools, "fs_read,fs_grep");
    assert_eq!(calls[0].3.brief, "");

    let (status, bytes) =
        fixture.api_body("GET", &format!("/api/sessions/{parent}/subagents"), None);
    assert_eq!(status, 200);
    let tree: Value = serde_json::from_slice(&bytes).expect("tree");
    assert_eq!(tree["count"], json!(2), "tree: {tree}");
    assert!(tree["subagents"]
        .as_array()
        .expect("rows")
        .iter()
        .any(|row| row["sessionId"] == json!(retried)));

    // A missing child is 404; a child whose log has no user message is 409,
    // and neither starts a process.
    let (status, _) = fixture.api(
        "POST",
        &format!("/api/sessions/{parent}/subagents/nobody/retry"),
    );
    assert_eq!(status, 404);
    fixture.catalog(&parent, "agent-empty", Mode::OneShot);
    let (status, bytes) = fixture.api(
        "POST",
        &format!("/api/sessions/{parent}/subagents/agent-empty/retry"),
    );
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&bytes));
    assert_eq!(fixture.admin.spawns.lock().expect("spawns").len(), 1);
}

#[test]
fn an_interrupt_writes_the_marker_the_runner_polls() {
    let fixture = Fixture::start("interrupt", true);
    let parent = fixture.create_session();
    fixture.catalog(&parent, "agent-running", Mode::Continuable);

    let (status, bytes) = fixture.api(
        "POST",
        &format!("/api/sessions/{parent}/subagents/agent-running/interrupt"),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let marker = fixture
        .data_dir
        .join("sessions")
        .join("agent-running.cancel");
    assert!(marker.is_file(), "{}", marker.display());

    let (status, _) = fixture.api(
        "POST",
        &format!("/api/sessions/{parent}/subagents/stranger/interrupt"),
    );
    assert_eq!(status, 404);
}

#[test]
fn a_team_dispatch_and_stop_cross_the_process_boundary() {
    let fixture = Fixture::start("team", true);
    let (status, bytes) = fixture.api_body(
        "POST",
        "/api/teams",
        Some(&json!({"team": "reviewers", "maxParallel": 2})),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["board"], "reviewers-20261203-120000");
    assert_eq!(value["pid"], 4242);
    let dispatches = fixture.admin.dispatches.lock().expect("dispatches").clone();
    assert_eq!(dispatches.len(), 1);
    assert_eq!(dispatches[0].team, "reviewers");
    assert_eq!(dispatches[0].max_parallel, Some(2));

    let (status, bytes) =
        fixture.api_body("POST", "/api/teams/reviewers-20261203-120000/stop", None);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    assert_eq!(
        fixture.admin.stops.lock().expect("stops").clone(),
        vec!["reviewers-20261203-120000".to_string()]
    );

    let (status, _) = fixture.api_body("POST", "/api/teams/gone-20261203-120000/stop", None);
    assert_eq!(status, 409);
}

#[test]
fn a_retry_reuses_the_board_and_an_old_run_gets_a_requested_stop() {
    let fixture = Fixture::start("retry", true);
    let (status, bytes) = fixture.api_body(
        "POST",
        "/api/teams/reviewers-20261203-120000/retry",
        Some(&json!({"team": "reviewers"})),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["board"], "reviewers-20261203-120000");
    assert_eq!(
        fixture.admin.dispatches.lock().expect("dispatches").len(),
        1
    );

    let (status, bytes) = fixture.api_body(
        "POST",
        "/api/teams/missing-20261203-120000/retry",
        Some(&json!({"team": "reviewers"})),
    );
    assert_eq!(status, 404, "{}", String::from_utf8_lossy(&bytes));

    let (status, bytes) = fixture.api_body("POST", "/api/teams/old-20261203-120000/stop", None);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["requested"], true);
    assert_eq!(value["stopped"], false);
}

#[test]
fn a_new_task_can_be_enqueued_on_a_board_and_a_failed_task_retried() {
    let fixture = Fixture::start("enqueue", true);
    let (status, bytes) = fixture.api_body(
        "POST",
        "/api/teams/reviewers-20261203-120000/tasks",
        Some(&json!({"subject": "write the notes", "blockedBy": ["t1"], "maxAttempts": 3})),
    );
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["subject"], "write the notes");
    assert_eq!(value["blockedBy"], json!(["t1"]));
    assert_eq!(value["maxAttempts"], json!(3));
    let enqueues = fixture.admin.enqueues.lock().expect("enqueues").clone();
    assert_eq!(enqueues.len(), 1);
    assert_eq!(enqueues[0].0, "reviewers-20261203-120000");
    assert_eq!(enqueues[0].1.blocked_by, vec!["t1".to_string()]);

    // A board this process cannot see is 404; a non-failed task is a 409.
    let (status, _) = fixture.api_body(
        "POST",
        "/api/teams/missing-20261203-120000/tasks",
        Some(&json!({"subject": "x"})),
    );
    assert_eq!(status, 404);
    let (status, _) = fixture.api_body(
        "POST",
        "/api/teams/reviewers-20261203-120000/tasks/stuck/retry",
        None,
    );
    assert_eq!(status, 409);

    let (status, bytes) = fixture.api_body(
        "POST",
        "/api/teams/reviewers-20261203-120000/tasks/t1/retry",
        None,
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["id"], "t1");
    assert_eq!(value["status"], "pending");
    assert_eq!(value["attempts"], json!(1));
    assert_eq!(
        fixture
            .admin
            .retry_tasks
            .lock()
            .expect("retry tasks")
            .clone(),
        vec![("reviewers-20261203-120000".to_string(), "t1".to_string())]
    );

    // Reopen only accepts an in_progress task; another state is a 409.
    let (status, _) = fixture.api_body(
        "POST",
        "/api/teams/missing-20261203-120000/tasks/t1/reopen",
        None,
    );
    assert_eq!(status, 404);
    let (status, _) = fixture.api_body(
        "POST",
        "/api/teams/reviewers-20261203-120000/tasks/stuck/reopen",
        None,
    );
    assert_eq!(status, 409);
    let (status, bytes) = fixture.api_body(
        "POST",
        "/api/teams/reviewers-20261203-120000/tasks/t1/reopen",
        None,
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["id"], "t1");
    assert_eq!(value["status"], "pending");
    assert_eq!(value["owner"], Value::Null);
    assert_eq!(
        fixture
            .admin
            .reopen_tasks
            .lock()
            .expect("reopen tasks")
            .clone(),
        vec![("reviewers-20261203-120000".to_string(), "t1".to_string())]
    );
}

#[test]
fn a_publish_starts_the_pr_writer_and_keeps_the_token_out_of_the_echo() {
    let fixture = Fixture::start("publish", true);
    let session = fixture.create_session();
    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/pr/publish"),
        Some(&json!({
            "repo": "owner/name",
            "base": "main",
            "token": "ghp_secret_value",
            "title": "A change",
            "draft": true
        })),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["accepted"], true);
    assert_eq!(value["session"], session);
    assert!(
        !String::from_utf8_lossy(&bytes).contains("ghp_secret_value"),
        "the token must never be echoed"
    );
    let publishes = fixture.admin.publishes.lock().expect("publishes").clone();
    assert_eq!(publishes.len(), 1);
    assert_eq!(publishes[0].0, session);
    assert_eq!(publishes[0].1.repo, "owner/name");
    assert_eq!(publishes[0].1.base, "main");
    assert_eq!(publishes[0].1.token, "ghp_secret_value");
    assert!(publishes[0].1.draft);

    let (status, _) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/pr/publish"),
        Some(&json!({"repo": "owner/name", "base": "main"})),
    );
    assert_eq!(
        status, 202,
        "an omitted token is legal: the CLI resolves the saved credential"
    );
    let publishes = fixture.admin.publishes.lock().expect("publishes").clone();
    assert_eq!(publishes.len(), 2);
    assert_eq!(publishes[1].1.token, "");
}

#[test]
fn ci_status_reads_a_reference_and_returns_checks_and_runs() {
    let fixture = Fixture::start("ci-status", true);
    let session = fixture.create_session();

    let (status, bytes) = fixture.api_body(
        "GET",
        &format!("/api/sessions/{session}/ci?repo=owner/name&ref=main"),
        None,
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["repo"], "owner/name");
    assert_eq!(value["state"], "failure");
    assert_eq!(value["checks"][0]["name"], "build");
    assert_eq!(value["runs"][0]["id"], 42);
    let statuses = fixture.admin.ci_statuses.lock().expect("statuses").clone();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].repo, "owner/name");
    assert_eq!(statuses[0].reference, "main");
    assert_eq!(statuses[0].pr, None);

    // A recorded PR report supplies repo, branch and PR number when the query
    // leaves them out; explicit query values still win.
    let report_dir = fixture
        .data_dir
        .join("reports")
        .join("sessions")
        .join(&session);
    fs::create_dir_all(&report_dir).expect("report dir");
    fs::write(
        report_dir.join("pr.json"),
        json!({
            "version": 1,
            "recordedAt": 1700000000000_i64,
            "report": {
                "title": "Add CI",
                "markdown": "# Add CI",
                "git": {"repo": "owner/from-report", "branch": "feat/ci", "head": "abc", "base": "main", "clean": true, "changedFiles": 1},
                "publish": {
                    "requested": true, "attempted": true, "pushed": false,
                    "branch": "feat/ci", "repo": "owner/from-report",
                    "pullRequest": {"number": 7, "url": "https://example.invalid/pr/7", "state": "open", "draft": true, "title": "Add CI"}
                }
            }
        })
        .to_string(),
    )
    .expect("write report");

    let (status, bytes) = fixture.api("GET", &format!("/api/sessions/{session}/ci"));
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let statuses = fixture.admin.ci_statuses.lock().expect("statuses").clone();
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses[1].repo, "owner/from-report");
    assert_eq!(statuses[1].reference, "feat/ci");
    assert_eq!(statuses[1].pr, Some(7));

    let (status, _) = fixture.api(
        "GET",
        &format!("/api/sessions/{session}/ci?repo=other/repo&ref=release"),
    );
    assert_eq!(status, 200);
    let statuses = fixture.admin.ci_statuses.lock().expect("statuses").clone();
    assert_eq!(statuses[2].repo, "other/repo");
    assert_eq!(statuses[2].reference, "release");
    assert_eq!(statuses[2].pr, Some(7), "a report PR number still applies");
}

#[test]
fn ci_status_needs_repo_or_ref_and_a_wired_admin() {
    let fixture = Fixture::start("ci-validation", true);
    let session = fixture.create_session();
    let (status, _) = fixture.api("GET", &format!("/api/sessions/{session}/ci"));
    assert_eq!(status, 422);
    let (status, _) = fixture.api(
        "GET",
        &format!("/api/sessions/{session}/ci?repo=owner/name&pr=0"),
    );
    assert_eq!(status, 422);
    let (status, _) = fixture.api(
        "GET",
        &format!("/api/sessions/{session}/ci?repo=owner/name"),
    );
    assert_eq!(status, 422);

    let unwired = Fixture::start("ci-unwired", false);
    let session = unwired.create_session();
    let (status, bytes) = unwired.api(
        "GET",
        &format!("/api/sessions/{session}/ci?repo=owner/name&ref=main"),
    );
    assert_eq!(status, 501, "{}", String::from_utf8_lossy(&bytes));
}

#[test]
fn ci_rerun_requires_explicit_confirmation_before_contacting_admin() {
    let fixture = Fixture::start("ci-rerun", true);
    let session = fixture.create_session();

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/rerun"),
        Some(&json!({"repo": "owner/name", "runId": 42})),
    );
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    assert!(fixture.admin.ci_reruns.lock().expect("reruns").is_empty());

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/rerun"),
        Some(&json!({"repo": "owner/name", "runId": 42, "failedOnly": true, "confirm": true})),
    );
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["accepted"], true);
    assert_eq!(value["runId"], 42);
    assert_eq!(value["failedOnly"], true);
    let reruns = fixture.admin.ci_reruns.lock().expect("reruns").clone();
    assert_eq!(reruns.len(), 1);
    assert_eq!(reruns[0].repo, "owner/name");
    assert_eq!(reruns[0].run_id, 42);
    assert!(reruns[0].failed_only);

    let (status, _) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/rerun"),
        Some(&json!({"repo": "owner/name", "runId": 0, "confirm": true})),
    );
    assert_eq!(status, 422);

    let unwired = Fixture::start("ci-rerun-unwired", false);
    let session = unwired.create_session();
    let (status, _) = unwired.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/rerun"),
        Some(&json!({"repo": "owner/name", "runId": 42, "confirm": true})),
    );
    assert_eq!(status, 501);
}

#[test]
fn ci_review_comment_and_merge_require_confirmation_before_contacting_admin() {
    let fixture = Fixture::start("ci-pr-writes", true);
    let session = fixture.create_session();

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/review"),
        Some(&json!({"repo": "owner/name", "pr": 12, "event": "approve"})),
    );
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    assert!(fixture.admin.ci_reviews.lock().expect("reviews").is_empty());

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/review"),
        Some(&json!({
            "repo": "owner/name", "pr": 12, "event": "approve",
            "body": "looks good", "confirm": true
        })),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("review json");
    assert_eq!(value["action"], "review");
    assert_eq!(value["state"], "APPROVED");
    assert_eq!(
        value["url"],
        "https://example.invalid/pr/12#pullrequestreview-1"
    );
    let reviews = fixture.admin.ci_reviews.lock().expect("reviews").clone();
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].pr, 12);
    assert_eq!(reviews[0].event, "approve");
    assert_eq!(reviews[0].body, "looks good");

    let (status, _) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/review"),
        Some(&json!({"repo": "owner/name", "pr": 0, "event": "approve", "confirm": true})),
    );
    assert_eq!(status, 422);
    let (status, _) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/review"),
        Some(&json!({"repo": "owner/name", "pr": 12, "confirm": true})),
    );
    assert_eq!(status, 422);

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/comment"),
        Some(&json!({"repo": "owner/name", "pr": 12, "body": "hi"})),
    );
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    assert!(fixture
        .admin
        .ci_comments
        .lock()
        .expect("comments")
        .is_empty());

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/comment"),
        Some(&json!({"repo": "owner/name", "pr": 12, "body": "hi", "confirm": true})),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("comment json");
    assert_eq!(value["action"], "comment");
    assert_eq!(value["state"], "created");
    let comments = fixture.admin.ci_comments.lock().expect("comments").clone();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].body, "hi");

    let (status, _) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/comment"),
        Some(&json!({"repo": "owner/name", "pr": 12, "body": " ", "confirm": true})),
    );
    assert_eq!(status, 422);

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/merge"),
        Some(&json!({"repo": "owner/name", "pr": 12, "method": "squash"})),
    );
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));
    assert!(fixture.admin.ci_merges.lock().expect("merges").is_empty());

    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/merge"),
        Some(&json!({"repo": "owner/name", "pr": 12, "method": "squash", "confirm": true})),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("merge json");
    assert_eq!(value["action"], "merge");
    assert_eq!(value["state"], "merged");
    assert_eq!(value["sha"], "abc123");
    let merges = fixture.admin.ci_merges.lock().expect("merges").clone();
    assert_eq!(merges.len(), 1);
    assert_eq!(merges[0].pr, 12);
    assert_eq!(merges[0].method, "squash");

    let unwired = Fixture::start("ci-pr-writes-unwired", false);
    let session = unwired.create_session();
    let (status, _) = unwired.api_body(
        "POST",
        &format!("/api/sessions/{session}/ci/merge"),
        Some(&json!({"repo": "owner/name", "pr": 12, "confirm": true})),
    );
    assert_eq!(status, 501);
}

#[test]
fn the_credential_routes_never_echo_the_token() {
    let fixture = Fixture::start("credential", true);
    let token = "ghp_123456789012345678901234567890123456";

    let (status, bytes) = fixture.api_body("GET", "/api/github/credential", None);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let before: Value = serde_json::from_slice(&bytes).expect("status");
    assert_eq!(before["saved"], false);
    assert_eq!(before["available"], true);

    let (status, bytes) = fixture.api_body(
        "POST",
        "/api/github/credential",
        Some(&json!({ "token": token })),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    assert!(!String::from_utf8_lossy(&bytes).contains(token));
    let saved: Value = serde_json::from_slice(&bytes).expect("saved status");
    assert_eq!(saved["saved"], true);

    let (status, bytes) = fixture.api_body("GET", "/api/github/credential", None);
    assert_eq!(status, 200);
    assert!(!String::from_utf8_lossy(&bytes).contains(token));

    let (status, bytes) = fixture.api_body("DELETE", "/api/github/credential", None);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let removed: Value = serde_json::from_slice(&bytes).expect("removed status");
    assert_eq!(removed["saved"], false);

    let writes = fixture
        .admin
        .credential_writes
        .lock()
        .expect("credential writes")
        .clone();
    assert_eq!(writes, vec![token.to_string()]);
}

#[test]
fn a_credential_route_without_a_cli_is_501() {
    let fixture = Fixture::start("credential-no-cli", false);
    let (status, _) = fixture.api_body("GET", "/api/github/credential", None);
    assert_eq!(status, 501);
}

#[test]
fn a_bad_team_slug_is_refused_before_the_process_runner() {
    let fixture = Fixture::start("slug", true);
    for body in [
        json!({"team": "../escape"}),
        json!({"team": ""}),
        json!({"team": "Reviewers"}),
        json!({"team": "reviewers", "maxParallel": 0}),
    ] {
        let (status, bytes) = fixture.api_body("POST", "/api/teams", Some(&body));
        assert_eq!(status, 422, "{body}: {}", String::from_utf8_lossy(&bytes));
    }
    assert!(fixture
        .admin
        .dispatches
        .lock()
        .expect("dispatches")
        .is_empty());
}

#[test]
fn every_control_post_checks_origin_before_it_starts_anything() {
    let fixture = Fixture::start("origin", true);
    let parent = fixture.create_session();
    fixture.catalog(&parent, "agent-child", Mode::Continuable);

    let prompt = format!("/api/sessions/{parent}/subagents/agent-child/prompt");
    let interrupt = format!("/api/sessions/{parent}/subagents/agent-child/interrupt");
    let compact = format!("/api/sessions/{parent}/compact");
    for (path, body) in [
        (prompt.as_str(), Some(json!({"text": "hello"}))),
        (interrupt.as_str(), None),
        ("/api/teams", Some(json!({"team": "reviewers"}))),
        (
            "/api/teams/reviewers-20261203-120000/retry",
            Some(json!({"team": "reviewers"})),
        ),
        ("/api/teams/reviewers-20261203-120000/stop", None),
        (
            "/api/teams/reviewers-20261203-120000/tasks",
            Some(json!({"subject": "x"})),
        ),
        ("/api/teams/reviewers-20261203-120000/tasks/t1/retry", None),
        ("/api/teams/reviewers-20261203-120000/tasks/t1/reopen", None),
        ("/api/skills/gate-skill/enable", None),
        ("/api/skills/gate-skill/disable", None),
        (
            "/api/skills/gate-skill/open",
            Some(json!({"target": "file"})),
        ),
        (
            "/api/skills",
            Some(json!({"name": "gate-skill", "description": "blocked"})),
        ),
        ("/api/mcp/gate-mcp/enable", None),
        ("/api/mcp/gate-mcp/disable", None),
        ("/api/mcp/gate-mcp/remove", None),
        ("/api/mcp/gate-mcp/probe", None),
        ("/api/mcp/gate-mcp/oauth/login", None),
        ("/api/mcp/gate-mcp/oauth/logout", None),
        (compact.as_str(), None),
    ] {
        let (status, bytes) = fixture.api_without_origin("POST", path, body.as_ref());
        assert_eq!(status, 403, "{path}: {}", String::from_utf8_lossy(&bytes));
    }

    let delete_path = "/api/skills/gate-skill";
    let (status, bytes) = fixture.api_without_origin("DELETE", delete_path, None);
    assert_eq!(
        status,
        403,
        "{delete_path}: {}",
        String::from_utf8_lossy(&bytes)
    );

    for (path, body) in [
        ("/api/skills", Some(json!({"roots": []}))),
        (
            "/api/skills/gate-skill",
            Some(json!({"description": "blocked"})),
        ),
        (
            "/api/mcp/gate-mcp",
            Some(json!({"newName": "blocked", "command": ["npx"]})),
        ),
    ] {
        let (status, bytes) = fixture.api_without_origin("PUT", path, body.as_ref());
        assert_eq!(status, 403, "{path}: {}", String::from_utf8_lossy(&bytes));
    }

    assert!(fixture.admin.prompts.lock().expect("prompts").is_empty());
    assert!(fixture
        .admin
        .dispatches
        .lock()
        .expect("dispatches")
        .is_empty());
    assert!(fixture.admin.stops.lock().expect("stops").is_empty());
    assert!(fixture
        .admin
        .skill_toggles
        .lock()
        .expect("skill toggles")
        .is_empty());
    assert!(fixture
        .admin
        .mcp_toggles
        .lock()
        .expect("mcp toggles")
        .is_empty());
    assert!(fixture
        .admin
        .mcp_removes
        .lock()
        .expect("mcp removes")
        .is_empty());
    assert!(fixture
        .admin
        .skill_creates
        .lock()
        .expect("skill creates")
        .is_empty());
    assert!(fixture
        .admin
        .skill_deletes
        .lock()
        .expect("skill deletes")
        .is_empty());
    assert!(fixture
        .admin
        .skill_opens
        .lock()
        .expect("skill opens")
        .is_empty());
    assert!(fixture
        .admin
        .mcp_probes
        .lock()
        .expect("mcp probes")
        .is_empty());
    assert!(fixture
        .admin
        .mcp_oauth_logins
        .lock()
        .expect("mcp oauth logins")
        .is_empty());
    assert!(fixture
        .admin
        .mcp_oauth_logouts
        .lock()
        .expect("mcp oauth logouts")
        .is_empty());
    assert!(!fixture
        .data_dir
        .join("sessions")
        .join("agent-child.cancel")
        .exists());
}

#[test]
fn the_roster_is_read_through_the_cli_seam() {
    let fixture = Fixture::start("roster", true);
    let (status, bytes) = fixture.api("GET", "/api/teams/roster");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["teams"][0]["slug"], "reviewers");
    assert_eq!(value["teams"][0]["members"][0], "reviewer");
    assert_eq!(*fixture.admin.rosters.lock().expect("rosters"), 1);

    let unwired = Fixture::start("roster-unwired", false);
    let (status, bytes) = unwired.api("GET", "/api/teams/roster");
    assert_eq!(status, 501, "{}", String::from_utf8_lossy(&bytes));
}

#[test]
fn a_team_log_is_bounded_and_a_missing_one_is_404() {
    let fixture = Fixture::start("team-log", true);
    let dir = fixture.data_dir.join("reports").join("teams");
    fs::create_dir_all(&dir).expect("report dir");
    fs::write(
        dir.join("reviewers-20261203-120000.log"),
        "worker one\nworker two\n",
    )
    .expect("log");

    let (status, bytes) = fixture.api("GET", "/api/teams/reviewers-20261203-120000/log");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(value["board"], "reviewers-20261203-120000");
    assert_eq!(value["log"], "worker one\nworker two\n");
    assert_eq!(value["truncated"], false);

    let (status, _) = fixture.api("GET", "/api/teams/missing-20261203-120000/log");
    assert_eq!(status, 404);
    let (status, _) = fixture.api("GET", "/api/teams/../escape/log");
    assert_eq!(status, 404);
}

#[test]
fn skills_are_listed_and_a_disable_is_a_rename_not_a_delete() {
    let fixture = Fixture::start("skills", true);
    let (status, body) = fixture.api("GET", "/api/skills");
    assert_eq!(status, 200);
    let report: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(report["roots"][0], "C:/skills");
    assert_eq!(report["skills"][0]["name"], "review");
    assert_eq!(report["skills"][1]["enabled"], false);

    let (status, body) = fixture.api("POST", "/api/skills/review/disable");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        fixture.admin.skill_toggles.lock().expect("toggles")[0],
        ("review".into(), false)
    );

    let (status, _) = fixture.api_body("POST", "/api/skills/install", Some(&json!({})));
    assert_eq!(
        status, 422,
        "an install without a source is refused before the CLI"
    );
    let (status, _) = fixture.api("POST", "/api/skills/review/enabled");
    assert_eq!(status, 405, "an unknown verb under a skill is not a route");

    let (status, body) = fixture.api("GET", "/api/skills/review");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let detail: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(detail["body"], "# Review\n\nRead the diff.");
    assert_eq!(detail["enabled"], true);

    let (status, body) = fixture.api_body(
        "PUT",
        "/api/skills/review",
        Some(&json!({"description": "rewritten by the panel"})),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let updates = fixture.admin.skill_updates.lock().expect("skill updates");
    assert_eq!(updates[0].0, "review");
    assert_eq!(updates[0].1.description, "rewritten by the panel");
    drop(updates);

    let (status, body) = fixture.api_body(
        "PUT",
        "/api/skills/review",
        Some(&json!({
            "description": "renamed and rewritten",
            "body": "# New body",
            "newName": "audit"
        })),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let payload: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(payload["name"], "audit", "the replacement name is returned");
    let updates = fixture.admin.skill_updates.lock().expect("skill updates");
    assert_eq!(updates[1].1.new_name, "audit");
    assert_eq!(updates[1].1.body.as_deref(), Some("# New body"));
    drop(updates);

    let (status, body) = fixture.api_body(
        "PUT",
        "/api/skills",
        Some(&json!({"roots": ["C:/skills", "D:/shared-skills"]})),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let roots: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(roots["roots"][1], "D:/shared-skills");

    let (status, _) = fixture.api_body(
        "PUT",
        "/api/skills/review",
        Some(&json!({"description": "  "})),
    );
    assert_eq!(
        status, 422,
        "an empty description is refused before the CLI"
    );
    let (status, _) = fixture.api("PUT", "/api/skills/review");
    assert_eq!(status, 422, "a PUT without a JSON body is refused");
}

#[test]
fn skill_create_delete_open_and_mcp_probe_oauth_reach_the_admin() {
    let fixture = Fixture::start("new-capability-routes", true);

    let (status, body) = fixture.api_body(
        "POST",
        "/api/skills",
        Some(&json!({
            "name": "review-notes",
            "description": "Review changes",
            "body": "# Notes",
            "root": "C:/skills"
        })),
    );
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&body));
    let replies = fixture.admin.skill_creates.lock().expect("skill creates");
    assert_eq!(replies[0].name, "review-notes");
    assert_eq!(replies[0].root, "C:/skills");
    assert_eq!(replies[0].body, "# Notes");

    let (status, body) = fixture.api("DELETE", "/api/skills/review");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        fixture.admin.skill_deletes.lock().expect("skill deletes")[0],
        "review"
    );

    let (status, body) = fixture.api_body(
        "POST",
        "/api/skills/review/open",
        Some(&json!({"target": "folder"})),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let opened: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(opened["target"], "folder");
    assert_eq!(opened["opened"], true);
    assert_eq!(
        fixture.admin.skill_opens.lock().expect("skill opens")[0],
        ("review".into(), "folder".into())
    );

    let (status, _) = fixture.api_body(
        "POST",
        "/api/skills/review/open",
        Some(&json!({"target": "desktop"})),
    );
    assert_eq!(status, 422, "a target other than file or folder is refused");

    let (status, body) = fixture.api("POST", "/api/mcp/filesystem/probe");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let probe: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(probe["status"], "connected");
    assert_eq!(probe["tools"][0]["name"], "read_file");
    assert_eq!(
        fixture.admin.mcp_probes.lock().expect("mcp probes")[0],
        "filesystem"
    );

    let (status, body) = fixture.api("GET", "/api/mcp/filesystem/oauth");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let oauth: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(oauth["configured"], true);
    assert_eq!(oauth["authorized"], false);

    let (status, _) = fixture.api("POST", "/api/mcp/filesystem/oauth/login");
    assert_eq!(status, 202);
    assert_eq!(
        fixture.admin.mcp_oauth_logins.lock().expect("logins")[0],
        "filesystem"
    );
    let (status, body) = fixture.api("GET", "/api/mcp/filesystem/oauth");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let oauth: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(oauth["authorized"], true, "login reaches the fake status");

    let (status, body) = fixture.api("POST", "/api/mcp/filesystem/oauth/logout");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let oauth: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(oauth["authorized"], false);
    assert_eq!(
        fixture.admin.mcp_oauth_logouts.lock().expect("logouts")[0],
        "filesystem"
    );
}

#[test]
fn mcp_entries_can_be_added_switched_and_removed_through_the_cli_seam() {
    let fixture = Fixture::start("mcp", true);
    let (status, body) = fixture.api("GET", "/api/mcp");
    assert_eq!(status, 200);
    let report: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(report["servers"][0]["name"], "filesystem");
    assert_eq!(report["servers"][0]["complete"], true);
    assert_eq!(report["servers"][0]["allowedTools"][0], "read_file");
    assert_eq!(report["servers"][0]["deniedTools"][0], "write_file");

    let (status, body) = fixture.api("GET", "/api/mcp/log?limit=1");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let log: Value = serde_json::from_slice(&body).expect("log json");
    assert_eq!(log["entries"][0]["server"], "filesystem");
    assert_eq!(log["entries"][0]["hiddenTools"], 1);

    let (status, body) = fixture.api_body(
        "POST",
        "/api/mcp/install",
        Some(&json!({"name": "fetch", "command": ["npx", "-y", "fetch"]})),
    );
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&body));
    let installs = fixture.admin.mcp_installs.lock().expect("installs");
    assert_eq!(installs[0].name, "fetch");
    assert_eq!(installs[0].command, vec!["npx", "-y", "fetch"]);

    let (status, _) = fixture.api("POST", "/api/mcp/filesystem/disable");
    assert_eq!(status, 200);
    assert_eq!(
        fixture.admin.mcp_toggles.lock().expect("toggles")[0],
        ("filesystem".into(), false)
    );

    let (status, _) = fixture.api("POST", "/api/mcp/filesystem/remove");
    assert_eq!(status, 200);
    assert_eq!(
        fixture.admin.mcp_removes.lock().expect("removes")[0],
        "filesystem"
    );

    let (status, body) = fixture.api_body(
        "PUT",
        "/api/mcp/filesystem",
        Some(&json!({
            "name": "ignored",
            "newName": "filesystem-next",
            "transport": "stdio",
            "command": ["npx", "-y", "server"],
            "env": ["K=V"],
            "headers": {"X-Key": "v"},
            "timeoutMs": 30000,
            "allowedTools": ["read_file"],
            "deniedTools": ["delete_file"]
        })),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let reply: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(reply["name"], "filesystem-next");
    let updates = fixture.admin.mcp_updates.lock().expect("mcp updates");
    assert_eq!(updates[0].name, "filesystem", "the path is the identity");
    assert_eq!(updates[0].new_name, "filesystem-next");
    assert_eq!(updates[0].env, vec!["K=V"]);
    assert_eq!(updates[0].timeout_ms, 30000);
    assert_eq!(updates[0].allowed_tools, vec!["read_file"]);
    assert_eq!(updates[0].denied_tools, vec!["delete_file"]);
    drop(updates);

    let (status, _) = fixture.api_body(
        "PUT",
        "/api/mcp/filesystem",
        Some(&json!({"name": "filesystem", "command": [], "url": ""})),
    );
    assert_eq!(status, 422, "an entry needs a command or a url");
}

#[test]
fn market_rollback_reaches_the_admin_and_keeps_refusals_typed() {
    let fixture = Fixture::start("market-rollback", true);

    let (status, body) = fixture.api_body(
        "POST",
        "/api/market/rollback",
        Some(&json!({"name": "hello"})),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let reply: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(reply["name"], "hello");
    assert_eq!(reply["version"], "1.0.0");
    assert_eq!(
        reply["message"],
        "hello 1.0.0 restored (rolled back from 2.0.0)"
    );
    assert_eq!(
        fixture.admin.market_rollbacks.lock().expect("rollbacks")[0],
        "hello"
    );
    assert_eq!(
        fixture
            .admin
            .market_rollback_snapshots
            .lock()
            .expect("snapshots")[0],
        None,
        "a body without snapshotId restores the newest snapshot"
    );

    let (status, body) = fixture.api_body(
        "POST",
        "/api/market/rollback",
        Some(&json!({"name": "hello", "snapshotId": "0001"})),
    );
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        fixture
            .admin
            .market_rollback_snapshots
            .lock()
            .expect("snapshots")[1],
        Some("0001".to_string()),
        "an explicit snapshotId is forwarded to the CLI"
    );

    // No snapshot is a 404, not a 500: the bundle exists, the rollback target
    // does not.
    let (status, body) = fixture.api_body(
        "POST",
        "/api/market/rollback",
        Some(&json!({"name": "missing"})),
    );
    assert_eq!(status, 404, "{}", String::from_utf8_lossy(&body));

    // An empty name is refused before the CLI is spawned.
    let before = fixture
        .admin
        .market_rollbacks
        .lock()
        .expect("rollbacks")
        .len();
    let (status, _) = fixture.api_body("POST", "/api/market/rollback", Some(&json!({"name": " "})));
    assert_eq!(status, 422);
    let (status, _) = fixture.api_body("POST", "/api/market/rollback", None);
    assert_eq!(status, 422, "a rollback without a JSON body is refused");
    assert_eq!(
        fixture
            .admin
            .market_rollbacks
            .lock()
            .expect("rollbacks")
            .len(),
        before,
        "refused bodies never reach the admin"
    );

    let (status, _) = fixture.api("GET", "/api/market/rollback");
    assert_eq!(status, 405, "rollback is POST only");
}

#[test]
fn a_server_without_a_cli_answers_501_instead_of_pretending() {
    let fixture = Fixture::start("unwired", false);
    let parent = fixture.create_session();
    fixture.catalog(&parent, "agent-child", Mode::Continuable);
    let (status, bytes) = fixture.api_body(
        "POST",
        &format!("/api/sessions/{parent}/subagents/agent-child/prompt"),
        Some(&json!({"text": "hello"})),
    );
    assert_eq!(status, 501, "{}", String::from_utf8_lossy(&bytes));
    let (status, _) = fixture.api_body("POST", "/api/teams", Some(&json!({"team": "reviewers"})));
    assert_eq!(status, 501);
    let (status, _) = fixture.api("GET", "/api/teams/roster");
    assert_eq!(status, 501);
    // Interrupt is a marker file, not a process: it still works.
    let (status, _) = fixture.api(
        "POST",
        &format!("/api/sessions/{parent}/subagents/agent-child/interrupt"),
    );
    assert_eq!(status, 200);
}
