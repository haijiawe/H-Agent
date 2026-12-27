//! 记忆库：跨会话、只追加的一行行「值得记住的事」。
//!
//! 为什么它不住在会话日志里：AGENTS.md 法则 1 说事件日志是唯一的真相，而记忆是
//! **跨会话**的。写进某一份 `<id>.jsonl` 会让「换个会话就忘光」，删掉那条会话时
//! 还会顺手删掉别人的经验。所以它有自己的文件、自己的 seq 计数器，规则照抄
//! `docs/contracts/events-v1.md` 的 §3（不变式）与 §5（只追加）。
//!
//! 三条由此推出的规矩，缺一条这份存储就不可信：
//!
//! 1. **只追加，忘记也是一行。** `forget` 追加的是 `{"forget":"<id>"}`，不是把旧行
//!    抹掉。重写整个文件意味着一次崩溃能吃掉全部记忆，而用户有权重启；也只有
//!    只追加，「第 N 行是什么」才永远说得清。
//! 2. **seq 从 1 开始、稠密、递增。** 折叠时按位置校验，跳号即损坏。补一个 seq 会
//!    让两行争夺同一个位置，而读者没有第三个来源来仲裁。
//! 3. **读不懂就是错误，绝不是空列表。** 空列表必须只意味着「什么都没存过」。一个
//!    吞掉解析错误的读取器会让损坏的记忆看起来像刚装好的记忆，操作者永远查不出来
//!    —— 这正是法则 3 说的 fail closed。
//!
//! 写入顺序是「先算 seq、再写一行、再 sync_all」，与 `crates/session/src/log/store.rs:115`
//! 的会话日志一致：报告成功之前，字节已经在盘上。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use h_agent_core::new_id;
use h_agent_protocol::{
    memory_scope, MemoryEntry, MemoryForgetRow, MemoryKind, MemoryList, MemoryPurgeReport,
    MemoryRecord, MemoryRecordState, MemoryReview,
};
use serde::{Deserialize, Serialize};

/// 这份文件的版本。法则 2：未知的**版本**是错误，未知的**成员**是数据。
const VERSION: u8 = 1;
/// 目 录名来自 `server::MEMORY_DIR`，不在这里再写一遍：两份常量各自漂移，路由就会
/// 读一个没人写的目录，而空列表看着完全合理。
use crate::server::{workspace_key, MEMORY_DIR};

const FILE: &str = "memory.jsonl";

/// 读取或追加为什么失败。每一个都对应一句能让人行动的话，没有一个能退化成空列表。
#[derive(Debug)]
pub enum Problem {
    /// 磁盘、权限、句柄。文件在不在都可能是它。
    Io(String),
    /// 文件在，但字节不是这份契约的形状（含不认识的 `v`、跳号的 `seq`、中间的坏行）。
    Corrupt(String),
    /// 要忘记的 id 不在活着的集合里：调用方在忘一件不存在的事。
    Unknown(String),
    /// 请求本身不成立（空白正文、缺 workspace）。对应 HTTP 422，且**不追加任何字节**。
    Invalid(String),
    /// 我们自己编不出这一行（没有熵、JSON 编不出来）。写不进去就是 500。
    Encode(String),
}

/// 一行落在盘上的记录。entry 行有 `text`，forget 行有 `forget`，两者不同时出现。
///
/// 字段顺序就是 JSON 的键顺序，所以一个 entry 行是
/// `{"v":1,"seq":1,"id":"...","ts":...:,"scope":"global","workspace":"","text":"..."}`，
/// 一个 forget 行把末尾换成 `"forget":"<entry id>"`。近义归并写入的新 entry 还会在
/// `text` 后带上 `supersedes`，指向被它替换掉的旧 id；旧行仍在盘上，随后追加 forget。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Row {
    v: u8,
    seq: u64,
    id: String,
    ts: i64,
    scope: String,
    #[serde(default)]
    workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    supersedes: Option<String>,
    /// Where the fact came from. Optional because every row written before this
    /// field existed is still valid: a missing source is "unknown", not "none".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_session: Option<String>,
    /// 0-100. Integer so the line survives a round-trip unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confidence: Option<u8>,
    /// Unix ms after which the entry is no longer live; absent means forever.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<i64>,
    /// Only `todo` is written; ordinary facts omit the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<MemoryKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forget: Option<String>,
}

/// The longest accepted TTL: one year. Expiry is advisory to the store
/// (rows stay on disk for explainability) but decisive for recall.
pub const MAX_TTL_SECONDS: u64 = 31_536_000;

fn real_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn is_expired(row: &Row, now_ms: i64) -> bool {
    row.expires_at
        .is_some_and(|expires_at| expires_at <= now_ms)
}

fn checked_expiry(now_ms: i64, ttl_seconds: Option<u64>) -> Result<Option<i64>, Problem> {
    let Some(ttl) = ttl_seconds else {
        return Ok(None);
    };
    if ttl == 0 || ttl > MAX_TTL_SECONDS {
        return Err(Problem::Invalid(format!(
            "ttlSeconds must be between 1 and {MAX_TTL_SECONDS}"
        )));
    }
    let millis = i64::try_from(ttl)
        .ok()
        .and_then(|seconds| seconds.checked_mul(1000))
        .ok_or_else(|| Problem::Invalid("ttlSeconds is too large".to_string()))?;
    now_ms
        .checked_add(millis)
        .map(Some)
        .ok_or_else(|| Problem::Invalid("ttlSeconds overflows the timestamp".to_string()))
}

// 记忆的比较键与会话层共用一条（`crate::server::workspace_key`）：两处各写一份，
// 迟早会出现「记忆认得出、会话认不出」的分裂。

/// `<dataDir>/memory/memory.jsonl`。这条路径是这份存储唯一的约定。
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(MEMORY_DIR).join(FILE)
}

/// `remember`/`forget` 的跨进程写锁。读—分配 seq—追加必须是一个临界区，否则两个
/// 进程会各自看到同一个 `last_seq`，写出两条 seq 相同的行，而 `read_rows` 会把
/// 整份文件判成损坏。锁文件与 session 日志的 sidecar 一样放在 `locks/` 下，不污染
/// 记忆目录本身。
struct WriteLock(File);

impl Drop for WriteLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn lock_for_write(data_dir: &Path) -> Result<WriteLock, Problem> {
    let dir = data_dir.join("locks");
    fs::create_dir_all(&dir).map_err(|error| Problem::Io(format!("{}: {error}", dir.display())))?;
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.join(format!("{FILE}.lock")))
        .map_err(|error| Problem::Io(format!("{FILE}.lock: {error}")))?;
    file.lock()
        .map_err(|error| Problem::Io(format!("{FILE}.lock: {error}")))?;
    Ok(WriteLock(file))
}

/// Fold the log into current, corrected and forgotten records for one
/// scope/workspace. Scope filtering is identical to [`report`], so another
/// workspace never inherits either current entries or their history.
pub fn review(data_dir: &Path, scope: &str, workspace: &str) -> Result<MemoryReview, Problem> {
    review_at(data_dir, scope, workspace, real_now_ms())
}

/// Deterministic form of [`review`] for tests and callers that already hold a
/// clock reading: entries whose `expiresAt <= now_ms` are history, not current.
pub fn review_at(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    now_ms: i64,
) -> Result<MemoryReview, Problem> {
    let scope = check_scope(scope)?;
    let wanted = workspace_key(workspace);
    if scope == memory_scope::SESSION && wanted.trim().is_empty() {
        return Err(Problem::Invalid(
            "a session-scoped memory needs a session id".to_string(),
        ));
    }
    let file = path(data_dir);
    let (rows, _) = read_rows(&file)?;
    let (current, history) = review_rows(&rows, scope, &wanted, now_ms);
    Ok(MemoryReview {
        scope: scope.to_string(),
        workspace: if scope == memory_scope::GLOBAL {
            String::new()
        } else {
            wanted
        },
        current,
        history,
        path: file.display().to_string(),
    })
}

