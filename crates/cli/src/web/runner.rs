//! The turn runner, its resident hosts and the tool/approval wiring.

use super::*;

use std::collections::HashSet;

/// How often a resident host checks the log for work it did not start.
///
/// A background child settles after its parent's turn has already returned; the
/// post-turn drain cannot see a row that does not exist yet. Polling the folded
/// inbox is cheap (the cursor reads only the tail), and 250 ms is below the time
/// it takes a model turn to become visible to the operator.
const INBOX_WATCH_MS: u64 = 250;

/// What every turn needs in order to rebuild its tool set: the config the
/// external bridges read, the data directory a subagent session must land in,
/// the system prompt, and the capability packs a session may run under. Bundled
/// so `WebRunner::new` stays readable and so the values a turn shares cannot
/// drift apart.
pub(super) struct TurnEnv {
    pub(super) cfg: Arc<Config>,
    pub(super) data_dir: PathBuf,
    pub(super) system: String,
    /// Every pack this process offers. The set is reloadable: a pack saved from
    /// settings reaches the next host build without restarting the process, while
    /// a host already running keeps the set it was built with.
    pub(super) workbenches: Arc<crate::workbenches::Packs>,
    /// The slug a session with nothing recorded starts in. The log wins over this
    /// whenever it says anything (events-v1 §4.0.14).
    pub(super) selected: String,
}

/// One file's identity for the capability fingerprint: path, size, mtime.
type FingerprintFile = (String, u64, u128);

