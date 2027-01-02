//! The built-in tools and their small helpers.
//!
//! The common tools are registered in every local turn; `session_trace` joins them when
//! the turn has a log, `goal_end` when a goal loop is open, `browser_check` and
//! `browser_session` when Node 22 and a Chromium browser are available, `lsp`
//! when the operator named a language server, and `pty` only in full-access;
//! the rest depend on what the turn can actually do — network access, a data
//! directory, a process runner. A missing capability is a missing tool rather
//! than a tool that fails at call time, so the tool list is a truthful answer
//! to "what can this turn do".

#[path = "session/ask.rs"]
pub mod ask;
#[path = "session/danger.rs"]
pub mod danger;
#[path = "session/final_answer.rs"]
pub mod final_answer;
#[path = "session/goal.rs"]
pub mod goal;
#[path = "session/progress.rs"]
pub mod progress;
#[path = "session/session.rs"]
pub mod session;
#[path = "session/find.rs"]
pub mod session_find;
#[path = "session/summary.rs"]
pub mod session_summary;
#[path = "session/todo.rs"]
pub mod todo;

#[path = "files/file_schema.rs"]
pub(crate) mod file_schema;
#[path = "files/fs.rs"]
pub mod fs;
#[path = "files/fs_args.rs"]
pub(crate) mod fs_args;
#[path = "files/lines.rs"]
pub mod lines;
#[path = "files/lsp.rs"]
pub mod lsp;
#[path = "files/patch.rs"]
pub mod patch;
#[path = "files/repo_map.rs"]
pub mod repo_map;

#[path = "workspace/checkpoint.rs"]
pub mod checkpoint;
#[path = "workspace/environment.rs"]
pub mod environment;
#[path = "workspace/present.rs"]
pub mod present;
#[path = "workspace/remote_fs.rs"]
pub mod remote_fs;
#[path = "workspace/verify.rs"]
pub mod verify;
#[path = "workspace/worktree.rs"]
pub mod worktree;

#[path = "runtime/computer.rs"]
pub mod computer;
#[path = "runtime/computer_policy.rs"]
pub mod computer_policy;
#[path = "runtime/job.rs"]
pub mod job;
#[path = "runtime/pty.rs"]
pub mod pty;
#[path = "runtime/shell.rs"]
pub mod shell;

#[path = "media/asr.rs"]
pub mod asr;
#[path = "media/image.rs"]
pub mod image;
#[path = "media/image_gen.rs"]
pub mod image_gen;
#[path = "media/media.rs"]
pub mod media;
#[path = "media/pdf.rs"]
pub mod pdf;
#[path = "media/video.rs"]
pub mod video;

#[path = "data/mod.rs"]
pub mod data;

#[path = "charts/mod.rs"]
pub mod charts;

#[path = "comms/email.rs"]
pub mod email;

#[path = "office/mod.rs"]
pub mod office;

#[path = "web/browser.rs"]
pub mod browser;
#[path = "web/browser_session.rs"]
pub mod browser_session;
#[path = "web/render_page.rs"]
mod render_page;
#[path = "web/research.rs"]
pub mod research;
#[path = "web/research_judge.rs"]
pub mod research_judge;
#[path = "web/research_planner.rs"]
pub mod research_planner;
#[path = "web/web.rs"]
pub mod web;
#[path = "web/web_auth.rs"]
pub mod web_auth;

use std::path::PathBuf;
use std::sync::Arc;

use h_agent_exec::{Runner, Sandbox};

use crate::asker::Asker;
use crate::receipt::{IdempotentTool, Receipts};
use crate::remote::RemoteShell;
use crate::truncate::Limits;
use crate::world::{ExecutionSurface, ExecutionWorld};
use crate::Tool;