fn review_rows(
    rows: &[Row],
    scope: &str,
    wanted: &str,
    now_ms: i64,
) -> (Vec<MemoryRecord>, Vec<MemoryRecord>) {
    use std::collections::{HashMap, HashSet};

    let live = fold_at(rows.to_vec(), now_ms);
    let live_ids: HashSet<&str> = live.iter().map(|row| row.id.as_str()).collect();

    let mut successors: HashMap<&str, &Row> = HashMap::new();
    let mut forgotten: HashMap<&str, i64> = HashMap::new();
    for row in rows {
        if let Some(old_id) = row.supersedes.as_deref() {
            successors
                .entry(old_id)
                .and_modify(|current| {
                    if row.seq < current.seq {
                        *current = row;
                    }
                })
                .or_insert(row);
        }
        if let Some(target) = row.forget.as_deref() {
            forgotten.entry(target).or_insert(row.ts);
        }
    }

    let mut current = Vec::new();
    let mut history = Vec::new();
    for row in rows {
        if row.forget.is_some() || row.text.is_none() {
            continue;
        }
        if row.scope != scope {
            continue;
        }
        if scope != memory_scope::GLOBAL && workspace_key(&row.workspace) != wanted {
            continue;
        }
        let entry = entry_from_row(row);
        let record = if let Some(next) = successors.get(row.id.as_str()) {
            MemoryRecord {
                entry,
                state: MemoryRecordState::Corrected,
                superseded_by: Some(next.id.clone()),
                forgotten_at: None,
                expired_at: None,
                detail: format!(
                    "historical evidence corrected by {} (seq {})",
                    next.id, next.seq
                ),
            }
        } else if live_ids.contains(row.id.as_str()) {
            MemoryRecord {
                entry,
                state: MemoryRecordState::Current,
                superseded_by: None,
                forgotten_at: None,
                expired_at: None,
                detail: format!("current {scope} memory"),
            }
        } else if let Some(at) = row.expires_at.filter(|at| *at <= now_ms) {
            MemoryRecord {
                entry,
                state: MemoryRecordState::Expired,
                superseded_by: None,
                forgotten_at: None,
                expired_at: Some(at),
                detail: format!("expired at {at}"),
            }
        } else {
            let at = forgotten.get(row.id.as_str()).copied();
            MemoryRecord {
                entry,
                state: MemoryRecordState::Forgotten,
                superseded_by: None,
                forgotten_at: at,
                expired_at: None,
                detail: match at {
                    Some(ts) => format!("historical evidence forgotten at {ts}"),
                    None => "historical evidence not in the current set".to_string(),
                },
            }
        };
        if record.state == MemoryRecordState::Current {
            current.push(record);
        } else {
            history.push(record);
        }
    }
    current.sort_by_key(|record| record.entry.seq);
    history.sort_by_key(|record| record.entry.seq);
    (current, history)
}

/// 折出活着且匹配 `scope`/`workspace` 的条目。
///
/// 文件不存在是**事实**（还什么都没存过），返回空列表；其余任何失败都是 `Problem`。
/// 读取器不会把「读坏了」说成「是空的」。
pub fn report(data_dir: &Path, scope: &str, workspace: &str) -> Result<MemoryList, Problem> {
    report_at(data_dir, scope, workspace, real_now_ms())
}

/// Deterministic form of [`report`]: entries whose `expiresAt <= now_ms` are
/// omitted from the live list even though their rows remain on disk.
pub fn report_at(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    now_ms: i64,
) -> Result<MemoryList, Problem> {
    let scope = check_scope(scope)?;
    let wanted = workspace_key(workspace);
    if scope == memory_scope::SESSION && wanted.trim().is_empty() {
        return Err(Problem::Invalid(
            "a session-scoped memory needs a session id".to_string(),
        ));
    }
    let file = path(data_dir);
    let (rows, _) = read_rows(&file)?;
    let live = fold_at(rows, now_ms);
    let entries = live
        .into_iter()
        .filter(|row| {
            // 比较归一化后的键，不是原样的字符串：同一个目录的两种写法必须命中同一条。
            row.scope == scope
                && (scope == memory_scope::GLOBAL || workspace_key(&row.workspace) == wanted)
        })
        .map(|row| MemoryEntry {
            v: VERSION,
            seq: row.seq,
            id: row.id,
            ts: row.ts,
            scope: row.scope,
            workspace: row.workspace,
            text: row.text.unwrap_or_default(),
            supersedes: row.supersedes,
            source_session: row.source_session,
            confidence: row.confidence,
            expires_at: row.expires_at,
            kind: row.kind,
        })
        .collect();
    Ok(MemoryList {
        entries,
        path: file.display().to_string(),
    })
}

/// 一条被整理掉的旧记忆，以及它让位给谁。给预览和 CLI 用，不是存储行。
pub use h_agent_protocol::ForgottenMemory;

/// `compact` 的结果。`dryRun` 为真时 `forgotten` 只是将要忘记的东西，
/// 文件一行都没有动；为假时那些 forget 行已经落盘。
///
/// 形状由 `h-agent-protocol` 持有，HTTP 与 CLI 才不会对同一个答案有两种拼法。
pub use h_agent_protocol::MemoryCompactReport as CompactReport;

/// global 没有工作区；project 必须有工作区、session 必须有会话 id，且都存比较键。
/// `remember` 与 `compact`
/// 共用这一个入口，两个写路径才不会对「同一个项目」有两种理解。
fn normalized_workspace(scope: &str, workspace: &str) -> Result<String, Problem> {
    if scope == memory_scope::GLOBAL {
        return Ok(String::new());
    }
    let trimmed = workspace.trim();
    if trimmed.is_empty() {
        let needed = if scope == memory_scope::SESSION {
            "a session-scoped memory needs a session id"
        } else {
            "a project-scoped memory needs a workspace"
        };
        return Err(Problem::Invalid(needed.to_string()));
    }
    Ok(workspace_key(trimmed))
}

/// 追加一条 entry；同一 scope/workspace 里已有相同正文的活条目时返回它，不追加第二行。
/// 近义归并也发生在这里：归一化后相同、或旧条目包含新条目，视为同一条，直接返回旧条目；
/// 新条目更具体、或只是替换了一个值（例如同一个路径、不同的值），则写入新条目、追加
/// 一行 forget 旧条目，并在新行上留下 `supersedes`。这样「新事实覆盖旧事实」是一个
/// 可解释的追加序列，而不是把旧行改写掉。
///
/// 校验在写之前：空白正文、project 却没说 workspace，都是 422 且**一行都不写**。
/// 一个「先写再校验」的实现，会让被拒绝的请求在日志里留下证据，之后没法解释。
/// Optional facts about where a memory came from. Both fields are absent by
/// default: the store never invents a session id or a confidence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    pub source_session: Option<String>,
    pub confidence: Option<u8>,
    /// `None` or `Fact` stores an ordinary fact; `Todo` marks an unfinished item.
    pub kind: Option<MemoryKind>,
}

impl Provenance {
    fn checked(self) -> Result<Self, Problem> {
        let source_session = self
            .source_session
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if let Some(source) = source_session.as_deref() {
            if source.chars().count() > 128 {
                return Err(Problem::Invalid(
                    "sourceSession must be at most 128 characters".to_string(),
                ));
            }
        }
        if let Some(confidence) = self.confidence {
            if confidence > 100 {
                return Err(Problem::Invalid(
                    "confidence must be between 0 and 100".to_string(),
                ));
            }
        }
        Ok(Self {
            source_session,
            confidence: self.confidence,
            kind: self.kind.filter(|kind| *kind != MemoryKind::Fact),
        })
    }
}

/// Append a memory without provenance. This is the compatibility path for
/// callers that have no session context; the row simply records that the source
/// is unknown.
pub fn remember(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    text: &str,
    now_ms: i64,
) -> Result<MemoryEntry, Problem> {
    remember_with_provenance(
        data_dir,
        scope,
        workspace,
        text,
        now_ms,
        &Provenance::default(),
    )
}

/// Append a memory together with the session that stated it. A repeated fact
/// returns the existing row unchanged: a later session does not overwrite the
/// provenance of the first writer.
pub fn remember_with_provenance(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    text: &str,
    now_ms: i64,
    provenance: &Provenance,
) -> Result<MemoryEntry, Problem> {
    remember_with_expiry(data_dir, scope, workspace, text, now_ms, provenance, None)
}