/// Walk `root` up to `depth` directory levels, collecting files (all files, or
/// only those named `only`). Symlinks are skipped so a link back to an ancestor
/// cannot make the walk loop.
fn collect_capability_files(
    root: &std::path::Path,
    depth: usize,
    only: Option<&str>,
    out: &mut Vec<FingerprintFile>,
) {
    if depth == 0 || out.len() >= 20_000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= 20_000 {
            return;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_capability_files(&path, depth - 1, only, out);
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        if let Some(name) = only {
            if entry.file_name().to_string_lossy() != name {
                continue;
            }
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        out.push((
            path.to_string_lossy().into_owned(),
            metadata.len(),
            modified,
        ));
    }
}

/// A cheap identity for every file that decides what the next host build can do:
/// mode definitions (`WORKBENCH.md`), plugin manifests and bundles, UI plugin
/// panels, and skill files. `host_for` compares this on every turn, so a tool
/// or mode the creator wrote with ordinary file tools takes effect on the next
/// turn without the user clicking reload or restarting the process.
fn capability_fingerprint(env: &TurnEnv) -> String {
    let mut roots: Vec<(PathBuf, usize, Option<&'static str>)> = Vec::new();
    for root in env.cfg.workbench_roots() {
        roots.push((PathBuf::from(root), 3, Some("WORKBENCH.md")));
    }
    roots.push((PathBuf::from(env.cfg.plugin_root()), 3, None));
    roots.push((env.data_dir.join("plugins"), 3, None));
    roots.push((env.data_dir.join("ui-plugins"), 3, None));
    roots.push((env.data_dir.join("market").join("bundles"), 3, None));
    for root in env.cfg.skill_roots() {
        roots.push((PathBuf::from(root), 8, Some("SKILL.md")));
    }
    let mut seen_roots: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut files: Vec<FingerprintFile> = Vec::new();
    for (root, depth, only) in roots {
        if root.as_os_str().is_empty() {
            continue;
        }
        if !seen_roots.insert(root.to_string_lossy().into_owned()) {
            continue;
        }
        collect_capability_files(&root, depth, only, &mut files);
    }
    files.sort();
    let mut out = String::new();
    for (path, len, modified) in files {
        out.push_str(&path);
        out.push('|');
        out.push_str(&len.to_string());
        out.push('|');
        out.push_str(&modified.to_string());
        out.push('\n');
    }
    out
}

/// One `WebRunner` per session, in least-recently-used order. The server asks
/// for a runner on every message; this cache is what keeps the resident host
/// (and its frozen system prompt) alive across turn boundaries.
pub(super) type SessionRunnerCache = Mutex<Vec<(String, Arc<dyn TurnRunner>)>>;

/// One turn runner per session, supplied to the server by the factory closure.
pub(super) struct WebRunner {
    pub(super) server: Arc<h_agent_server::Server>,
    pub(super) provider: Arc<dyn Provider>,
    /// The host the provider points at, for `request/context`. Empty when the
    /// base URL did not name one, and then the event omits the field.
    pub(super) provider_name: String,
    /// Shared with the provider admin. A model switch updates this and bumps
    /// `model_epoch`; the next `host_for` drops hosts built against the old id.
    pub(super) model: Arc<Mutex<String>>,
    pub(super) model_epoch: Arc<AtomicU64>,
    /// Shared with the provider admin. The composer's level chip writes it and
    /// bumps `model_epoch`; a host built after that reads the new level.
    pub(super) effort: Arc<Mutex<String>>,
    pub(super) workspace: String,
    pub(super) sandbox: SandboxMode,
    /// Installed on every child process this runner's tool sets start. `None` only
    /// in tests: a runner without an enforcer would start commands unrestricted
    /// while `--sandbox` claimed otherwise.
    pub(super) exec_sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>,
    /// One enforcer per sandbox mode this process can build, so a session that
    /// switched presets runs under the mode its log names rather than the one
    /// the process started with. Empty in tests, where no child starts.
    pub(super) exec_sandboxes: HashMap<SandboxMode, Arc<dyn h_agent_exec::Sandbox>>,
    /// When set, `shell` commands go to this SSH host. File tools remain local
    /// unless `remote_fs` is also set.
    pub(super) remote: Option<h_agent_tool::RemoteShell>,
    /// A probed remote sandbox applied to `remote`; `None` keeps the remote
    /// account as the only boundary.
    pub(super) remote_sandbox: Option<h_agent_tool::RemoteSandbox>,
    /// When set, the model's `fs_*` tools operate on this SSH host too. This is
    /// the same value the server's file backend uses, so the panel and the
    /// agent cannot drift onto different trees.
    pub(super) remote_fs: Option<h_agent_tool::RemoteShell>,
    pub(super) approve: WebApproveMode,
    pub(super) env: TurnEnv,
    /// The agent's cancellation flag; `cancel()` flips it without appending.
    pub(super) agent_cancel: Arc<Mutex<h_agent_agent::Cancel>>,
    /// One resident agent per session, built on the first turn and reused after
    /// that. See [`ResidentHost`] for why this is an object and not a loop.
    pub(super) hosts: Mutex<HostCache<ResidentHost>>,
    /// How many resident hosts were evicted by the capacity policy.
    pub(super) host_evictions: AtomicUsize,
    /// How many times a resident host was built, not reused.
    ///
    /// The map above cannot answer that question: it is keyed by session, so a
    /// runner that rebuilt the host on every turn would still hold one entry.
    /// This counter is the only honest witness that the tool registry, the MCP
    /// servers and the plugins were dialled once per session rather than once
    /// per message.
    pub(super) host_builds: std::sync::atomic::AtomicUsize,
}

impl WebRunner {
    // Eight arguments, each a distinct collaborator; a builder would hide the
    // one ordering that matters (the server must exist before a runner can).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        server: Arc<h_agent_server::Server>,
        provider: Arc<dyn Provider>,
        provider_name: String,
        model: String,
        workspace: String,
        sandbox: SandboxMode,
        approve: WebApproveMode,
        env: TurnEnv,
    ) -> Self {
        Self {
            server,
            provider,
            provider_name,
            model: Arc::new(Mutex::new(model)),
            model_epoch: Arc::new(AtomicU64::new(0)),
            effort: Arc::new(Mutex::new(String::new())),
            workspace,
            sandbox,
            exec_sandbox: None,
            exec_sandboxes: HashMap::new(),
            remote: None,
            remote_sandbox: None,
            remote_fs: None,
            approve,
            env,
            agent_cancel: Arc::new(Mutex::new(h_agent_agent::Cancel::default())),
            hosts: Mutex::new(HostCache::default()),
            host_evictions: std::sync::atomic::AtomicUsize::new(0),
            host_builds: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Share the process model with the provider admin. The admin writes the
    /// id and bumps the epoch; this runner reads both when it rebuilds a host.
    pub(super) fn with_model_state(
        mut self,
        model: Arc<Mutex<String>>,
        model_epoch: Arc<AtomicU64>,
    ) -> Self {
        self.model = model;
        self.model_epoch = model_epoch;
        self
    }

    /// Share the live reasoning level with the provider admin, which writes it
    /// from settings or the composer chip.
    pub(super) fn with_effort_state(mut self, effort: Arc<Mutex<String>>) -> Self {
        self.effort = effort;
        self
    }

    pub(super) fn current_model(&self) -> String {
        self.model.lock().expect("web: model lock poisoned").clone()
    }

    /// Hand the enforcer to every tool set this runner builds.
    ///
    /// Separate from `new` because only `h-agent web` has one to give: the unit
    /// tests build runners that never start a child process.
    pub(super) fn with_exec_sandbox(
        mut self,
        sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>,
    ) -> Self {
        self.exec_sandbox = sandbox;
        self
    }

    /// Hand the per-mode enforcers to every host this runner builds. The
    /// session's folded sandbox picks one; a mode missing here is a refusal,
    /// never an unrestricted fallback.
    pub(super) fn with_exec_sandboxes(
        mut self,
        sandboxes: HashMap<SandboxMode, Arc<dyn h_agent_exec::Sandbox>>,
    ) -> Self {
        self.exec_sandboxes = sandboxes;
        self
    }

    /// Hand the SSH execution surface to every tool set this runner builds.
    /// Only `h-agent web` calls this; tests keep commands local.
    pub(super) fn with_remote(mut self, remote: Option<h_agent_tool::RemoteShell>) -> Self {
        self.remote = remote;
        self
    }

    /// Apply the probed remote sandbox to the shell surface. The file backend
    /// stays unsandboxed because it already confines every path to the
    /// workspace and has to stage files outside the sandbox.
    pub(super) fn with_remote_sandbox(
        mut self,
        sandbox: Option<h_agent_tool::RemoteSandbox>,
    ) -> Self {
        self.remote_sandbox = sandbox;
        self
    }

    /// Hand the same SSH destination to the model's file tools. The browser's
    /// file backend is separate (it lives in `ServerOptions`), but both are
    /// built from this one value so they cannot name different hosts.
    pub(super) fn with_remote_fs(mut self, remote_fs: Option<h_agent_tool::RemoteShell>) -> Self {
        self.remote_fs = remote_fs;
        self
    }
}

impl WebRunner {
    /// Fold the oldest complete history into one summary record, when there is
    /// something worth folding. Returns whether a record landed.
    ///
    /// The read goes through a short-lived [`h_agent_session::Store`] because the file
    /// is the interface, and the write goes through `Server::append_event` because
    /// the server owns the seq counter: a second writer holding its own counter
    /// would mint duplicate seqs.
    ///
    /// Compaction is best effort. A failure is reported to the caller, which ignores
    /// it: the log is correct whether or not this ran, and the turn should not fail
    /// because a summary could not be produced.
    pub(super) fn compact(&self, session_id: &str) -> Result<bool> {
        let path = self.server.path(session_id);
        let store = h_agent_session::Store::open(&path, h_agent_session::store::configured())?;
        // Plan from a streaming pass: turn spans and call/result pairs are
        // metadata, so there is no reason to hold every payload just to count
        // rows and decide a range.
        let mut planner = h_agent_session::CompactionPlanner::new(0);
        let mut count = 0u64;
        store.read_from(1, |event| {
            count += 1;
            planner.push(event)
        })?;
        let plan = planner.finish();
        if count < WEB_COMPACT_MESSAGE_EVENTS || plan.is_empty() {
            drop(store);
            return Ok(false);
        }
        // A second pass keeps only the range the plan replaces. Release the file
        // handle before asking the server to append: two handles on one log are
        // two seq counters, which is the bug this split exists to avoid.
        let mut covered: Vec<Event> = Vec::new();
        store.read_from(1, |event| {
            if event.seq >= plan.from && event.seq <= plan.to {
                covered.push(event.clone());
            }
            Ok(())
        })?;
        drop(store);
        let summarizer =
            ProviderSummarizer::new(Some(Arc::clone(&self.provider)), self.current_model());
        // No fallback text: a summary that is not the model's words would become the
        // permanent record of what those events said.
        let summary = summarizer.summarize(&covered)?;
        // An empty summary would replace hundreds of records with nothing: the
        // session would lose its history and gain no account of it. The CLI path
        // gets this guard from `compact_log`; the web path writes the event
        // itself, so it has to check here.
        if summary.trim().is_empty() {
            return Ok(false);
        }
        // The plan and the append are separate reads: another turn can plan the
        // same range before this one writes. The server checks the range again
        // under the session write lock, so only the first summary lands and the
        // second caller gets `false` instead of a duplicate record.
        self.server
            .append_compaction_summary(session_id, plan.from, plan.to, &summary)
    }
}

/// One resident host plus the moment it last served a turn.
pub(super) struct HostEntry<T> {
    pub(super) host: Arc<T>,
    pub(super) last_used: Instant,
}

/// A bounded map of resident hosts, with idle-time and count eviction.
///
/// The cache is deliberately lazy: eviction runs when a turn asks for a host,
/// not on a background timer. A timer would be a second thread touching host
/// locks and the diagnostics file for no user-visible benefit, and an idle
/// server with no turns does not need the memory back.
pub(super) struct HostCache<T> {
    pub(super) entries: HashMap<String, HostEntry<T>>,
}

impl<T> Default for HostCache<T> {
    fn default() -> Self {
        HostCache {
            entries: HashMap::new(),
        }
    }
}

impl<T> HostCache<T> {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return the host and mark it used now.
    pub(super) fn get(&mut self, session: &str, now: Instant) -> Option<Arc<T>> {
        let entry = self.entries.get_mut(session)?;
        entry.last_used = now;
        Some(Arc::clone(&entry.host))
    }

    pub(super) fn remove(&mut self, session: &str) -> Option<Arc<T>> {
        self.entries.remove(session).map(|entry| entry.host)
    }

    pub(super) fn insert(&mut self, session: String, host: Arc<T>, now: Instant) {
        self.entries.insert(
            session,
            HostEntry {
                host,
                last_used: now,
            },
        );
    }

    /// Drop hosts idle for `idle`, then the least-recently-used hosts until at
    /// most `max` remain. `can_evict` is the caller's liveness test: a host
    /// serving a turn must not be dropped, and may therefore keep the cache
    /// temporarily over `max`.
    ///
    /// Returns the number evicted. Zero `idle` or zero `max` disables that
    /// half of the policy.
    pub(super) fn evict(
        &mut self,
        now: Instant,
        max: usize,
        idle: Duration,
        can_evict: impl Fn(&T) -> bool,
        before_remove: impl Fn(&T),
    ) -> usize {
        let mut evicted = 0;
        if !idle.is_zero() {
            let stale: Vec<String> = self
                .entries
                .iter()
                .filter(|(_, entry)| now.saturating_duration_since(entry.last_used) >= idle)
                .filter(|(_, entry)| can_evict(&entry.host))
                .map(|(session, _)| session.clone())
                .collect();
            for session in stale {
                if let Some(entry) = self.entries.remove(&session) {
                    before_remove(&entry.host);
                    evicted += 1;
                }
            }
        }
        if max > 0 {
            while self.entries.len() > max {
                let mut candidates: Vec<(String, Instant)> = self
                    .entries
                    .iter()
                    .map(|(session, entry)| (session.clone(), entry.last_used))
                    .collect();
                candidates.sort_by_key(|(_, last_used)| *last_used);
                let mut removed = false;
                for (session, _) in candidates {
                    if self.entries.len() <= max {
                        break;
                    }
                    let evictable = self
                        .entries
                        .get(&session)
                        .is_some_and(|entry| can_evict(&entry.host));
                    if evictable {
                        if let Some(entry) = self.entries.remove(&session) {
                            before_remove(&entry.host);
                            evicted += 1;
                            removed = true;
                        }
                    }
                }
                if !removed {
                    // Every remaining host is serving a turn. Refusing to
                    // exceed the cap here would mean blocking a new session
                    // behind an unbounded one, so the cap is a target rather
                    // than a hard wall.
                    break;
                }
            }
        }
        evicted
    }
}

/// One agent, many turns.
///
/// The loop is a pure function of the log, so a fresh `Agent` per turn is
/// correct — but it is not *resident*: every turn rebuilt the tool registry,
/// re-dialled MCP servers, reloaded plugins, and threw away the object the phase
/// machine lives on. This holds one agent per session for as long as the process
/// serves that session, which is what "resident" has to mean if it is to mean
/// anything.
///
/// Two pieces of the loop are fixed when it is built but differ per turn — the
/// delta sink and the steering source, both of which belong to the HTTP request
/// being answered. They read `slot` instead of capturing a context, so one agent
/// can serve many requests without losing the one that is live.
pub(super) struct ResidentHost {
    /// The runtime and the agent live and die together. Keeping them as
    /// separate fields is what let the runtime be dropped while the agent still
    /// held MCP and plugin tool handles.
    pub(super) inner: h_agent_runtime::Host,
    pub(super) cancel: h_agent_agent::Cancel,
    pub(super) slot: Arc<Mutex<Option<TurnContext>>>,
    /// The cross-process claim on this session. Held for the host's lifetime;
    /// eviction drops the host, which releases the OS lock for the next build.
    pub(super) lease: Arc<SessionLease>,
    /// Turns are serialised: two runs at once would interleave two turns in one
    /// log, and the second would read a history the first is still writing.
    pub(super) lock: Mutex<()>,
    /// The pack this host was built under. Compared against the log on every
    /// turn: a switch appends a row, and the row is what tells the next turn that
    /// this object is stale.
    pub(super) workbench: String,
    /// The approval mode this host was built under. A log can record a mode
    /// narrower than the process cap; the host must match that decision rather
    /// than the cap it was launched with.
    pub(super) approve: WebApproveMode,
    /// The sandbox mode this host was built under, folded from the same log as
    /// `approve`. The tool set, the prompt and the executor sandbox are all
    /// fixed at build time, so a preset switch that changes this must rebuild.
    pub(super) sandbox: SandboxMode,
    /// The model id this host was built for, plus the epoch that changed with
    /// it. Both are compared on every turn: a live switch must not keep sending
    /// a host built against the old id merely because its workbench is unchanged.
    pub(super) model: String,
    pub(super) model_epoch: u64,
    /// The capability level this host was built under. Skills, MCP entries and
    /// OAuth tokens are read during `wiring::build`; a settings write bumps the
    /// process counter, and the next turn drops this host rather than answering
    /// with a tool registry the operator has already changed.
    pub(super) capability_epoch: u64,
    /// Fingerprint of the mode/plugin/skill files this host was built from.
    /// Compared alongside `capability_epoch`; a file the creator wrote directly
    /// changes it and retires this host on the next turn.
    pub(super) capability_fingerprint: String,
    /// The post-turn extractor, built with the same provider and model as the
    /// turn. `None` means the operator turned automatic extraction off.
    pub(super) memory_extract: Option<crate::memory_extract::MemoryExtractor>,
    /// `session.titles`: ask the model for a title after a completed turn.
    pub(super) titles: bool,
    /// `session.titleRefresh`: re-title every turn from all human prompts.
    pub(super) title_refresh: bool,
    /// Number of turns holding a lease on this host. The cache must not evict
    /// a host between `host_for` returning it and `turn` taking its lock: the
    /// Arc would keep the turn alive while the next turn built a second agent
    /// for the same session, which is two writers on one log.
    pub(super) in_flight: AtomicUsize,
    /// Set once the host has served its first turn. Before that, a queue entry
    /// belongs to the prompt the host is being built for; the watcher must not
    /// steal it and run it out of order.
    pub(super) has_turned: std::sync::atomic::AtomicBool,
    /// Set under `lock` when this host is being removed from the cache. A
    /// watcher that acquires `lock` after retirement must not start a drain on
    /// a lease that has already been released.
    pub(super) retired: std::sync::atomic::AtomicBool,
}

/// A borrowed resident host. Dropping the lease makes the host evictable again.
pub(super) struct HostLease {
    pub(super) host: Arc<ResidentHost>,
}

impl std::ops::Deref for HostLease {
    type Target = ResidentHost;

    fn deref(&self) -> &Self::Target {
        &self.host
    }
}

impl Drop for HostLease {
    fn drop(&mut self) {
        self.host.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ResidentHost {
    /// The resident loop, still owned by the `Host` so its runtime cannot be
    /// dropped independently.
    pub(super) fn agent(&self) -> &h_agent_agent::Agent {
        self.inner.agent()
    }

    /// Claim the right to remove this host from the cache.
    ///
    /// Returns `None` while a turn or the inbox watcher holds `lock` or while a
    /// turn lease is still out. On success the retired flag is set and the
    /// session lease is released while `lock` is held, so a watcher either
    /// holds the lock first (and the host is not evicted) or observes retired
    /// and refuses to write. The returned guard keeps that ordering intact
    /// until the caller removes the cache entry.
    pub(super) fn try_retire(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        if self.in_flight.load(Ordering::SeqCst) != 0 {
            return None;
        }
        let guard = self.lock.try_lock().ok()?;
        if self.retired.swap(true, Ordering::SeqCst) {
            return None;
        }
        self.lease.release();
        Some(guard)
    }

    /// Start the one watcher this host gets.
    ///
    /// It holds a `Weak`, not an `Arc`: the cache remains free to evict the host
    /// as soon as its last turn lease is gone, and the thread exits when the
    /// upgrade fails. `seen` is the set of pending ids this watcher has already
    /// tried; without it a capped drain would be retried every tick, turning
    /// `MAX_DRAINED_TURNS` into an unbounded loop.
    pub(super) fn start_inbox_watcher(self: &Arc<Self>, data_dir: PathBuf) {
        let weak = Arc::downgrade(self);
        let watcher_dir = data_dir.clone();
        let spawned = thread::Builder::new()
            .name("agent-inbox-watch".to_string())
            .spawn(move || {
                let mut seen = HashSet::new();
                loop {
                    thread::sleep(Duration::from_millis(INBOX_WATCH_MS));
                    let Some(host) = weak.upgrade() else {
                        return;
                    };
                    if !host.has_turned.load(Ordering::Acquire) {
                        continue;
                    }
                    host.drain_if_unseen(&watcher_dir, &mut seen);
                }
            });
        if let Err(error) = spawned {
            note_diagnostics(
                &data_dir,
                &[format!("inbox watcher did not start: {error}")],
            );
        }
    }

    /// Run the queue if it contains an id this watcher has not attempted yet.
    ///
    /// The host lock is `try_lock`: a user turn owns it while it runs, and
    /// waiting here would put the watcher's work behind an unbounded model turn.
    /// The next tick will find the host free. Holding the lock while draining
    /// is deliberate: a second writer on the same log is the bug this lock
    /// exists to prevent.
    pub(super) fn drain_if_unseen(&self, data_dir: &Path, seen: &mut HashSet<String>) {
        let Ok(_guard) = self.lock.try_lock() else {
            return;
        };
        if self.retired.load(Ordering::SeqCst) {
            return;
        }
        if !self.agent().when_idle() {
            return;
        }
        let pending = match self.agent().pending() {
            Ok(pending) => pending,
            Err(_) => return,
        };
        if pending.paused {
            // An unpause is a new state with the same ids; forget them so it
            // becomes eligible again.
            seen.clear();
            return;
        }
        if pending.is_empty() {
            seen.clear();
            return;
        }
        let ids: HashSet<String> = pending
            .next_step
            .iter()
            .chain(pending.next_turn.iter())
            .map(|msg| msg.id.clone())
            .collect();
        seen.retain(|id| ids.contains(id));
        if ids.iter().all(|id| seen.contains(id)) {
            return;
        }
        seen.extend(ids);
        // There is no HTTP request for these turns. A stale slot would send
        // their deltas to a closed response, and a stale cancel flag from the
        // last stopped turn would cancel them before they began. A poisoned
        // slot means an earlier turn panicked; there is no live sink to clear,
        // so skipping it is safer than aborting the queue.
        if let Ok(mut slot) = self.slot.lock() {
            *slot = None;
        }
        self.cancel.reset();
        self.drain_inbox(data_dir);
    }

    /// Drain queued work and report a stopped or capped pass. Returns whether
    /// the cap stopped it with work still queued.
    pub(super) fn drain_inbox(&self, data_dir: &Path) -> bool {
        let drained = crate::resident::drain(self.agent());
        if let Some(err) = &drained.error {
            note_diagnostics(
                data_dir,
                &[format!(
                    "drained turn stopped: {} ({} turn(s) ran)",
                    err.message(),
                    drained.turns
                )],
            );
        } else if drained.capped {
            note_diagnostics(
                data_dir,
                &[format!(
                    "drain stopped at {} turns with work still queued; the next turn will pick it up",
                    crate::resident::MAX_DRAINED_TURNS
                )],
            );
        }
        drained.capped
    }

    pub(super) fn turn(&self, ctx: &TurnContext, data_dir: &Path, text: &str) {
        let _guard = self.lock.lock().expect("web: host lock poisoned");
        *self.slot.lock().expect("web: turn slot poisoned") = Some(ctx.clone());
        // The cancellation flag outlives the turn it stopped. Without this the
        // second turn of a session would begin already cancelled, which is the
        // kind of bug that only shows up after an operator presses stop once.
        self.cancel.reset();
        // The configured prompt was built with this host, including the
        // memory snapshot and tool catalog in force when the session started.
        // It is deliberately frozen for the host's lifetime: rebuilding it per
        // turn lets the post-turn memory extractor rewrite the system prefix,
        // and a provider prefix cache cannot hit once its first bytes moved.
        // New memories stay available through the memory tool and are picked up
        // by the next host build (a new session, or a resumed evicted host).
        let (run, run_error) = self.agent().run(text);
        // A stop leaves the cancel flag set; queued next-turn work that is
        // about to drain must not inherit that cancellation.
        self.cancel.reset();
        if run_error.is_none() && run.reason == h_agent_agent::TURN_COMPLETED && self.titles {
            let answer = run
                .final_answer
                .as_deref()
                .unwrap_or(run.last_text.as_str());
            let refresh = if self.title_refresh {
                h_agent_agent::TitleRefresh::EveryTurn
            } else {
                h_agent_agent::TitleRefresh::Once
            };
            if let Err(error) = self.agent().distill_with_title_refresh(
                run.turn,
                text,
                answer,
                h_agent_agent::Wanted {
                    title: true,
                    outline: false,
                },
                refresh,
            ) {
                note_diagnostics(
                    data_dir,
                    &[format!("session title skipped: {}", error.message())],
                );
            }
        }
        // A session can accumulate work while this turn ran: a background
        // subagent's answer is a `next-turn` message, another process's steer is
        // a `next-step` one, and a second POST is accepted while the first turn
        // is still going. Nothing consumes those until something asks. If that
        // pass hit the cap, leave the watcher off: it would immediately spend
        // another cap on the same queue, and the next operator turn is the right
        // place to resume it.
        let capped = self.drain_inbox(data_dir);
        // Only after the first turn may the watcher touch the queue. A host is
        // built inside the turn that will own it, and a watcher that ran first
        // would execute the queued prompt before the one the operator just sent.
        if !capped {
            self.has_turned.store(true, Ordering::Release);
        }
        // Extraction runs after the turn has been written and drained, on a
        // worker thread: the answer is already streamed and the HTTP turn must
        // not wait for a second model call. A failure is a log line, never a
        // failed turn.
        if run_error.is_none() && run.reason == h_agent_agent::TURN_COMPLETED {
            if let Some(extractor) = self.memory_extract.clone() {
                let user = text.to_string();
                let assistant = run
                    .final_answer
                    .clone()
                    .unwrap_or_else(|| run.last_text.clone());
                let log_dir = data_dir.to_path_buf();
                if let Err(error) = std::thread::Builder::new()
                    .name("agent-memory-extract".to_string())
                    .spawn(
                        move || match extractor.extract_after_turn(&user, &assistant) {
                            Ok(entries) if !entries.is_empty() => note_diagnostics(
                                &log_dir,
                                &[format!(
                                    "memory auto-extract stored {} entr{}",
                                    entries.len(),
                                    if entries.len() == 1 { "y" } else { "ies" }
                                )],
                            ),
                            Ok(_) => {}
                            Err(error) => note_diagnostics(
                                &log_dir,
                                &[format!("memory auto-extract skipped: {}", error.message())],
                            ),
                        },
                    )
                {
                    note_diagnostics(
                        data_dir,
                        &[format!("memory auto-extract could not start: {error}")],
                    );
                }
            }
        }
        *self.slot.lock().expect("web: turn slot poisoned") = None;
    }
}

impl WebRunner {
    /// The approval mode recorded for this session, clamped to the process cap.
    ///
    /// An empty record is an old log: the process default applies. A mode this
    /// build does not know is a refusal. A mode wider than the startup cap runs
    /// at the cap: the restart signature is still the narrowest promise, and
    /// clamping can only make the session stricter, never wider.
    pub(super) fn approve_for(
        &self,
        log: &std::path::Path,
        session_id: &str,
    ) -> Result<WebApproveMode> {
        let recorded = crate::workbenches::approve_in_force(log, self.approve.as_str())?;
        if recorded == self.approve.as_str() {
            return Ok(self.approve);
        }
        let mode = WebApproveMode::parse(&recorded).ok_or_else(|| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!("web: session {session_id} records unknown approval mode {recorded:?}"),
            )
        })?;
        if mode.rank() > self.approve.rank() {
            // The startup cap is the signature; a log that records a wider mode
            // (for example after a restart with a stricter flag) runs at the
            // cap. That is narrower than the log asked for, never wider.
            return Ok(self.approve);
        }
        Ok(mode)
    }

    /// The sandbox mode recorded for this session.
    ///
    /// An empty record is an old log: the process default applies. A mode this
    /// build does not know is a refusal, not a clamp: the log is the decision,
    /// and the permission route already gated widening with a confirmation.
    pub(super) fn sandbox_for(
        &self,
        log: &std::path::Path,
        session_id: &str,
    ) -> Result<SandboxMode> {
        let recorded = crate::workbenches::sandbox_in_force(log, self.sandbox.as_str())?;
        mode_from_str(&recorded).ok_or_else(|| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!("web: session {session_id} records unknown sandbox mode {recorded:?}"),
            )
        })
    }

    /// The resident agent for `session_id`, built on first use.
    ///
    /// Everything in the construction is a property of the session — the log, the
    /// approver bound to it, the workspace, the model — so it is safe to keep. The
    /// per-turn parts live in `slot` and in `agent_cancel`.
    pub(super) fn host_for(&self, session_id: &str) -> Result<HostLease> {
        let log_path = self.server.path(session_id);
        // Which pack is in force is a fact about the log, not about this process:
        // a switch the HTTP route appended must reach the next turn even though
        // the resident host was built before it. Read before taking the hosts
        // lock, because this opens the log and the lock is held across a build.
        let slug = crate::workbenches::slug_in_force(&log_path, &self.env.selected)?;
        // A mode or plugin written by the creator with ordinary file tools, or
        // saved from the settings page, must be visible without a restart. A
        // fixed test set treats reload as a no-op; a failed scan keeps the last
        // good set.
        let _ = self.env.workbenches.reload();
        let approve = self.approve_for(&log_path, session_id)?;
        let sandbox = self.sandbox_for(&log_path, session_id)?;
        let exec_sandbox = if self.exec_sandboxes.is_empty() {
            // Tests build runners that never start a child.
            None
        } else {
            Some(self.exec_sandboxes.get(&sandbox).cloned().ok_or_else(|| {
                h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Invalid,
                    format!(
                        "web: session {session_id} runs sandbox {}, which this host cannot enforce",
                        sandbox.as_str()
                    ),
                )
            })?)
        };
        let pack = self
            .env
            .workbenches
            .set()
            .get(&slug)
            .cloned()
            .ok_or_else(|| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!(
                    "web: session {session_id} runs workbench {slug:?}, which this build does not offer"
                ),
            )
        })?;
        // A definition may pin a model. Empty follows the process; the chosen
        // name is part of the host key so a resident host with the old model is
        // rebuilt, not reused.
        let model = pack
            .model
            .clone()
            .filter(|model| !model.trim().is_empty())
            .unwrap_or_else(|| self.current_model());
        let model_epoch = self.model_epoch.load(Ordering::SeqCst);
        let capability_epoch = crate::capabilities_epoch::current();
        let fingerprint = capability_fingerprint(&self.env);
        let mut hosts = self.hosts.lock().expect("web: hosts lock poisoned");
        let now = Instant::now();
        let max = self.env.cfg.web.max_resident_sessions as usize;
        let idle = Duration::from_secs(self.env.cfg.web.resident_idle_secs);
        // Evict before lookup: a host idle past its TTL should be rebuilt even
        // when this session is the one asking, not only when another session
        // happens to arrive. Only hosts whose turn lock is free are candidates.
        let evicted = hosts.evict(now, max, idle, |host| host.try_retire().is_some(), |_| {});
        if evicted > 0 {
            self.host_evictions
                .fetch_add(evicted, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(host) = hosts.get(session_id, now) {
            if host.workbench == slug
                && host.approve == approve
                && host.sandbox == sandbox
                && host.model == model
                && host.model_epoch == model_epoch
                && host.capability_epoch == capability_epoch
                && host.capability_fingerprint == fingerprint
            {
                host.in_flight.fetch_add(1, Ordering::SeqCst);
                *self
                    .agent_cancel
                    .lock()
                    .expect("web: agent_cancel poisoned") = host.cancel.clone();
                return Ok(HostLease { host });
            }
            // The pack, approval mode, model or capability level changed. A
            // resident host holds the tool registry, the system prompt and the
            // approver it was built with, so reusing it would answer with the
            // old decision while the config claimed the new one. Dropping it
            // here also closes its MCP clients and plugins, which is what a
            // rebuild means.
            //
            // A switch that arrives while the old host is serving a turn must
            // not open a second writer on the same log. Keep the old host for
            // that turn; the next call after it becomes idle rebuilds against
            // the new model.
            let can_reuse = match host.try_retire() {
                None => true,
                Some(retired_guard) => {
                    // `try_retire` held the host lock while setting retired
                    // and releasing the lease, so an inbox watcher cannot
                    // start a drain between this decision and cache removal.
                    hosts.remove(session_id);
                    drop(retired_guard);
                    false
                }
            };
            if can_reuse {
                host.in_flight.fetch_add(1, Ordering::SeqCst);
                *self
                    .agent_cancel
                    .lock()
                    .expect("web: agent_cancel poisoned") = host.cancel.clone();
                return Ok(HostLease { host });
            }
        }

        // Claim the session before any host object exists. If another live
        // process owns it, this fails here and no agent, MCP client or plugin
        // is built for a session this process cannot advance.
        let lease = Arc::new(SessionLease::acquire(&self.env.data_dir, session_id)?);
        // Count only after the lease is ours: a refused claim built nothing, and
        // the counter is the witness for "dialled once per session".
        self.host_builds
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);

        let cancel = h_agent_agent::Cancel::default();
        *self
            .agent_cancel
            .lock()
            .expect("web: agent_cancel poisoned") = cancel.clone();

        let log: Arc<dyn EventLog> = Arc::new(ServerLog {
            server: Arc::clone(&self.server),
            session: session_id.to_string(),
            lease: Arc::clone(&lease),
        });

        let approver: Option<Arc<dyn Approver>> = match approve {
            WebApproveMode::Never => None,
            WebApproveMode::Always => Some(Arc::new(RecordingApprover::new(
                Arc::clone(&log),
                session_id.to_string(),
                Arc::new(AlwaysApprover),
                "flag:--approve=always",
                false,
            ))),
            WebApproveMode::Web | WebApproveMode::Auto => Some(Arc::new(
                RecordingApprover::new(
                    Arc::clone(&log),
                    session_id.to_string(),
                    Arc::new(WebApprover {
                        path: log_path.clone(),
                        cancel: cancel.clone(),
                    }),
                    "web",
                    true,
                )
                .with_timeout_ms(APPROVAL_TIMEOUT.as_millis() as u64),
            )),
        };

        // A child approval belongs to the parent's browser card. `Always`
        // reuses the standing grant; `Web` posts a request into the parent
        // session log; `Never` leaves the child fail-closed.
        let child_approver: Option<Arc<dyn Approver>> = match approve {
            WebApproveMode::Never => None,
            WebApproveMode::Always => approver.clone(),
            WebApproveMode::Web | WebApproveMode::Auto => Some(Arc::new(WebChildApprover {
                log: Arc::clone(&log),
                session: session_id.to_string(),
                path: log_path.clone(),
                cancel: cancel.clone(),
            })),
        };
        let auto_review = if approve == WebApproveMode::Auto {
            Some(h_agent_runtime::wiring::auto_review::middleware(
                Arc::clone(&self.provider),
                model.clone(),
                approver.clone(),
            ))
        } else {
            None
        };

        // Claude Code / Codex command hooks configured in the workspace run on the
        // loop's existing seams; a broken config is a note, never a failed turn.
        // Loaded before wiring so delegated children inherit the same lifecycle
        // hooks, then appended to the parent after plugin hooks.
        let external_hooks =
            h_agent_runtime::wiring::external_hooks::load(Path::new(&self.workspace));
        if !external_hooks.notes.is_empty() {
            note_diagnostics(&self.env.data_dir, &external_hooks.notes);
        }
        // A no-tool workbench must not install the executor adapter: its
        // `batch` wrapper would still be advertised as a one-tool schema.
        let tool_less = pack.tools.is_empty();
        let runtime = h_agent_runtime::Runtime::build(
            h_agent_runtime::RuntimeOptions::builder(
                self.env.cfg.as_ref(),
                Arc::clone(&self.provider),
                model.clone(),
                self.env.data_dir.clone(),
                self.workspace.clone(),
                sandbox.as_str(),
            )
            .provider_name(self.provider_name.clone())
            .log(Some(log_path.clone()))
            .remote(self.remote.clone())
            .remote_sandbox(self.remote_sandbox.clone())
            .remote_fs(self.remote_fs.clone())
            .exec_sandbox(exec_sandbox)
            .approver(approver)
            .child_approver(child_approver)
            .middleware(auto_review)
            .mcp_auth(Some(Arc::new(crate::runtime_host::HostMcpAuth)))
            .memory(Some(Arc::new(
                crate::memory_tool::MemoryTool::from_config(
                    self.env.data_dir.clone(),
                    self.env.cfg.as_ref(),
                )
                .with_source_session(session_id),
            )))
            .system(self.env.system.clone())
            .parent_session(session_id.to_string())
            .workbench(Some(&pack))
            .hooks(external_hooks.hooks.clone())
            .tool(
                Arc::new(session_message::SessionMessageTool::new(
                    Arc::clone(&self.server),
                    session_id.to_string(),
                )),
                h_agent_tool::Class::Network,
            )
            .tool(
                Arc::new(crate::officetools::OfficeReadTool),
                h_agent_tool::Class::Read,
            )
            .tool(
                Arc::new(crate::officetools::OfficeWriteTool),
                h_agent_tool::Class::Write,
            )
            .tool(
                Arc::new(crate::officetools::OfficeEditTool),
                h_agent_tool::Class::Write,
            )
            .tool(
                Arc::new(crate::officeexternal::OfficeRenderTool),
                h_agent_tool::Class::Write,
            )
            .tool(
                Arc::new(crate::officeexternal::OfficeRecalculateTool),
                h_agent_tool::Class::Write,
            )
            .asker(Some(Arc::new(WebAsker {
                calls: crate::chat::CallLocator::new(Arc::clone(&log)),
                log: Arc::clone(&log),
                session: session_id.to_string(),
                path: log_path.clone(),
                cancel: cancel.clone(),
            })))
            .build(),
        )
        .map_err(|e| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!("web: wiring: {}", e.message()),
            )
        })?;
        note_diagnostics(&self.env.data_dir, runtime.notes());
        // The catalog must come from the same registry the executor will
        // advertise. A hand-written list would keep naming a tool this platform
        // dropped, and the model would search for something that cannot exist.
        let tool_catalog = runtime.catalog();
        let tools: Option<Arc<dyn h_agent_agent::ToolRunner>> = if tool_less {
            None
        } else {
            // Same runner the CLI builds and the façade hands out: the pack's
            // `search`/`core` and `verify.after_edit` are already in it.
            Some(runtime.runner())
        };

        let slot: Arc<Mutex<Option<TurnContext>>> = Arc::new(Mutex::new(None));
        let delta_slot = Arc::clone(&slot);
        let on_delta: h_agent_agent::DeltaHook = Arc::new(move |turn, step, text| {
            let live = delta_slot.lock().ok().and_then(|guard| guard.clone());
            if let Some(ctx) = live {
                ctx.delta(turn, step, text);
            }
        });
        let reasoning_slot = Arc::clone(&slot);
        let on_reasoning: h_agent_agent::ReasoningHook = Arc::new(move |turn, step, text| {
            let live = reasoning_slot.lock().ok().and_then(|guard| guard.clone());
            if let Some(ctx) = live {
                ctx.reasoning(turn, step, text);
            }
        });
        let steer_slot = Arc::clone(&slot);
        let steering: h_agent_agent::SteeringHook = Arc::new(move || {
            steer_slot
                .lock()
                .ok()
                .and_then(|guard| guard.clone())
                .map(|ctx| ctx.take_steering())
                .unwrap_or_default()
        });

        let mut opts = AgentOptions::new(
            Arc::clone(&self.provider),
            Arc::clone(&log),
            model.clone(),
            session_id.to_string(),
            self.workspace.clone(),
        );
        opts.prompt_recorded = true; // the HTTP layer wrote turn/start + user/message
        opts.tools = tools;
        opts.attachments = Some(crate::attachments::parts_hook_with_remote(
            &self.env.data_dir,
            Some(PathBuf::from(&self.workspace)),
            self.remote_fs
                .clone()
                .map(h_agent_tool::builtin::remote_fs::RemoteFs::new),
        ));
        opts.hidden = Some(Arc::new(crate::context_tools::hidden_hook(&log_path)));
        opts.on_delta = Some(on_delta);
        opts.on_reasoning = Some(on_reasoning);
        opts.steering = Some(steering);
        opts.cancel = cancel.clone();
        // Every production runtime is built through `Runtime::build`, which
        // captures the `[context]`/`[cache]` defaults from the same config and
        // provider label. No second resolution path lives here.
        if !runtime.apply_agent_defaults(&mut opts) {
            return Err(h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                "web: runtime carries no captured defaults",
            ));
        }
        // A level picked in the composer wins over the startup snapshot of
        // `config.json`. The chip writes both, but only this copy is live: the
        // file is not re-read until the next restart.
        let effort = self
            .effort
            .lock()
            .expect("web: effort lock poisoned")
            .trim()
            .to_string();
        if !effort.is_empty() {
            opts.reasoning_effort = Some(effort);
        }
        opts.dispatch = crate::telemetry::dispatch(session_id, &model, &self.provider_name);
        // The web surface sent no system prompt at all before workbenches existed;
        // the pack's body is the first one it sends. `system_for` keeps any base
        // prompt below a separator so neither half can be read as the other.
        // A conversation pack has no runner; listing native tools it cannot
        // load would spend prefix on names that can only return an error.
        let tooling = opts.tools.is_some();
        let catalog: &[h_agent_llm::ToolSpec] = if tooling { &tool_catalog } else { &[] };
        opts.system = crate::memory_prompt::system_with_memory_query_and_tools_with(
            Some(&pack),
            &self.env.system,
            &self.env.data_dir,
            &self.workspace,
            "",
            catalog,
            crate::memory_prompt::PromptFlags {
                tooling,
                progress_updates: self.env.cfg.context.progress_updates,
                ptc_root: runtime.ptc_root(),
            },
        );
        if !runtime.plugin_prompt().trim().is_empty() {
            opts.system.push_str("\n\n");
            opts.system.push_str(runtime.plugin_prompt());
        }
        opts.workbench = slug.clone();
        // External hooks were loaded before wiring so children inherited them;
        // Host::from_runtime appends this set after plugin hooks.
        opts.hooks.extend(&external_hooks.hooks);

        let host = match h_agent_runtime::Host::from_runtime_without_default_runner(runtime, opts) {
            Ok(host) => host,
            Err(e) => {
                return Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Invalid,
                    format!("web: host: {}", e.message()),
                ))
            }
        };
        let host = Arc::new(ResidentHost {
            inner: host,
            cancel,
            slot,
            lease,
            lock: Mutex::new(()),
            workbench: slug,
            approve,
            sandbox,
            model: model.clone(),
            model_epoch,
            capability_epoch,
            capability_fingerprint: fingerprint,
            memory_extract: crate::memory_extract::MemoryExtractor::from_config(
                Arc::clone(&self.provider),
                model.clone(),
                self.env.data_dir.clone(),
                self.workspace.clone(),
                self.env.cfg.as_ref(),
            )
            .map(|extractor| extractor.with_source_session(session_id)),
            titles: self.env.cfg.session.titles,
            title_refresh: self.env.cfg.session.title_refresh,
            in_flight: AtomicUsize::new(0),
            has_turned: std::sync::atomic::AtomicBool::new(false),
            retired: std::sync::atomic::AtomicBool::new(false),
        });
        host.start_inbox_watcher(self.env.data_dir.clone());
        hosts.insert(session_id.to_string(), Arc::clone(&host), now);
        host.in_flight.fetch_add(1, Ordering::SeqCst);
        let evicted = hosts.evict(now, max, idle, |host| host.try_retire().is_some(), |_| {});
        if evicted > 0 {
            self.host_evictions
                .fetch_add(evicted, std::sync::atomic::Ordering::SeqCst);
        }
        if hosts.len() > max && max > 0 {
            note_diagnostics(
                &self.env.data_dir,
                &[format!(
                    "resident hosts: {} live hosts exceed max {} because every candidate is serving a turn",
                    hosts.len(),
                    max
                )],
            );
        }
        Ok(HostLease { host })
    }
}