pub use ask::{AskUserTool, ASK_CODE_UNANSWERED};
pub use asr::{TranscribeTool, CODE_ASR_FAILED, CODE_ASR_UNAVAILABLE};
pub use browser::{
    BrowserCheck, RemoteBrowserCheck, CODE_BAD_URL, CODE_BROWSER_MISSING, CODE_CHECK_FAILED,
    CODE_RUNTIME_MISSING,
};
pub use browser_session::{
    BrowserSessionTool, SESSION_CODE_EXISTS, SESSION_CODE_FAILED, SESSION_CODE_MISSING,
    SESSION_CODE_RUNTIME,
};
pub use charts::{ChartTool, CODE_CHART_EXISTS};
pub use checkpoint::{
    CheckpointTool, CHECKPOINT_BAD_ID, CHECKPOINT_BAD_MANIFEST, CHECKPOINT_CORRUPT,
    CHECKPOINT_DUPLICATE, CHECKPOINT_FAILED, CHECKPOINT_NOT_FOUND, CHECKPOINT_OUTSIDE,
    CHECKPOINT_PARTIAL, CHECKPOINT_TOO_LARGE,
};
pub use computer::{
    ComputerTool, COMPUTER_CODE_DENIED, COMPUTER_CODE_FAILED, COMPUTER_CODE_UNAVAILABLE,
};
pub use danger::{dangerous, Dangerous};
pub use data::{
    DataInspectTool, DataQueryTool, CODE_DATA_MALFORMED, CODE_DATA_UNSUPPORTED,
    DEFAULT_SAMPLE_ROWS, MAX_DATA_BYTES, MAX_SAMPLE_ROWS,
};
pub use email::{EmailConfig, EmailSecurity, EmailTool, CODE_EMAIL_FAILED, CODE_EMAIL_UNAVAILABLE};
pub use environment::{
    EnvironmentLoad, EnvironmentManifest, EnvironmentTool, RemoteEnvironmentTool,
    CODE_BAD_ENVIRONMENT, CODE_UNSUPPORTED_ENVIRONMENT, ENVIRONMENT_PATH,
};
pub use final_answer::FinalAnswerTool;
pub use fs::{FsEdit, FsGlob, FsGrep, FsRead, FsWrite, CODE_AMBIGUOUS, CODE_BINARY};
pub use goal::{GoalEndTool, GOAL_META_KEY};
pub use image::{
    ReadImageTool, ALLOWED_MEDIA_TYPES, CODE_OCR_FAILED, CODE_OCR_UNAVAILABLE, MAX_IMAGE_BYTES,
};
pub use image_gen::{ImageGenTool, CODE_IMAGE_EXISTS, CODE_IMAGE_FAILED, CODE_IMAGE_UNAVAILABLE};
pub use job::{
    job_daemon_status, prune_jobs, serve_daemon as serve_job_daemon,
    stop_daemon as stop_job_daemon, JobDaemonPolicy, JobDaemonStatus, JobTool, PruneReport,
};
pub use lsp::{
    LspTool, LSP_CODE_BAD_POSITION, LSP_CODE_FAILED, LSP_CODE_NO_SERVER, LSP_CODE_UNSUPPORTED,
};
pub use media::{
    ReadMediaTool, RemoteReadMediaTool, CODE_MEDIA_ASR, CODE_MEDIA_DECODER, CODE_MEDIA_MALFORMED,
    CODE_MEDIA_UNSUPPORTED, MAX_ATTACH_BYTES, MAX_MEDIA_BYTES,
};
pub use office::{
    OfficeEditTool, OfficeMergeTool, OfficeReadTool, OfficeSplitTool, OfficeWriteTool,
    EDIT_NAME as OFFICE_EDIT_NAME, MERGE_NAME as OFFICE_MERGE_NAME, READ_NAME as OFFICE_READ_NAME,
    SPLIT_NAME as OFFICE_SPLIT_NAME, WRITE_NAME as OFFICE_WRITE_NAME,
};
pub use patch::FsApplyPatch;
pub use pdf::{
    ReadPdfTool, CODE_PDF_ENCRYPTED, CODE_PDF_MALFORMED, CODE_PDF_PAGE_RANGE, DEFAULT_PDF_CHARS,
    MAX_PDF_BYTES, MAX_PDF_CHARS,
};
pub use present::{PresentTool, RemotePresentTool};
pub use progress::ProgressTool;
pub use pty::PtyTool;
pub use remote_fs::{
    RemoteEntry, RemoteFs, RemoteFsEdit, RemoteFsError, RemoteFsGlob, RemoteFsGrep, RemoteFsRead,
    RemoteFsReadImage, RemoteFsWrite, RemoteGit, RemoteKind, RemoteSearch, RemoteSearchHit,
    RemoteStat,
};
pub use repo_map::RepoMapTool;
pub use research::ResearchTool;
pub use research_judge::{
    CandidateInfo, CandidateRankContext, LlmResearchJudge, PageQualityContext, PageQualityItem,
    ResearchJudge,
};
pub use research_planner::{
    LlmResearchPlanner, ResearchPlanContext, ResearchPlanSource, ResearchPlanner,
};
pub use session::SessionTrace;
pub use session_find::SessionFind;
pub use session_summary::SessionSummary;
pub use shell::{
    shell_invocation, ShellTool, SHELL_CODE_BLOCKED, SHELL_CODE_EMPTY_COMMAND,
    SHELL_CODE_EXEC_FAILED, SHELL_CODE_SANDBOX, SHELL_CODE_SANDBOX_DENIED,
    SHELL_CODE_SANDBOX_FAILED,
};
pub use todo::TodoWriteTool;
pub use verify::{VerifyTool, VERIFY_FAILED, VERIFY_INCOMPLETE, VERIFY_UNAVAILABLE};
pub use video::VideoUnderstandTool;
pub use web::{
    SearchConfig, SearchKind, SearchSource, WebFetchTool, WebSearchTool, CODE_RENDER_FAILED,
    WEB_CODE_BAD_CONTENT,
};
pub use worktree::{RemoteWorktreeTool, WorktreeTool};