/// Append a memory with optional provenance and optional lifetime. A TTL is
/// validated before any byte is written; the computed `expiresAt` is stored on
/// the row, and from that instant on the entry is excluded from recall, review
/// current and dedup/replacement candidates (the row stays for explainability).
pub fn remember_with_expiry(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    text: &str,
    now_ms: i64,
    provenance: &Provenance,
    ttl_seconds: Option<u64>,
) -> Result<MemoryEntry, Problem> {
    let scope = check_scope(scope)?;
    if text.trim().is_empty() {
        return Err(Problem::Invalid("text is required".to_string()));
    }
    let provenance = provenance.clone().checked()?;
    let expires_at = checked_expiry(now_ms, ttl_seconds)?;
    // global 作用域没有工作区：强行留一个 workspace 会让折叠出两个「同一个 global」。
    let workspace = normalized_workspace(scope, workspace)?;
    let file = path(data_dir);
    let _lock = lock_for_write(data_dir)?;
    let (rows, last_seq) = read_rows(&file)?;
    let live = fold_at(rows, now_ms);
    let incoming_key = comparison_key(text);
    // A one-character key is too broad to prove two facts are the same.
    let comparable = incoming_key.chars().count() >= 2;

    // A repeated `remember` for the same live scope/workspace/text is a no-op.
    // A short form of an existing, more detailed fact is also a no-op: erasing
    // detail is not a merge. Prefer an exact key over a broader entry.
    if comparable {
        let same: Option<&Row> = live
            .iter()
            .filter(|row| row.scope == scope && row.workspace == workspace)
            .find(|row| {
                row.text
                    .as_deref()
                    .is_some_and(|old| comparison_key(old) == incoming_key)
            })
            .or_else(|| {
                live.iter().rev().find(|row| {
                    row.scope == scope
                        && row.workspace == workspace
                        && row.text.as_deref().is_some_and(|old| {
                            let old = comparison_key(old);
                            !old.is_empty() && old.contains(&incoming_key)
                        })
                })
            });
        if let Some(existing) = same {
            settle_supersedes(&file, &live, last_seq, existing, now_ms)?;
            return Ok(entry_from_row(existing));
        }
    }

    // The new text is at least as specific as an existing entry, or it
    // changes a single value inside the same frame. The newest statement wins;
    // `supersedes` names what it replaced so the UI can explain the gap.
    let replacement: Option<&Row> = if !comparable {
        None
    } else {
        live.iter()
            .filter(|row| row.scope == scope && row.workspace == workspace)
            .filter_map(|row| {
                let old = comparison_key(row.text.as_deref().unwrap_or_default());
                if old.is_empty() {
                    return None;
                }
                let score = replacement_score(&old, &incoming_key)?;
                Some((row, score))
            })
            .max_by(|(_, left), (_, right)| {
                left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(row, _)| row)
    };

    let supersedes = replacement.map(|row| row.id.clone());
    let row = Row {
        v: VERSION,
        seq: last_seq + 1,
        id: new_id().map_err(|error| Problem::Encode(error.to_string()))?,
        ts: now_ms,
        scope: scope.to_string(),
        workspace: workspace.clone(),
        text: Some(text.to_string()),
        supersedes: supersedes.clone(),
        source_session: provenance.source_session,
        confidence: provenance.confidence,
        expires_at,
        kind: provenance.kind,
        forget: None,
    };
    append_row(&file, &row)?;
    if let Some(old_id) = supersedes.as_deref() {
        if let Some(old) = live.iter().find(|old| old.id == old_id) {
            // New row first, forget row second. A crash in between leaves both
            // live; the next identical remember settles the pending supersede.
            append_forget(&file, row.seq + 1, old, old_id, now_ms)?;
        }
    }
    Ok(entry_from_row(&row))
}

/// 只留下这个 scope/workspace 的活条目。compact 的作用域边界必须和
/// `report` 一样，不能整理到另一个项目或另一边去。
fn live_in_scope(live: Vec<Row>, scope: &str, workspace: &str) -> Vec<Row> {
    live.into_iter()
        .filter(|row| {
            row.scope == scope
                && (scope == memory_scope::GLOBAL || workspace_key(&row.workspace) == workspace)
        })
        .collect()
}

/// 两条活记忆是否在说同一件事。这是写入时近义规则的**对称**版本：
/// 短版本、长版本、高重叠改写、同框架换值都算同一簇；只共享一个
/// 常见词（read AGENTS.md / read README.md）不算。
fn same_fact(left: &str, right: &str) -> bool {
    let left = comparison_key(left);
    let right = comparison_key(right);
    if left == right {
        return true;
    }
    if left.chars().count() < 2 || right.chars().count() < 2 {
        return false;
    }
    if left.contains(&right) || right.contains(&left) {
        return true;
    }
    replacement_score(&left, &right).is_some() || replacement_score(&right, &left).is_some()
}

/// 一簇里留哪一条：默认留最新的（新值赢）；但如果更新的一条只是旧条目的
/// 短版本，旧条目的细节不能被擦掉。这个规则和 `remember` 的“短版本不覆盖
/// 详细版本”一致，整理才不会把用户刚写下的更正误删。
fn pick_winner(cluster: &[Row]) -> usize {
    let mut newest = 0;
    for (index, row) in cluster.iter().enumerate() {
        if row.seq > cluster[newest].seq {
            newest = index;
        }
    }
    let mut winner = newest;
    let mut winner_key = comparison_key(cluster[newest].text.as_deref().unwrap_or(""));
    for (index, row) in cluster.iter().enumerate() {
        if row.seq >= cluster[newest].seq {
            continue;
        }
        let key = comparison_key(row.text.as_deref().unwrap_or(""));
        if key.chars().count() > winner_key.chars().count() && key.contains(&winner_key) {
            winner = index;
            winner_key = key;
        }
    }
    winner
}

fn compact_plan(live: Vec<Row>) -> (Vec<Row>, Vec<ForgottenMemory>) {
    let mut clusters: Vec<Vec<Row>> = Vec::new();
    for row in live {
        let text = row.text.as_deref().unwrap_or("");
        match clusters.iter_mut().find(|cluster| {
            cluster
                .iter()
                .any(|member| same_fact(member.text.as_deref().unwrap_or(""), text))
        }) {
            Some(cluster) => cluster.push(row),
            None => clusters.push(vec![row]),
        }
    }

    let mut kept = Vec::with_capacity(clusters.len());
    let mut forgotten = Vec::new();
    for cluster in clusters {
        let winner = pick_winner(&cluster);
        let kept_row = &cluster[winner];
        let kept_text = kept_row.text.clone().unwrap_or_default();
        for (index, row) in cluster.iter().enumerate() {
            if index == winner {
                continue;
            }
            forgotten.push(ForgottenMemory {
                id: row.id.clone(),
                seq: row.seq,
                text: row.text.clone().unwrap_or_default(),
                kept_id: kept_row.id.clone(),
                kept_seq: kept_row.seq,
                kept_text: kept_text.clone(),
            });
        }
        kept.push(kept_row.clone());
    }
    kept.sort_by_key(|row| row.seq);
    forgotten.sort_by_key(|row| row.seq);
    (kept, forgotten)
}

/// 整理历史重复：同一 scope/workspace 里，同一件事只留一条活条目，其余追加
/// forget 行。它是只追加的：不重写旧行、不删除任何字节；`dry_run` 时连锁文件
/// 和目录都不创建，只回答“会忘记哪些”。
///
/// 整理不是 `remember` 的自动行为：它一次可能让多条历史记忆退场，所以必须由
/// 用户显式触发，并且先能看见预览。
pub fn compact(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    dry_run: bool,
    now_ms: i64,
) -> Result<CompactReport, Problem> {
    let scope = check_scope(scope)?;
    let workspace = normalized_workspace(scope, workspace)?;
    let file = path(data_dir);
    let (rows, _) = read_rows(&file)?;
    let live = live_in_scope(fold_at(rows, now_ms), scope, &workspace);
    let (kept, forgotten) = compact_plan(live.clone());
    let preview = CompactReport {
        dry_run,
        considered: live.len(),
        kept: kept.len(),
        forgotten,
        path: file.display().to_string(),
    };
    if dry_run || preview.forgotten.is_empty() {
        return Ok(preview);
    }

    // 预览和落盘之间可能有人写了新记忆；锁内重新读一遍，按同一份活条目重算。
    // 只追加 forget 行，所以中途崩溃最多留下还没整理完的重复，下一次再整理。
    let _lock = lock_for_write(data_dir)?;
    let (rows, last_seq) = read_rows(&file)?;
    let live = live_in_scope(fold_at(rows, now_ms), scope, &workspace);
    let (kept, forgotten) = compact_plan(live.clone());
    for (offset, item) in forgotten.iter().enumerate() {
        let target = live.iter().find(|row| row.id == item.id).ok_or_else(|| {
            Problem::Corrupt(format!(
                "compact planned to forget {}, but it is not live",
                item.id
            ))
        })?;
        append_forget(
            &file,
            last_seq + 1 + offset as u64,
            target,
            &item.id,
            now_ms,
        )?;
    }
    Ok(CompactReport {
        dry_run: false,
        considered: live.len(),
        kept: kept.len(),
        forgotten,
        path: file.display().to_string(),
    })
}

/// Physically purge dead memory rows. Unlike `forget`/`compact` (which only
/// append), this is an explicit destructive rewrite: forgotten and expired
/// entries in one scope/workspace, together with their forget marker rows, are
/// removed from the JSONL file. Corrected/current entries stay, and the kept
/// rows are renumbered into a dense `seq` sequence so the log stays readable.
/// `dry_run` previews the counts and writes nothing.
pub fn purge(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    dry_run: bool,
) -> Result<MemoryPurgeReport, Problem> {
    purge_at(data_dir, scope, workspace, dry_run, real_now_ms())
}

pub fn purge_at(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    dry_run: bool,
    now_ms: i64,
) -> Result<MemoryPurgeReport, Problem> {
    let scope = check_scope(scope)?;
    let workspace = normalized_workspace(scope, workspace)?;
    let file = path(data_dir);
    let (rows, _) = read_rows(&file)?;
    let total = rows.len();
    let (kept, removed) = purge_plan(rows, scope, &workspace, now_ms);
    let report = MemoryPurgeReport {
        scope: scope.to_string(),
        workspace: workspace.clone(),
        dry_run,
        removed,
        rows_removed: total - kept.len(),
        kept: kept.len(),
        path: file.display().to_string(),
    };
    if dry_run || removed == 0 {
        return Ok(report);
    }

    // A writer may have appended between the preview and this rewrite; re-read
    // under the same cross-process lock every remember/forget/compact takes.
    let _lock = lock_for_write(data_dir)?;
    let (rows, _) = read_rows(&file)?;
    let total = rows.len();
    let (mut kept, removed) = purge_plan(rows, scope, &workspace, now_ms);
    if removed == 0 {
        return Ok(MemoryPurgeReport {
            dry_run: false,
            ..report
        });
    }
    rewrite_rows(&file, &mut kept)?;
    Ok(MemoryPurgeReport {
        scope: scope.to_string(),
        workspace,
        dry_run: false,
        removed,
        rows_removed: total - kept.len(),
        kept: kept.len(),
        path: file.display().to_string(),
    })
}

/// Rows to erase for one scope/workspace: every row whose entry id folded to
/// `Forgotten` or `Expired`, plus forget marker rows that target those ids.
fn purge_plan(rows: Vec<Row>, scope: &str, workspace: &str, now_ms: i64) -> (Vec<Row>, usize) {
    use std::collections::HashSet;

    let (_, history) = review_rows(&rows, scope, workspace, now_ms);
    let dead: HashSet<String> = history
        .into_iter()
        .filter(|record| {
            matches!(
                record.state,
                MemoryRecordState::Forgotten | MemoryRecordState::Expired
            )
        })
        .map(|record| record.entry.id)
        .collect();
    let removed = dead.len();
    let kept = rows
        .into_iter()
        .filter(|row| match row.forget.as_deref() {
            Some(target) => !dead.contains(target),
            None => !dead.contains(&row.id),
        })
        .collect();
    (kept, removed)
}

/// Replace the memory file with `rows`, renumbered densely from 1. Writes a
/// sibling temp file, fsyncs it, then renames over the original so a crash
/// never leaves a half-written log in place.
fn rewrite_rows(file: &Path, rows: &mut [Row]) -> Result<(), Problem> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Problem::Io(format!("{}: {error}", parent.display())))?;
    }
    let mut bytes = Vec::new();
    for (index, row) in rows.iter_mut().enumerate() {
        row.seq = index as u64 + 1;
        let line =
            serde_json::to_string(row).map_err(|error| Problem::Encode(error.to_string()))?;
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
    }
    let temp = file.with_extension("jsonl.tmp");
    let write = || -> io::Result<()> {
        let mut handle = File::create(&temp)?;
        handle.write_all(&bytes)?;
        handle.flush()?;
        handle.sync_all()
    };
    if let Err(error) = write() {
        let _ = fs::remove_file(&temp);
        return Err(Problem::Io(format!("{}: {error}", temp.display())));
    }
    if let Err(error) = fs::rename(&temp, file) {
        let _ = fs::remove_file(&temp);
        return Err(Problem::Io(format!("{}: {error}", file.display())));
    }
    Ok(())
}