impl TurnRunner for WebRunner {
    fn run_turn(&self, ctx: &TurnContext, session_id: &str, text: &str) -> Result<()> {
        // The lease comes before compaction, not after. Compaction appends a
        // summary; a process that does not own the session must not get that
        // far. Building the host is also what fails fast when another live
        // process already owns this session.
        let host = self.host_for(session_id)?;
        host.lease.ensure_current()?;
        // Compaction happens at the top of the turn, before the loop reads the log,
        // which means it can never cut into the prompt the user is waiting on: the
        // HTTP layer already wrote turn/start + user/message, so those records are
        // the open tail the planner keeps. The cost is that this turn still sends
        // the long history once; the next one does not.
        let _ = self.compact(session_id);
        // Plan mode is a property of this turn, so it is set from the context on
        // every turn rather than left on the agent: a host is resident across
        // turns, and a flag nobody clears is a session stuck unable to write.
        host.agent().set_plan_mode(ctx.plan);
        host.turn(ctx, &self.env.data_dir, text);
        Ok(())
    }

    fn cancel(&self) -> Result<()> {
        if let Ok(guard) = self.agent_cancel.lock() {
            guard.cancel_with(h_agent_agent::Cause::User);
        }
        Ok(())
    }

    fn compact(&self, session_id: &str) -> Result<bool> {
        // Compaction appends a summary, so it is a write: a process that does
        // not own this session must not get that far.
        let host = self.host_for(session_id)?;
        host.lease.ensure_current()?;
        WebRunner::compact(self, session_id)
    }