/// Everything the builtin set needs that is not a limit.
///
/// Optional fields are capabilities: `None` means the corresponding tool is not
/// registered at all, which is how "no network configured" stays visible in the
/// tool list instead of becoming a runtime failure the model has to discover.
#[derive(Default)]
pub struct Options {
    pub limits: Limits,
    /// Network client. Without it, `web_fetch`, `web_search` and `research`
    /// are absent.
    pub net: Option<Arc<h_agent_net::Client>>,
    /// Search endpoint and key. Both must be present for `web_search` and
    /// `research` (which orchestrates search and fetch).
    pub search: Option<SearchConfig>,
    /// Optional model-backed planner for `research`'s second round. When absent
    /// the deterministic term heuristic plans follow-up queries.
    pub research_planner: Option<Arc<dyn ResearchPlanner>>,
    /// Optional model-backed semantic judge for `research` hit ordering and
    /// page quality. When absent deterministic heuristics are used.
    pub research_judge: Option<Arc<dyn ResearchJudge>>,
    /// Where `present` writes its manifest.
    pub data_dir: PathBuf,
    /// Process runner and sandbox for tools that shell out (`shell`, `worktree`).
    pub runner: Option<Arc<dyn Runner + Send + Sync>>,
    pub sandbox: Option<Arc<dyn Sandbox>>,
    /// When set, `shell` sends commands to this SSH host instead of starting
    /// them locally. File tools are unaffected: they still use the local
    /// workspace.
    pub remote: Option<RemoteShell>,
    /// When set, `fs_read`, `fs_write`, `fs_edit`, `fs_glob`, `fs_grep`,
    /// `read_image`, `environment`, `present` and `worktree` operate on this
    /// SSH host's workspace. `present` records a remote path in the local
    /// manifest the interface watches; `worktree` runs remote git and leaves the
    /// checkout for `shell` because `fs_*` cannot re-root. The local variants are
    /// not registered in that mode. `browser_check` is also remote when
    /// [`Options::remote_browser`] says the host has Node 22 and a browser;
    /// otherwise it is absent rather than silently local. `shell` remains the
    /// remote escape hatch.
    pub remote_fs: Option<RemoteShell>,
    /// When set, `browser_check` runs on this SSH host instead of this machine.
    /// Only meaningful together with `remote_fs`; the CLI probes the host before
    /// setting it, so a host without Node 22 and a browser simply has no tool.
    pub remote_browser: bool,
    /// Whether this turn belongs to an open goal. `goal_end` exists only then:
    /// a tool whose only effect is to be read by the loop that opened the round
    /// has nothing to say in a turn nobody is looping over, and offering it
    /// would let the model believe a sentence it wrote stopped something.
    pub goal: bool,
    /// Evaluation-only `final_answer`. The tool exists so `h-agent eval` can
    /// read an exact value from `meta.finalAnswer`; a normal chat has no
    /// evaluator and already ends with assistant text. Registering it in every
    /// turn let a model call it and leave the CLI with an empty final message.
    pub final_answer: bool,
    /// The append-only log this turn appends to. When set, `session_trace` can
    /// read earlier events; when absent the tool is not registered, because a
    /// trace tool without a log has no address it can trust.
    pub session_log: Option<PathBuf>,
    /// Headless browser verification is available: the command found Node 22
    /// and a Chromium browser. Detection lives in [`BrowserCheck::available`]
    /// so the tool list says the truth instead of advertising a tool that can
    /// only fail.
    pub browser: bool,
    /// Operator-registered language servers. Empty (or absent) means no `lsp`
    /// tool: a language server is a trusted local binary the operator named,
    /// never something discovered from PATH on the model's behalf.
    pub lsp: Option<crate::lsp::LspOptions>,
    /// Whether a real terminal session may be started. The CLI sets this only
    /// in `full-access`: the Windows enforcer cannot install an AppContainer
    /// onto a ConPTY `CreateProcessW`, so a confined terminal would be a lie.
    pub pty: bool,
    /// Whether the real desktop may be observed and driven. The CLI sets this
    /// only in `full-access` on Windows: pointer and keyboard input cannot be
    /// confined by the process sandbox.
    pub computer: bool,
    /// Whether a local ASR command is configured (`H_AGENT_ASR_CMD`). When set,
    /// `transcribe` registers; an unset command means the tool is absent rather
    /// than a call that always fails.
    pub asr: bool,
    /// Whether a local image generation/editing command is configured
    /// (`H_AGENT_IMAGE_CMD`). When set, `image_gen` registers; an unset command
    /// means the tool is absent rather than a call that always fails.
    pub image_gen: bool,
    /// Operator-configured IMAP/SMTP account (`H_AGENT_EMAIL_*`). When absent the
    /// `email` tool is not registered; credentials live only in this config and
    /// are never accepted as tool arguments.
    pub email: Option<EmailConfig>,
    /// Somewhere a human can be reached. Without it ask_user is not registered:
    /// a question nobody can answer must be a missing tool, not a failing one.
    pub asker: Option<Arc<dyn Asker>>,
    /// Per-turn observed-file state for read-before-write protection. `None`
    /// keeps the historical unconditional file mutations.
    pub fs_observation: Option<Arc<crate::observation::ObservedFiles>>,
}