/// Pending supersedes are settled on the next identical remember. This is what
/// makes the two-row write recoverable after a crash between the entry and its
/// forget row.
fn settle_supersedes(
    file: &Path,
    live: &[Row],
    last_seq: u64,
    existing: &Row,
    now_ms: i64,
) -> Result<(), Problem> {
    let Some(old_id) = existing.supersedes.as_deref() else {
        return Ok(());
    };
    let Some(old) = live.iter().find(|row| row.id == old_id) else {
        return Ok(());
    };
    append_forget(file, last_seq + 1, old, old_id, now_ms)
}

fn append_forget(
    file: &Path,
    seq: u64,
    target: &Row,
    target_id: &str,
    now_ms: i64,
) -> Result<(), Problem> {
    let row = Row {
        v: VERSION,
        seq,
        id: new_id().map_err(|error| Problem::Encode(error.to_string()))?,
        ts: now_ms,
        scope: target.scope.clone(),
        workspace: target.workspace.clone(),
        text: None,
        supersedes: None,
        source_session: None,
        confidence: None,
        expires_at: None,
        kind: None,
        forget: Some(target_id.to_string()),
    };
    append_row(file, &row)
}

fn entry_from_row(row: &Row) -> MemoryEntry {
    MemoryEntry {
        v: VERSION,
        seq: row.seq,
        id: row.id.clone(),
        ts: row.ts,
        scope: row.scope.clone(),
        workspace: row.workspace.clone(),
        text: row.text.clone().unwrap_or_default(),
        supersedes: row.supersedes.clone(),
        source_session: row.source_session.clone(),
        confidence: row.confidence,
        expires_at: row.expires_at,
        kind: row.kind,
    }
}

/// Chinese filler that changes wording without changing the fact. These are
/// removed as substrings because CJK text has no word boundaries.
const CJK_FILLER: &[&str] = &[
    "一律", "使用", "请", "记住", "的", "了", "是", "在", "和", "与", "把", "给", "用",
];
/// English filler is removed per token, never as a substring: replacing "a"
/// inside every word would destroy the comparison key.
const ASCII_FILLER: &[&str] = &[
    "the", "a", "an", "to", "of", "for", "is", "are", "be", "please", "remember", "this", "that",
    "always", "with", "and", "or", "in", "on",
];

/// A comparison key, not a display string. It keeps path separators and value
/// characters, drops punctuation/whitespace, and removes only wording that is
/// known not to carry the fact.
fn comparison_key(text: &str) -> String {
    let mut cleaned = String::new();
    for c in text.to_lowercase().chars() {
        if c.is_alphanumeric() || matches!(c, '\\' | '/' | '-' | '_' | ':') {
            cleaned.push(c);
        } else {
            cleaned.push(' ');
        }
    }
    for filler in CJK_FILLER {
        cleaned = cleaned.replace(filler, " ");
    }
    cleaned
        .split_whitespace()
        .filter(|token| {
            let token = token.to_ascii_lowercase();
            !ASCII_FILLER.iter().any(|filler| *filler == token)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

/// CJK bigrams plus Latin words. Bigrams make short Chinese paraphrases
/// comparable without a dictionary or a second model call.
fn comparison_tokens(key: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for part in key.split_whitespace() {
        let chars: Vec<char> = part.chars().collect();
        if chars.iter().any(|c| is_cjk(*c)) {
            if chars.len() == 1 {
                tokens.push(chars[0].to_string());
            } else {
                for pair in chars.windows(2) {
                    tokens.push(pair.iter().collect());
                }
            }
        } else {
            tokens.push(format!("w:{part}"));
        }
    }
    tokens
}

fn similarity(left: &str, right: &str) -> f64 {
    use std::collections::HashSet;
    let left: HashSet<String> = comparison_tokens(left).into_iter().collect();
    let right: HashSet<String> = comparison_tokens(right).into_iter().collect();
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let shared = left.intersection(&right).count() as f64;
    let smaller = left.len().min(right.len()) as f64;
    let union = left.len() + right.len() - left.intersection(&right).count();
    (shared / smaller).max(shared / union as f64)
}

fn common_prefix_chars(left: &str, right: &str) -> usize {
    left.chars()
        .zip(right.chars())
        .take_while(|(a, b)| a == b)
        .count()
}

/// Return a score when the incoming key should replace the old one. A lower
/// score loses to a more specific match when several entries are candidates.
fn replacement_score(old: &str, new: &str) -> Option<f64> {
    if new.contains(old) && old.chars().count() >= 2 {
        // The new text adds detail to the old fact; keep the detail.
        return Some(2.0 + similarity(old, new));
    }
    let score = similarity(old, new);
    if score >= 0.82
        || (common_prefix_chars(old, new) >= 4 && score >= 0.70)
        || one_slot_conflict(old, new)
    {
        Some(score)
    } else {
        None
    }
}

/// Same frame, one changed value: "build uses MSVC" -> "build uses GNU",
/// "报告四段" -> "报告五段". Requiring at least three words (or six CJK chars)
/// keeps "read AGENTS.md" and "read README.md" apart: they share only "read".
fn one_slot_conflict(left: &str, right: &str) -> bool {
    let left_words: Vec<&str> = left.split_whitespace().collect();
    let right_words: Vec<&str> = right.split_whitespace().collect();
    if left_words.len() == right_words.len() && left_words.len() >= 3 {
        let differences = left_words
            .iter()
            .zip(&right_words)
            .filter(|(a, b)| a != b)
            .count();
        let prefix = left_words
            .iter()
            .zip(&right_words)
            .take_while(|(a, b)| a == b)
            .count();
        return differences == 1 && prefix >= 2;
    }

    let left_chars: Vec<char> = left.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    if left_chars.len() == right_chars.len()
        && left_chars.len() >= 6
        && left_chars.iter().any(|c| is_cjk(*c))
    {
        let differences = left_chars
            .iter()
            .zip(&right_chars)
            .filter(|(a, b)| a != b)
            .count();
        let prefix = left_chars
            .iter()
            .zip(&right_chars)
            .take_while(|(a, b)| a == b)
            .count();
        return differences == 1 && prefix >= 3;
    }
    false
}

/// 追加一条 forget 行。未知 id 是 `Problem::Unknown`（404），且**一行都不写**。
pub fn forget(data_dir: &Path, id: &str, now_ms: i64) -> Result<MemoryForgetRow, Problem> {
    let id = id.trim();
    if id.is_empty() {
        return Err(Problem::Invalid("id is required".to_string()));
    }
    let file = path(data_dir);
    let _lock = lock_for_write(data_dir)?;
    let (rows, last_seq) = read_rows(&file)?;
    let target = match fold_at(rows, now_ms).into_iter().find(|row| row.id == id) {
        Some(row) => row,
        None => return Err(Problem::Unknown(id.to_string())),
    };
    let row = Row {
        v: VERSION,
        seq: last_seq + 1,
        id: new_id().map_err(|error| Problem::Encode(error.to_string()))?,
        ts: now_ms,
        scope: target.scope.clone(),
        workspace: target.workspace.clone(),
        text: None,
        supersedes: None,
        source_session: None,
        confidence: None,
        expires_at: None,
        kind: None,
        forget: Some(id.to_string()),
    };
    append_row(&file, &row)?;
    Ok(MemoryForgetRow {
        v: VERSION,
        seq: row.seq,
        id: row.id,
        ts: row.ts,
        scope: row.scope,
        workspace: row.workspace,
        forget: id.to_string(),
    })
}

fn check_scope(scope: &str) -> Result<&'static str, Problem> {
    match scope.trim() {
        memory_scope::GLOBAL => Ok(memory_scope::GLOBAL),
        memory_scope::PROJECT => Ok(memory_scope::PROJECT),
        memory_scope::SESSION => Ok(memory_scope::SESSION),
        other => Err(Problem::Invalid(format!(
            "scope must be '{}', '{}' or '{}', not '{other}'",
            memory_scope::GLOBAL,
            memory_scope::PROJECT,
            memory_scope::SESSION
        ))),
    }
}

/// 读全部完整的行，返回（行, 最后一个 seq）。
///
/// 三种边界情形分开处理，因为它们意味着三件不同的事：
/// - **文件不存在**：还什么都没存过。空列表是事实。
/// - **末尾半行**（没有换行符、也解析不出来）：上次写到一半就崩了。那条记录从来没
///   被承诺过，所以读的时候跳过它 —— 但追加时必须拒绝，理由见 `append_row`。
/// - **中间任何一行坏掉**：文件被改过或者被合并过。这是损坏，报错，不猜。
fn read_rows(file: &Path) -> Result<(Vec<Row>, u64), Problem> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(error) => return Err(Problem::Io(format!("{}: {error}", file.display()))),
    };
    let text = String::from_utf8(bytes)
        .map_err(|_| Problem::Corrupt(format!("{}: not utf-8", file.display())))?;
    let ends_with_newline = text.ends_with('\n');
    let mut lines: Vec<&str> = text.split('\n').collect();
    if ends_with_newline {
        // split 在末尾换行之后必然留下一个空串，把它丢掉；别的时候空行是真的一行。
        lines.pop();
    }
    let mut rows = Vec::with_capacity(lines.len());
    let mut expected = 1u64;
    let mut last_seq = 0u64;
    for (index, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row: Row = match serde_json::from_str(line) {
            Ok(row) => row,
            Err(error) => {
                let is_tail = index + 1 == lines.len() && !ends_with_newline;
                if is_tail {
                    // 见上面的第二条：这条记录从未被承诺，跳过它，但记住它是半行。
                    break;
                }
                return Err(Problem::Corrupt(format!(
                    "{} line {}: invalid JSON: {error}",
                    file.display(),
                    index + 1
                )));
            }
        };
        if row.v != VERSION {
            return Err(Problem::Corrupt(format!(
                "{} line {}: unsupported memory version {} (want {VERSION})",
                file.display(),
                index + 1,
                row.v
            )));
        }
        if row.seq != expected {
            return Err(Problem::Corrupt(format!(
                "{} line {}: seq {} is not dense (want {expected})",
                file.display(),
                index + 1,
                row.seq
            )));
        }
        if row.id.trim().is_empty() {
            return Err(Problem::Corrupt(format!(
                "{} line {}: empty id",
                file.display(),
                index + 1
            )));
        }
        expected += 1;
        last_seq = row.seq;
        rows.push(row);
    }
    Ok((rows, last_seq))
}