    fn wake_inbox(&self, session_id: &str) -> Result<()> {
        // Building (or fetching) the host starts its watcher. Marking it as
        // having served a turn arms the watcher without pretending a direct
        // turn ran: the durable `agent/inbox` row the HTTP layer appended is
        // the only prompt, so the claim/write path stays the resident one.
        let host = self.host_for(session_id)?;
        host.lease.ensure_current()?;
        host.has_turned.store(true, Ordering::Release);
        Ok(())
    }

    fn regenerate_title(&self, session_id: &str) -> Result<(String, u64)> {
        let host = self.host_for(session_id)?;
        host.lease.ensure_current()?;
        let _turn_guard = host.lock.lock().expect("web: host lock poisoned");
        let report = host.agent().regenerate_title(None).map_err(|error| {
            h_agent_core::Error::new(h_agent_core::ErrorKind::Invalid, error.message())
        })?;
        let title = report.title.ok_or_else(|| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                "the model returned no title",
            )
        })?;
        Ok((title, report.titled.unwrap_or(0)))
    }
}

/// Appends the tool-wiring diagnostics to `<data_dir>/web.log`.
///
/// A skipped MCP server, a skills root that does not exist, a child process
/// that complained: all of it is the operator's business, and none of it may
/// cost a turn. Writing that to stderr from the turn thread is a trap — stderr
/// is a pipe whenever a harness, a CI job or `2>file` owns it, and a pipe whose
/// reader has stopped reading blocks the writer, which here is the turn the
/// client is waiting on. A file has no such back-pressure.
pub(super) fn note_diagnostics(data_dir: &Path, notes: &[String]) {
    if notes.is_empty() {
        return;
    }
    let path = data_dir.join("web.log");
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        // Nowhere to write is not a reason to fail a turn; the notes are
        // diagnostics, not results.
        return;
    };
    for note in notes {
        let _ = writeln!(file, "h-agent web: {note}");
    }
}

pub(super) fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}