impl Options {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Which surfaces this option set will actually reach.
    ///
    /// This is the one answer [`all`] branches on. A remote field that is `None`
    /// cannot make the world remote, and a world that says `local` never builds
    /// a remote tool.
    pub fn world(&self) -> ExecutionWorld {
        ExecutionWorld::from_surfaces(
            if self.remote_fs.is_some() {
                ExecutionSurface::Remote
            } else {
                ExecutionSurface::Local
            },
            if self.remote.is_some() {
                ExecutionSurface::Remote
            } else {
                ExecutionSurface::Local
            },
        )
    }
}

/// Construct the builtin set for these options.
pub fn all(options: &Options) -> Vec<Arc<dyn Tool>> {
    let limits = options.limits;
    let world = options.world();
    let files_remote = world.files().is_remote();
    let processes_remote = world.processes().is_remote();
    // The shell tool starts child processes, so it is the tool a sandbox mode is
    // about. Handing it the enforcer here is what makes `--sandbox` describe the
    // kernel rather than the policy layer: without it the mode only decided which
    // calls were asked about, and an approved command ran unrestricted.
    let mut shell = ShellTool::new(limits);
    let receipt_session = if options.data_dir.as_os_str().is_empty() {
        None
    } else {
        options
            .session_log
            .as_ref()
            .and_then(|log| log.file_stem())
            .and_then(|stem| stem.to_str())
            .filter(|session| !session.is_empty())
            .map(str::to_string)
    };
    if let Some(session) = &receipt_session {
        shell = shell.with_receipts(options.data_dir.join("receipts").join("shell"), session);
    }
    // Trusted environment markers: every model-started local command can tell
    // which session/workspace/data directory it belongs to without guessing,
    // while the child still receives only the isolated baseline plus these.
    shell = shell.with_trusted_env(options.data_dir.clone(), receipt_session.clone());
    if let Some(sandbox) = &options.sandbox {
        shell = shell.with_sandbox(Arc::clone(sandbox));
    }
    if processes_remote {
        if let Some(remote) = &options.remote {
            shell = shell.with_remote(remote.clone());
        }
    }
    // `files_remote` is true exactly when `remote_fs` is `Some` (see
    // `Options::world`), so binding the option here is the same decision
    // without an unwrap.
    let mut tools: Vec<Arc<dyn Tool>> = if let Some(remote) = options.remote_fs.as_ref() {
        let fs = RemoteFs::new(remote.clone());
        let verify = VerifyTool::new(limits)
            .with_remote(fs.shell())
            .with_remote_fs(fs.clone());
        let mut remote_edit = RemoteFsEdit::new(fs.clone());
        let mut remote_write = RemoteFsWrite::new(fs.clone());
        if let Some(session) = &receipt_session {
            remote_edit = remote_edit
                .with_receipts(options.data_dir.join("receipts").join("fs_edit"), session);
            remote_write = remote_write
                .with_receipts(options.data_dir.join("receipts").join("fs_write"), session);
        }
        let mut remote_worktree = RemoteWorktreeTool::new(limits, fs.clone());
        if let Some(session) = &receipt_session {
            remote_worktree = remote_worktree
                .with_receipts(options.data_dir.join("receipts").join("worktree"), session);
        }
        let mut remote_tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(RemoteFsRead::new(fs.clone())),
            Arc::new(remote_write),
            Arc::new(remote_edit),
            Arc::new(RemoteFsGlob::new(fs.clone())),
            Arc::new(RemoteFsGrep::new(fs.clone())),
            Arc::new(RemoteFsReadImage::new(fs.clone())),
            Arc::new(RemoteReadMediaTool::new(fs.clone())),
            Arc::new(RemoteEnvironmentTool::new(fs.clone())),
            Arc::new(
                RemotePresentTool::new(limits, options.data_dir.clone(), fs.clone())
                    .with_receipts_option(receipt_session.as_deref(), &options.data_dir),
            ),
            Arc::new(remote_worktree),
            Arc::new(shell),
            Arc::new(TodoWriteTool::new(limits)),
            Arc::new(verify),
        ];
        if options.remote_browser {
            remote_tools.push(Arc::new(RemoteBrowserCheck::new(fs)));
        }
        remote_tools
    } else {
        let mut verify = VerifyTool::new(limits);
        if let Some(runner) = &options.runner {
            verify = verify.with_runner(Arc::clone(runner));
        }
        if let Some(sandbox) = &options.sandbox {
            verify = verify.with_sandbox(Arc::clone(sandbox));
        }
        let mut edit = FsEdit::new();
        let mut write = FsWrite::new();
        let mut read = FsRead::new();
        if let Some(session) = &receipt_session {
            edit = edit.with_receipts(options.data_dir.join("receipts").join("fs_edit"), session);
            write =
                write.with_receipts(options.data_dir.join("receipts").join("fs_write"), session);
        }
        let mut patch = FsApplyPatch::new();
        let mut office_write = OfficeWriteTool::new();
        let mut office_edit = OfficeEditTool::new();
        let mut office_merge = OfficeMergeTool::new();
        let mut office_split = OfficeSplitTool::new();
        if let Some(session) = &receipt_session {
            patch = patch.with_receipts(
                options.data_dir.join("receipts").join("fs_apply_patch"),
                session,
            );
            office_write = office_write.with_receipts(
                options.data_dir.join("receipts").join("office_write"),
                session,
            );
            office_edit = office_edit.with_receipts(
                options.data_dir.join("receipts").join("office_edit"),
                session,
            );
            office_merge = office_merge.with_receipts(
                options.data_dir.join("receipts").join("office_merge"),
                session,
            );
            office_split = office_split.with_receipts(
                options.data_dir.join("receipts").join("office_split"),
                session,
            );
        }
        if let Some(observation) = &options.fs_observation {
            read = read.with_observation(Arc::clone(observation));
            write = write.with_observation(Arc::clone(observation));
            edit = edit.with_observation(Arc::clone(observation));
            patch = patch.with_observation(Arc::clone(observation));
        }
        vec![
            Arc::new(read),
            Arc::new(write),
            Arc::new(edit),
            Arc::new(patch),
            Arc::new(CheckpointTool::new()),
            Arc::new(FsGlob),
            Arc::new(FsGrep),
            Arc::new(RepoMapTool::new(limits)),
            Arc::new(ReadImageTool),
            Arc::new(ReadPdfTool),
            Arc::new(ReadMediaTool),
            Arc::new(VideoUnderstandTool),
            Arc::new(DataInspectTool),
            Arc::new(DataQueryTool),
            Arc::new(ChartTool),
            Arc::new(OfficeReadTool),
            Arc::new(office_write),
            Arc::new(office_edit),
            Arc::new(office_merge),
            Arc::new(office_split),
            Arc::new(shell),
            Arc::new(TodoWriteTool::new(limits)),
            Arc::new(EnvironmentTool),
            Arc::new(verify),
        ]
    };

    // One line for the operator, never a model message: it writes only to the
    // log, so every mode (and remote file mode) can offer it.
    tools.push(Arc::new(ProgressTool));

    // Evaluation-only: `h-agent eval` needs a machine-readable answer, while a
    // normal turn's assistant text is already the answer. Keeping this out of
    // the chat tool surface is what stops a model from ending a chat with an
    // 8 KiB value the CLI never renders.
    if options.final_answer {
        tools.push(Arc::new(FinalAnswerTool));
    }

    // Only where a person is reachable. See `Options::asker`.
    if let Some(asker) = &options.asker {
        tools.push(Arc::new(AskUserTool::new(Arc::clone(asker))));
    }

    // Only while a loop is open. See `Options::goal`.
    if options.goal {
        tools.push(Arc::new(GoalEndTool::new(limits)));
    }

    // Only where there is a log to read. See `Options::session_log`.
    if let Some(log) = &options.session_log {
        tools.push(Arc::new(SessionTrace::new(limits, log.clone())));
        tools.push(Arc::new(SessionSummary::new(limits, log.clone())));
        tools.push(Arc::new(SessionFind::new(limits, log.clone())));
    }

    // Jobs are local processes under the same enforcer as `shell`. Without a
    // sandbox they are not registered: `job` is not another way to run a command
    // unconfined. Remote file mode omits it too, rather than pretending a local
    // process table governs a remote workspace.
    if !files_remote {
        if let Some(sandbox) = &options.sandbox {
            let mut job = JobTool::new(limits, Some(Arc::clone(sandbox)));
            if let Some(session) = &receipt_session {
                job = job.with_receipts(options.data_dir.join("receipts").join("job"), session);
            }
            tools.push(Arc::new(job));
        }
    }

    if let Some(client) = &options.net {
        let mut web_fetch = WebFetchTool::new(limits, Arc::clone(client));
        if !options.data_dir.as_os_str().is_empty() {
            web_fetch = web_fetch.with_auth_dir(options.data_dir.clone());
        }
        tools.push(Arc::new(web_fetch));
        if let Some(search) = &options.search {
            tools.push(Arc::new(WebSearchTool::new(
                limits,
                Arc::clone(client),
                search.clone(),
            )));
            let mut research = ResearchTool::new(limits, Arc::clone(client), search.clone());
            if !options.data_dir.as_os_str().is_empty() {
                research = research.with_auth_dir(options.data_dir.clone());
            }
            if let Some(planner) = &options.research_planner {
                research = research.with_planner(Arc::clone(planner));
            }
            if let Some(judge) = &options.research_judge {
                research = research.with_judge(Arc::clone(judge));
            }
            tools.push(Arc::new(research));
        }
    }

    // Registered unconditionally in local mode: with no data directory the
    // tool falls back to `<workspace>/.h-agent/presented.jsonl` and says so.
    // Remote mode omits it because its paths are local and the file tools
    // deliberately never write a local path.
    if !files_remote {
        tools.push(Arc::new(
            PresentTool::new(limits, options.data_dir.clone())
                .with_receipts_option(receipt_session.as_deref(), &options.data_dir),
        ));
    }

    // A platform capability, not a turn capability: it depends on a browser and
    // a Node 22 runtime on this machine, and the prompt is its confinement
    // because it does not run inside the shell sandbox. It writes a local PNG,
    // so remote mode leaves it out.
    if options.browser && !files_remote {
        tools.push(Arc::new(BrowserCheck::new()));
        let mut browser_session = BrowserSessionTool::new(limits);
        if let Some(session) = &receipt_session {
            browser_session = browser_session.with_receipts(
                options.data_dir.join("receipts").join("browser_session"),
                session,
            );
        }
        tools.push(Arc::new(browser_session));
    }

    // A language server is a local platform capability with an explicit
    // operator-supplied command. Remote file mode has no local workspace to
    // initialise it against, so it is omitted there rather than silently
    // pointing the server at the wrong tree.
    if let Some(lsp) = &options.lsp {
        if !lsp.servers.is_empty() && options.remote_fs.is_none() {
            tools.push(Arc::new(LspTool::new(limits, lsp.servers.clone())));
        }
    }

    // The ASR adapter runs an operator-supplied local command against the local
    // workspace. Without a configured command the tool is absent; remote file
    // mode has no local audio to hand it, so it is omitted there too.
    if options.asr && options.remote_fs.is_none() {
        let receipts = receipt_session.as_ref().map(|session| {
            Receipts::for_session(
                options.data_dir.join("receipts").join("transcribe"),
                session,
            )
        });
        tools.push(Arc::new(IdempotentTool::new(
            TranscribeTool,
            receipts,
            "transcribe:local",
            "Use a new key only if you intend to run the transcription again.",
        )));
    }

    // The image adapter is the same shape: an operator-supplied local command
    // with an explicit prompt and output path. Remote file mode has no local
    // workspace to publish the image into, so it is omitted there too.
    if options.image_gen && options.remote_fs.is_none() {
        let receipts = receipt_session.as_ref().map(|session| {
            Receipts::for_session(options.data_dir.join("receipts").join("image_gen"), session)
        });
        tools.push(Arc::new(IdempotentTool::new(
            ImageGenTool,
            receipts,
            "image_gen:local",
            "Inspect the output path before using a new key.",
        )));
    }

    // Mail does not touch the workspace, so it is available in remote file mode
    // too; registration itself still requires an operator-configured account.
    if let Some(config) = &options.email {
        let mut email = EmailTool::new(limits, config.clone());
        if let Some(session) = &receipt_session {
            email = email.with_receipts(options.data_dir.join("receipts").join("email"), session);
        }
        tools.push(Arc::new(email));
    }

    // A terminal is a real pseudoconsole, not a pipe pair. It is only offered
    // where the process is already unconfined (full-access); the Windows
    // enforcer cannot be installed on ConPTY's raw CreateProcessW. Remote file
    // mode has no local workspace to attach the terminal to.
    if options.pty && options.remote_fs.is_none() {
        tools.push(Arc::new(PtyTool::new(limits)));
    }

    // Desktop input is not confinable, so it follows the terminal: Windows and
    // full-access only. Remote file mode has no local desktop to drive.
    if options.computer && options.remote_fs.is_none() {
        let mut computer = ComputerTool::new(limits).with_data_dir(options.data_dir.clone());
        if let Some(session) = &receipt_session {
            computer =
                computer.with_receipts(options.data_dir.join("receipts").join("computer"), session);
        }
        tools.push(Arc::new(computer));
    }

    if !files_remote {
        let mut worktree = WorktreeTool::new(limits);
        if let Some(runner) = &options.runner {
            worktree = worktree.with_runner(Arc::clone(runner));
        }
        if let Some(sandbox) = &options.sandbox {
            worktree = worktree.with_sandbox(Arc::clone(sandbox));
        }
        // Subagent worktrees live under the data directory rather than inside
        // the parent checkout. Without this root the tool would list the main
        // worktrees but silently omit every child's, and merge/reclaim would
        // answer "no worktree named ..." for work that exists.
        if !options.data_dir.as_os_str().is_empty() {
            worktree = worktree.with_extra_root(options.data_dir.join("worktrees"));
        }
        if let Some(session) = &receipt_session {
            worktree =
                worktree.with_receipts(options.data_dir.join("receipts").join("worktree"), session);
        }
        tools.push(Arc::new(worktree));
    }

    tools
}