/// 折叠：按顺序应用每一行。entry 覆盖同 id 的旧值（last write wins，§3），
/// forget 把目标 id 拿走，新条目的 `supersedes` 也立刻撤下被替换的旧条目——
/// 即使写新行之后、写 forget 行之前崩溃，旧事实也不会继续被召回为当前事实。
/// 顺序由 seq 决定，跟 ts 无关 —— 时钟会倒退。
/// Fold the log as seen at `now_ms`: expired entries are dropped from the
/// live set exactly like a forget row, while their bytes stay untouched.
fn fold_at(rows: Vec<Row>, now_ms: i64) -> Vec<Row> {
    use std::collections::HashSet;

    let mut live: Vec<Row> = Vec::new();
    let mut superseded: HashSet<String> = HashSet::new();
    for row in rows {
        match row.forget.as_deref() {
            Some(target) => {
                superseded.insert(target.to_string());
                live.retain(|old| old.id != target);
            }
            None => {
                if let Some(target) = row.supersedes.clone() {
                    superseded.insert(target.clone());
                    live.retain(|old| old.id != target);
                }
                if superseded.contains(&row.id) || is_expired(&row, now_ms) {
                    continue;
                }
                if let Some(slot) = live.iter_mut().find(|old| old.id == row.id) {
                    *slot = row;
                } else {
                    live.push(row);
                }
            }
        }
    }
    // 最老的在前面：记忆中心按时间读，而 seq 才是顺序的来源。
    live.sort_by_key(|row| row.seq);
    live
}

/// 写一行并 fsync。只有在字节已经落到盘上之后，调用方才敢回答 201。
///
/// 如果文件末尾没有换行（上一次写到一半、或者有人手工编辑过），先补一个换行再写：
/// 补一个换行是追加，不会改写任何既有字节；而直接接上去会把两行粘成一行，
/// 那才是真正的损坏。
fn append_row(file: &Path, row: &Row) -> Result<(), Problem> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Problem::Io(format!("{}: {error}", parent.display())))?;
    }
    let mut line =
        serde_json::to_string(row).map_err(|error| Problem::Encode(error.to_string()))?;
    line.push('\n');
    let needs_break = match fs::read(file) {
        Ok(bytes) => bytes.last().is_some_and(|byte| *byte != b'\n'),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(Problem::Io(format!("{}: {error}", file.display()))),
    };
    let mut handle = OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .map_err(|error| Problem::Io(format!("{}: {error}", file.display())))?;
    if needs_break {
        handle
            .write_all(b"\n")
            .map_err(|error| Problem::Io(format!("{}: {error}", file.display())))?;
    }
    handle
        .write_all(line.as_bytes())
        .map_err(|error| Problem::Io(format!("{}: {error}", file.display())))?;
    // 先 flush 再 sync_all：Write::write_all 只是进了用户态缓冲，fsync 之前都不算数。
    handle
        .flush()
        .map_err(|error| Problem::Io(format!("{}: {error}", file.display())))?;
    handle
        .sync_all()
        .map_err(|error| Problem::Io(format!("{}: {error}", file.display())))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    /// 两个线程同时 remember：没有 `lock_for_write` 时它们都会读到 `last_seq = 0`，
    /// 各写一条 seq 1，第二次读取就会把文件判成 seq 不稠密。锁内分配 seq 后，
    /// 两条记录必须是 1 和 2，且都可读回。
    #[test]
    fn concurrent_remember_allocates_dense_sequences() {
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-lock-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for text in ["first", "second"] {
            let dir = dir.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                remember(&dir, memory_scope::GLOBAL, "", text, 1).expect("remember")
            }));
        }
        let entries: Vec<MemoryEntry> = handles
            .into_iter()
            .map(|handle| handle.join().expect("join"))
            .collect();
        let mut seqs: Vec<u64> = entries.iter().map(|entry| entry.seq).collect();
        seqs.sort_unstable();
        assert_eq!(
            seqs,
            vec![1, 2],
            "both writers must get distinct dense seqs"
        );

        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembering_the_same_text_twice_returns_the_first_entry() {
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-duplicate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let first = remember(&dir, memory_scope::GLOBAL, "", "the build uses MSVC", 1)
            .expect("first remember");
        let second = remember(&dir, memory_scope::GLOBAL, "", "  the build uses MSVC  ", 2)
            .expect("second remember");
        assert_eq!(second.id, first.id);
        assert_eq!(second.seq, first.seq);
        assert_eq!(second.ts, first.ts);
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        let (rows, _) = read_rows(&path(&dir)).expect("rows");
        assert_eq!(rows.len(), 1, "the duplicate must not append a second row");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn provenance_is_stored_and_a_duplicate_keeps_the_first_source() {
        let dir = scratch("provenance");
        let first = remember_with_provenance(
            &dir,
            memory_scope::GLOBAL,
            "",
            "the build uses MSVC",
            1,
            &Provenance {
                source_session: Some("session-a".into()),
                confidence: Some(90),
                kind: None,
            },
        )
        .expect("first");
        assert_eq!(first.source_session.as_deref(), Some("session-a"));
        assert_eq!(first.confidence, Some(90));

        let duplicate = remember_with_provenance(
            &dir,
            memory_scope::GLOBAL,
            "",
            "  the build uses MSVC  ",
            2,
            &Provenance {
                source_session: Some("session-b".into()),
                confidence: Some(50),
                kind: None,
            },
        )
        .expect("duplicate");
        assert_eq!(
            duplicate.source_session.as_deref(),
            Some("session-a"),
            "a later writer must not rewrite the first writer's provenance"
        );
        assert_eq!(duplicate.confidence, Some(90));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn provenance_rejects_a_confidence_outside_0_to_100() {
        let dir = scratch("provenance-range");
        let result = remember_with_provenance(
            &dir,
            memory_scope::GLOBAL,
            "",
            "the build uses MSVC",
            1,
            &Provenance {
                source_session: None,
                confidence: Some(101),
                kind: None,
            },
        );
        assert!(matches!(result, Err(Problem::Invalid(_))));
        assert!(
            !path(&dir).exists(),
            "a rejected write must not create the file"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_text_in_a_different_scope_is_a_different_entry() {
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-scope-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let global = remember(&dir, memory_scope::GLOBAL, "", "prefers tabs", 1).expect("global");
        let project = remember(
            &dir,
            memory_scope::PROJECT,
            "/tmp/project",
            "prefers tabs",
            2,
        )
        .expect("project");
        assert_ne!(global.id, project.id);
        assert_eq!(
            report(&dir, memory_scope::GLOBAL, "")
                .expect("global list")
                .entries
                .len(),
            1
        );
        assert_eq!(
            report(&dir, memory_scope::PROJECT, "/tmp/project")
                .expect("project list")
                .entries
                .len(),
            1
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_forgotten_fact_can_be_remembered_again() {
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-readd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let first = remember(
            &dir,
            memory_scope::GLOBAL,
            "",
            "deploy on Fridays is forbidden",
            1,
        )
        .expect("remember");
        forget(&dir, &first.id, 2).expect("forget");
        let second = remember(
            &dir,
            memory_scope::GLOBAL,
            "",
            "deploy on Fridays is forbidden",
            3,
        )
        .expect("remember again");
        assert_ne!(second.id, first.id);
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].id, second.id);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filler_differences_do_not_create_a_second_entry() {
        let dir = scratch("filler");
        let first =
            remember(&dir, memory_scope::GLOBAL, "", "提交信息一律使用中文。", 1).expect("first");
        let second =
            remember(&dir, memory_scope::GLOBAL, "", "提交信息用中文。", 2).expect("second");
        assert_eq!(second.id, first.id);
        assert_eq!(second.seq, first.seq);
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        let (rows, _) = read_rows(&path(&dir)).expect("rows");
        assert_eq!(rows.len(), 1, "a paraphrase must not append a second row");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_more_specific_fact_replaces_the_older_one() {
        let dir = scratch("specific");
        let first = remember(&dir, memory_scope::GLOBAL, "", "提交信息用中文。", 1).expect("first");
        let second = remember(
            &dir,
            memory_scope::GLOBAL,
            "",
            "提交信息用中文，不要英文。",
            2,
        )
        .expect("second");
        assert_ne!(second.id, first.id);
        assert_eq!(second.supersedes.as_deref(), Some(first.id.as_str()));
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].id, second.id);
        assert_eq!(
            listed.entries[0].supersedes.as_deref(),
            Some(first.id.as_str())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shorter_version_does_not_erase_details() {
        let dir = scratch("shorter");
        let detailed = remember(
            &dir,
            memory_scope::GLOBAL,
            "",
            "构建使用 MSVC，并且必须离线。",
            1,
        )
        .expect("detailed");
        let shorter =
            remember(&dir, memory_scope::GLOBAL, "", "构建使用 MSVC。", 2).expect("shorter");
        assert_eq!(shorter.id, detailed.id);
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].text, "构建使用 MSVC，并且必须离线。");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_changed_value_replaces_the_old_value() {
        let dir = scratch("value");
        let first = remember(
            &dir,
            memory_scope::GLOBAL,
            "",
            "测试日志写到 E:\\agent-target。",
            1,
        )
        .expect("first");
        let second =
            remember(&dir, memory_scope::GLOBAL, "", "测试日志写到 E:\\logs。", 2).expect("second");
        assert_ne!(second.id, first.id);
        assert_eq!(second.supersedes.as_deref(), Some(first.id.as_str()));
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].text, "测试日志写到 E:\\logs。");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unrelated_fact_stays_a_separate_entry() {
        let dir = scratch("unrelated");
        remember(&dir, memory_scope::GLOBAL, "", "提交信息用中文。", 1).expect("first");
        remember(&dir, memory_scope::GLOBAL, "", "部署在周五禁止。", 2).expect("second");
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn different_files_are_not_one_changed_value() {
        let dir = scratch("files");
        remember(&dir, memory_scope::GLOBAL, "", "read AGENTS.md", 1).expect("first");
        remember(&dir, memory_scope::GLOBAL, "", "read README.md", 2).expect("second");
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(
            listed.entries.len(),
            2,
            "a shared verb must not merge two different files"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_changed_value_in_the_same_frame_is_a_conflict() {
        let dir = scratch("one-slot");
        let first = remember(&dir, memory_scope::GLOBAL, "", "build uses MSVC", 1).expect("first");
        let second = remember(&dir, memory_scope::GLOBAL, "", "build uses GNU", 2).expect("second");
        assert_ne!(second.id, first.id);
        assert_eq!(second.supersedes.as_deref(), Some(first.id.as_str()));
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].text, "build uses GNU");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_previews_then_forgets_only_the_older_copies() {
        let dir = scratch("compact");
        seed(&dir, 1, memory_scope::GLOBAL, "", "报告固定四段");
        seed(&dir, 2, memory_scope::GLOBAL, "", "报告固定四段");
        seed(&dir, 3, memory_scope::GLOBAL, "", "构建使用 MSVC");
        seed(&dir, 4, memory_scope::GLOBAL, "", "构建使用 MSVC");

        let preview = compact(&dir, memory_scope::GLOBAL, "", true, 10).expect("preview");
        assert!(preview.dry_run);
        assert_eq!(preview.considered, 4);
        assert_eq!(preview.kept, 2);
        assert_eq!(preview.forgotten.len(), 2);
        assert_eq!(
            preview
                .forgotten
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            vec!["id-1", "id-3"]
        );
        assert_eq!(read_rows(&path(&dir)).expect("rows").0.len(), 4);
        assert!(
            !dir.join("locks").exists(),
            "a dry run must not create the lock directory"
        );

        let applied = compact(&dir, memory_scope::GLOBAL, "", false, 11).expect("compact");
        assert!(!applied.dry_run);
        assert_eq!(applied.considered, 4);
        assert_eq!(applied.kept, 2);
        assert_eq!(applied.forgotten.len(), 2);
        let (rows, _) = read_rows(&path(&dir)).expect("rows after");
        assert_eq!(rows.len(), 6, "four entries plus two forget rows");
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(
            listed
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["id-2", "id-4"]
        );

        let again = compact(&dir, memory_scope::GLOBAL, "", false, 12).expect("second compact");
        assert_eq!(again.considered, 2);
        assert!(again.forgotten.is_empty());
        assert_eq!(
            read_rows(&path(&dir)).expect("rows after second").0.len(),
            6,
            "a clean log must not gain another forget row"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_keeps_a_detailed_older_version() {
        let dir = scratch("compact-detail");
        seed(
            &dir,
            1,
            memory_scope::GLOBAL,
            "",
            "构建使用 MSVC，并且必须离线。",
        );
        seed(&dir, 2, memory_scope::GLOBAL, "", "构建使用 MSVC。");
        let applied = compact(&dir, memory_scope::GLOBAL, "", false, 3).expect("compact");
        assert_eq!(applied.forgotten.len(), 1);
        assert_eq!(applied.forgotten[0].id, "id-2");
        assert_eq!(applied.forgotten[0].kept_id, "id-1");
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].text, "构建使用 MSVC，并且必须离线。");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_keeps_the_newest_value_in_one_frame() {
        let dir = scratch("compact-value");
        seed(&dir, 1, memory_scope::GLOBAL, "", "build uses MSVC");
        seed(&dir, 2, memory_scope::GLOBAL, "", "build uses GNU");
        let applied = compact(&dir, memory_scope::GLOBAL, "", false, 3).expect("compact");
        assert_eq!(applied.forgotten.len(), 1);
        assert_eq!(applied.forgotten[0].id, "id-1");
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].text, "build uses GNU");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_separates_current_preferences_from_corrected_and_forgotten_history() {
        let dir = scratch("review");
        let workspace_a = "/tmp/project-a";
        let workspace_b = "/tmp/project-b";
        let old = remember_with_provenance(
            &dir,
            memory_scope::PROJECT,
            workspace_a,
            "测试日志写到 E:\\old-logs",
            10,
            &Provenance {
                source_session: Some("sess-a1".into()),
                confidence: Some(70),
                kind: None,
            },
        )
        .expect("old");
        let kept = remember_with_provenance(
            &dir,
            memory_scope::PROJECT,
            workspace_a,
            "部署在周五禁止。",
            11,
            &Provenance {
                source_session: Some("sess-a2".into()),
                confidence: Some(90),
                kind: None,
            },
        )
        .expect("kept");
        let corrected = remember_with_provenance(
            &dir,
            memory_scope::PROJECT,
            workspace_a,
            "测试日志写到 E:\\new-logs",
            12,
            &Provenance {
                source_session: Some("sess-a3".into()),
                confidence: Some(95),
                kind: None,
            },
        )
        .expect("corrected");
        let forgotten = remember_with_provenance(
            &dir,
            memory_scope::PROJECT,
            workspace_a,
            "旧的临时约定",
            13,
            &Provenance::default(),
        )
        .expect("temporary");
        forget(&dir, &forgotten.id, 14).expect("forget");
        let other = remember_with_provenance(
            &dir,
            memory_scope::PROJECT,
            workspace_b,
            "测试日志写到 E:\\b-only",
            15,
            &Provenance::default(),
        )
        .expect("other workspace");

        let review_a = review(&dir, memory_scope::PROJECT, workspace_a).expect("review a");
        assert_eq!(review_a.scope, "project");
        assert_eq!(review_a.workspace, workspace_key(workspace_a));
        assert_eq!(review_a.current.len(), 2);
        assert_eq!(
            review_a
                .current
                .iter()
                .map(|record| record.entry.id.as_str())
                .collect::<Vec<_>>(),
            vec![kept.id.as_str(), corrected.id.as_str()]
        );
        assert!(review_a
            .current
            .iter()
            .all(|record| record.state == MemoryRecordState::Current));
        let new_record = review_a
            .current
            .iter()
            .find(|record| record.entry.id == corrected.id)
            .expect("corrected current");
        assert_eq!(new_record.entry.source_session.as_deref(), Some("sess-a3"));
        assert_eq!(new_record.entry.confidence, Some(95));

        assert_eq!(review_a.history.len(), 2);
        let old_record = review_a
            .history
            .iter()
            .find(|record| record.entry.id == old.id)
            .expect("old record");
        assert_eq!(old_record.state, MemoryRecordState::Corrected);
        assert_eq!(
            old_record.superseded_by.as_deref(),
            Some(corrected.id.as_str())
        );
        assert!(old_record.detail.contains("historical evidence"));
        assert_eq!(old_record.entry.source_session.as_deref(), Some("sess-a1"));

        let gone = review_a
            .history
            .iter()
            .find(|record| record.entry.id == forgotten.id)
            .expect("forgotten record");
        assert_eq!(gone.state, MemoryRecordState::Forgotten);
        assert_eq!(gone.forgotten_at, Some(14));
        assert!(gone.detail.contains("forgotten"));

        // Current recall must not present the old corrected fact as current.
        let current = report(&dir, memory_scope::PROJECT, workspace_a).expect("report a");
        assert_eq!(
            current
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec![kept.id.as_str(), corrected.id.as_str()]
        );
        assert!(current
            .entries
            .iter()
            .all(|entry| !entry.text.contains("old-logs")));

        // Another workspace neither inherits current entries nor their history.
        let review_b = review(&dir, memory_scope::PROJECT, workspace_b).expect("review b");
        assert_eq!(review_b.current.len(), 1);
        assert_eq!(review_b.current[0].entry.id, other.id);
        assert!(review_b.history.is_empty());
        assert_eq!(
            review_b
                .current
                .iter()
                .chain(review_b.history.iter())
                .filter(|record| record.entry.workspace == workspace_key(workspace_a))
                .count(),
            0
        );
        let empty = review(&dir, memory_scope::PROJECT, "/tmp/project-c").expect("review c");
        assert!(empty.current.is_empty());
        assert!(empty.history.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_superseding_entry_hides_the_old_fact_even_if_the_forget_row_is_missing() {
        let dir = scratch("fold-supersedes");
        let old_id = new_id().expect("id");
        let new_id_value = new_id().expect("id");
        append_row(
            &path(&dir),
            &Row {
                v: VERSION,
                seq: 1,
                id: old_id.clone(),
                ts: 1,
                scope: memory_scope::GLOBAL.into(),
                workspace: String::new(),
                text: Some("build uses MSVC".into()),
                supersedes: None,
                source_session: None,
                confidence: None,
                expires_at: None,
                kind: None,
                forget: None,
            },
        )
        .expect("old row");
        // Simulate a crash after writing the correction but before the forget row.
        append_row(
            &path(&dir),
            &Row {
                v: VERSION,
                seq: 2,
                id: new_id_value.clone(),
                ts: 2,
                scope: memory_scope::GLOBAL.into(),
                workspace: String::new(),
                text: Some("build uses GNU".into()),
                supersedes: Some(old_id.clone()),
                source_session: Some("sess-correction".into()),
                confidence: Some(100),
                expires_at: None,
                kind: None,
                forget: None,
            },
        )
        .expect("new row");

        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].id, new_id_value);
        assert_eq!(listed.entries[0].text, "build uses GNU");

        let reviewed = review(&dir, memory_scope::GLOBAL, "").expect("review");
        assert_eq!(reviewed.current.len(), 1);
        assert_eq!(reviewed.current[0].entry.id, new_id_value);
        assert_eq!(reviewed.history.len(), 1);
        assert_eq!(reviewed.history[0].entry.id, old_id);
        assert_eq!(
            reviewed.history[0].superseded_by.as_deref(),
            Some(new_id_value.as_str())
        );
        assert_eq!(reviewed.history[0].state, MemoryRecordState::Corrected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_does_not_cross_workspaces_or_merge_different_files() {
        let dir = scratch("compact-scope");
        seed(
            &dir,
            1,
            memory_scope::PROJECT,
            "/tmp/a",
            "测试日志写到 E:\\one",
        );
        seed(
            &dir,
            2,
            memory_scope::PROJECT,
            "/tmp/b",
            "测试日志写到 E:\\one",
        );
        seed(
            &dir,
            3,
            memory_scope::PROJECT,
            "/tmp/a",
            "测试日志写到 E:\\one",
        );
        let applied = compact(&dir, memory_scope::PROJECT, "/tmp/a", false, 4).expect("compact");
        assert_eq!(applied.forgotten.len(), 1);
        assert_eq!(applied.forgotten[0].id, "id-1");
        assert_eq!(
            report(&dir, memory_scope::PROJECT, "/tmp/a")
                .expect("a")
                .entries
                .len(),
            1
        );
        assert_eq!(
            report(&dir, memory_scope::PROJECT, "/tmp/b")
                .expect("b")
                .entries
                .len(),
            1,
            "another workspace must keep its own entry"
        );

        seed(&dir, 5, memory_scope::GLOBAL, "", "read AGENTS.md");
        seed(&dir, 6, memory_scope::GLOBAL, "", "read README.md");
        let applied = compact(&dir, memory_scope::GLOBAL, "", false, 5).expect("compact files");
        assert!(
            applied.forgotten.is_empty(),
            "a shared verb must not merge two different files"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_rejects_a_project_without_a_workspace_and_writes_nothing() {
        let dir = scratch("compact-invalid");
        seed(&dir, 1, memory_scope::GLOBAL, "", "one");
        seed(&dir, 2, memory_scope::GLOBAL, "", "one");
        let before = fs::read(path(&dir)).expect("before");
        let failure = compact(&dir, memory_scope::PROJECT, "", false, 3).expect_err("must fail");
        assert!(matches!(failure, Problem::Invalid(_)));
        assert_eq!(fs::read(path(&dir)).expect("after"), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ttl_expires_from_recall_and_review_and_can_be_remembered_again() {
        let dir = scratch("ttl");
        let first = remember_with_expiry(
            &dir,
            memory_scope::GLOBAL,
            "",
            "temporary release freeze",
            1_000,
            &Provenance::default(),
            Some(10),
        )
        .expect("ttl remember");
        assert_eq!(first.expires_at, Some(11_000));
        assert_eq!(
            report_at(&dir, memory_scope::GLOBAL, "", 10_999)
                .expect("before expiry")
                .entries
                .len(),
            1
        );
        let after = report_at(&dir, memory_scope::GLOBAL, "", 11_000).expect("after expiry");
        assert!(after.entries.is_empty());
        let review = review_at(&dir, memory_scope::GLOBAL, "", 11_000).expect("review expired");
        assert!(review.current.is_empty());
        assert_eq!(review.history.len(), 1);
        assert_eq!(review.history[0].state, MemoryRecordState::Expired);
        assert_eq!(review.history[0].expired_at, Some(11_000));
        assert!(matches!(
            forget(&dir, &first.id, 11_000),
            Err(Problem::Unknown(_))
        ));

        // An expired fact is not a live duplicate: it can be stated again.
        let second = remember_with_expiry(
            &dir,
            memory_scope::GLOBAL,
            "",
            "temporary release freeze",
            11_000,
            &Provenance::default(),
            None,
        )
        .expect("remember again");
        assert_ne!(second.id, first.id);
        assert_eq!(second.expires_at, None);
        assert_eq!(
            report_at(&dir, memory_scope::GLOBAL, "", 11_000)
                .expect("second live")
                .entries
                .len(),
            1
        );

        for bad in [0, MAX_TTL_SECONDS + 1] {
            let error = remember_with_expiry(
                &dir,
                memory_scope::GLOBAL,
                "",
                "bad ttl",
                20_000,
                &Provenance::default(),
                Some(bad),
            )
            .expect_err("bad ttl must be rejected");
            assert!(matches!(error, Problem::Invalid(_)));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    fn seed(dir: &Path, seq: u64, scope: &str, workspace: &str, text: &str) {
        let row = Row {
            v: VERSION,
            seq,
            id: format!("id-{seq}"),
            ts: seq as i64,
            scope: scope.to_string(),
            workspace: workspace.to_string(),
            text: Some(text.to_string()),
            supersedes: None,
            source_session: None,
            confidence: None,
            expires_at: None,
            kind: None,
            forget: None,
        };
        append_row(&path(dir), &row).expect("seed row");
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn purge_dry_run_then_physically_removes_forgotten_and_expired_rows() {
        let dir = scratch("purge");
        let keep = remember(&dir, memory_scope::GLOBAL, "", "keep this fact", 10).expect("keep");
        let gone =
            remember(&dir, memory_scope::GLOBAL, "", "secret forgotten fact", 20).expect("gone");
        forget(&dir, &gone.id, 30).expect("forget");
        let expiring = remember_with_expiry(
            &dir,
            memory_scope::GLOBAL,
            "",
            "temporary fact",
            40,
            &Provenance::default(),
            Some(1),
        )
        .expect("expiring");

        let preview = purge_at(&dir, memory_scope::GLOBAL, "", true, 2_000).expect("preview");
        assert!(preview.dry_run);
        assert_eq!(preview.removed, 2);
        assert_eq!(preview.rows_removed, 3);
        assert_eq!(preview.kept, 1);
        let before = fs::read_to_string(path(&dir)).expect("raw");
        assert!(before.contains("secret forgotten fact"));
        assert!(before.contains("temporary fact"));

        let applied = purge_at(&dir, memory_scope::GLOBAL, "", false, 2_000).expect("purge");
        assert!(!applied.dry_run);
        assert_eq!(applied.removed, 2);
        assert_eq!(applied.rows_removed, 3);
        assert_eq!(applied.kept, 1);
        let after = fs::read_to_string(path(&dir)).expect("raw");
        assert!(!after.contains("secret forgotten fact"));
        assert!(!after.contains("temporary fact"));
        assert!(after.contains("keep this fact"));
        assert!(after.contains(&keep.id));
        assert!(!after.contains(&expiring.id));

        // The remaining log must stay dense and readable, and the next write
        // continues from the rewritten sequence rather than the old high-water mark.
        let listed = report(&dir, memory_scope::GLOBAL, "").expect("report");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].seq, 1);
        let reviewed = review_at(&dir, memory_scope::GLOBAL, "", 2_000).expect("review");
        assert!(reviewed.history.is_empty());
        let next = remember(&dir, memory_scope::GLOBAL, "", "after purge", 2_010).expect("next");
        assert_eq!(next.seq, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_keeps_corrected_history_and_other_scopes() {
        let dir = scratch("purge-scope");
        remember(&dir, memory_scope::GLOBAL, "", "build uses MSVC", 1).expect("old");
        remember(&dir, memory_scope::GLOBAL, "", "build uses GNU", 2).expect("new");
        let project_gone = remember(
            &dir,
            memory_scope::PROJECT,
            "/tmp/project",
            "project secret",
            3,
        )
        .expect("project gone");
        forget(&dir, &project_gone.id, 4).expect("forget project");
        remember(
            &dir,
            memory_scope::PROJECT,
            "/tmp/project",
            "project live",
            5,
        )
        .expect("project live");

        let global = purge_at(&dir, memory_scope::GLOBAL, "", false, 10).expect("global purge");
        assert_eq!(global.removed, 0);
        assert_eq!(global.rows_removed, 0);
        let reviewed = review_at(&dir, memory_scope::GLOBAL, "", 10).expect("review global");
        assert_eq!(reviewed.current.len(), 1);
        assert_eq!(reviewed.history.len(), 1);
        assert_eq!(reviewed.history[0].state, MemoryRecordState::Corrected);

        let project = purge_at(&dir, memory_scope::PROJECT, "/tmp/project", false, 10)
            .expect("project purge");
        assert_eq!(project.removed, 1);
        assert_eq!(project.rows_removed, 2);
        let raw = fs::read_to_string(path(&dir)).expect("raw");
        assert!(!raw.contains("project secret"));
        assert!(raw.contains("project live"));
        assert!(raw.contains("build uses MSVC"));
        let reviewed = review_at(&dir, memory_scope::PROJECT, "/tmp/project", 10).expect("review");
        assert_eq!(reviewed.current.len(), 1);
        assert!(reviewed.history.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_scope_is_isolated_per_session_and_invisible_elsewhere() {
        let dir = scratch("session-scope");
        let one =
            remember(&dir, memory_scope::SESSION, "sess-1", "scratch one", 1).expect("session one");
        assert_eq!(one.scope, memory_scope::SESSION);
        assert_eq!(one.workspace, "sess-1");
        let two =
            remember(&dir, memory_scope::SESSION, "sess-2", "scratch two", 2).expect("session two");

        let first = report(&dir, memory_scope::SESSION, "sess-1").expect("report s1");
        assert_eq!(first.entries.len(), 1);
        assert_eq!(first.entries[0].text, "scratch one");
        let second = report(&dir, memory_scope::SESSION, "sess-2").expect("report s2");
        assert_eq!(second.entries.len(), 1);
        assert_eq!(second.entries[0].text, "scratch two");

        let project = review(&dir, memory_scope::PROJECT, "sess-1").expect("project review");
        assert!(project.current.is_empty());
        assert!(project.history.is_empty());
        let global = report(&dir, memory_scope::GLOBAL, "").expect("global report");
        assert!(global.entries.is_empty());
        let reviewed = review(&dir, memory_scope::SESSION, "sess-1").expect("session review");
        assert_eq!(reviewed.current.len(), 1);
        assert_eq!(reviewed.current[0].entry.id, one.id);

        assert!(matches!(
            report(&dir, memory_scope::SESSION, "  "),
            Err(Problem::Invalid(message)) if message.contains("session id")
        ));
        assert!(matches!(
            review(&dir, memory_scope::SESSION, ""),
            Err(Problem::Invalid(message)) if message.contains("session id")
        ));
        assert!(matches!(
            remember(&dir, memory_scope::SESSION, " ", "no session", 3),
            Err(Problem::Invalid(message)) if message.contains("session id")
        ));

        forget(&dir, &one.id, 4).expect("forget one");
        let purged = purge_at(&dir, memory_scope::SESSION, "sess-1", false, 5).expect("purge");
        assert_eq!(purged.removed, 1);
        assert!(report(&dir, memory_scope::SESSION, "sess-1")
            .expect("empty s1")
            .entries
            .is_empty());
        let still = report(&dir, memory_scope::SESSION, "sess-2").expect("s2 kept");
        assert_eq!(still.entries.len(), 1);
        assert_eq!(still.entries[0].id, two.id);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_todo_kind_round_trips_and_a_duplicate_keeps_the_first_kind() {
        let dir = scratch("kind-todo");
        let todo = remember_with_provenance(
            &dir,
            memory_scope::PROJECT,
            "/tmp/project",
            "把剩下的导出做完",
            1,
            &Provenance {
                kind: Some(MemoryKind::Todo),
                ..Provenance::default()
            },
        )
        .expect("todo");
        assert_eq!(todo.kind, Some(MemoryKind::Todo));
        let fact = remember(
            &dir,
            memory_scope::PROJECT,
            "/tmp/project",
            "构建使用 MSVC",
            2,
        )
        .expect("fact");
        assert_eq!(fact.kind, None);
        let raw = fs::read_to_string(path(&dir)).expect("raw");
        assert_eq!(raw.matches("\"kind\":\"todo\"").count(), 1, "{raw}");

        let listed = report(&dir, memory_scope::PROJECT, "/tmp/project").expect("report");
        let stored_todo = listed
            .entries
            .iter()
            .find(|entry| entry.id == todo.id)
            .expect("todo");
        assert_eq!(stored_todo.kind, Some(MemoryKind::Todo));
        let stored_fact = listed
            .entries
            .iter()
            .find(|entry| entry.id == fact.id)
            .expect("fact");
        assert_eq!(stored_fact.kind, None);

        let reviewed = review(&dir, memory_scope::PROJECT, "/tmp/project").expect("review");
        assert_eq!(reviewed.current.len(), 2);
        assert!(reviewed.current.iter().any(
            |record| record.entry.id == todo.id && record.entry.kind == Some(MemoryKind::Todo)
        ));

        // Repeating a live text is an upsert: the first writer's kind stays.
        let duplicate = remember_with_provenance(
            &dir,
            memory_scope::PROJECT,
            "/tmp/project",
            "  把剩下的导出做完  ",
            3,
            &Provenance::default(),
        )
        .expect("duplicate");
        assert_eq!(duplicate.id, todo.id);
        assert_eq!(duplicate.kind, Some(MemoryKind::Todo));
        let _ = fs::remove_dir_all(&dir);
    }
}