/// The names in the tool list, sorted, for tests and documentation.
pub fn names(options: &Options) -> Vec<String> {
    all(options)
        .iter()
        .map(|tool| tool.spec().name)
        .collect::<Vec<_>>()
        .tap_sorted()
}

trait Sorted {
    fn tap_sorted(self) -> Self;
}

impl Sorted for Vec<String> {
    fn tap_sorted(mut self) -> Self {
        self.sort();
        self
    }
}

#[cfg(test)]
mod world_tests {
    use super::*;

    #[test]
    fn an_empty_option_set_is_local() {
        let options = Options::new(Limits::default());
        let world = options.world();
        assert!(world.is_local());
        assert!(!world.files().is_remote());
        assert!(!world.processes().is_remote());
    }

    #[test]
    fn the_remote_fields_are_the_only_way_to_leave_local() {
        let remote = RemoteShell::new("example.test", "/srv/workspace").expect("valid remote");
        let mut options = Options::new(Limits::default());
        options.remote_fs = Some(remote.clone());
        assert!(options.world().files().is_remote());
        assert!(!options.world().processes().is_remote());

        options.remote_fs = None;
        options.remote = Some(remote);
        assert!(!options.world().files().is_remote());
        assert!(options.world().processes().is_remote());
    }

    #[test]
    fn a_remote_file_surface_does_not_build_a_local_job_tool() {
        let remote = RemoteShell::new("example.test", "/srv/workspace").expect("valid remote");
        let mut options = Options::new(Limits::default());
        options.remote_fs = Some(remote);
        let names = names(&options);
        assert!(!names.iter().any(|name| name == "job"));
        assert!(names.iter().any(|name| name == "fs_read"));
    }
}
