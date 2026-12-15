//! `haijiawe self` — the self-improvement subcommands.
//!
//! `repair` is the slow half: it does not let the model edit the checkout it
//! was run from. It creates a git worktree, runs exactly one
//! `haijiawe chat` turn there, records the diff, then asks the
//! repository's own gate whether the patch is real. A failed gate keeps the
//! worktree for inspection; nothing is merged unless the operator passes
//! `--apply` and every requested check passed.
//!
//! The brief is data, not a command. The child gets it as a block after the
//! rules, with the worktree path repeated, because a card's final answer can
//! contain arbitrary text and must not be able to rewrite the repair contract.
//!
//! `cycle`, `evolve`, `grow` and `skill` build on that contract; each lives in
//! its own module, and `shared` holds the eval and ledger helpers they share.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{one_line, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

mod codify;
mod cycle;
mod evolve;
mod grow;
mod habit;
mod parse;
mod repair;
mod review;
mod shared;
#[cfg(test)]
mod tests;

use parse::*;
use repair::*;
use shared::*;

pub const USAGE: &str = "usage: haijiawe self <command> [flags]

`self repair` turns one evaluation failure brief into an isolated patch. It
creates a git worktree from the current HEAD, runs one repair turn there, writes
the diff and logs, then runs the repository's gate and optionally reruns the card.
Nothing is merged unless --apply is passed and every requested check passed.

commands:
  repair <brief-dir>   open a worktree and repair one brief
  cycle --task <id>    run one live card through eval and repair
  evolve [--baseline <file>]
                       run the full live set, repair the first failure, and
                       rerun the full set before merging
  grow --from <card>   author a harder card, prove it fails, repair it, and
                       require the old set plus the new card to pass
  skill --from <card> --name <name>
                       turn a card into a validated, reusable SKILL.md
  habit                review my own session logs and propose features
  habit --evolve       review, select one friction, and repair it in isolation
  history              print the evolution ledger for the current repository
  review               audit what changed between two generations

flags:
  --model <id>         model for the repair turn and the card retest
  --task <id>          card to rerun (repair) or run (cycle), for example G6
  --verify <command>   command to run in the worktree (default: check.ps1 on
                       Windows, make check elsewhere)
  --no-verify          do not run a verification command
  --apply              fast-forward the repair branch into the main checkout
                       (requires at least one check that actually ran)
  --dry-run            validate the brief and print the plan; create nothing
  --json               print one JSON object instead of the human report
  -h, --help           print this message

The brief is untrusted input. The child is confined to the worktree and told
not to edit expected values, task cards, or the main checkout. A repair that
passes the gate is still a proposal until --apply is used.

`self cycle` runs one live card through `eval`, hands the failure brief to
`self repair`, and optionally repeats after a verified repair is applied.

exit: 0 repair and every requested check passed, 1 a check failed, 2 usage error
";

const CYCLE_USAGE: &str = "usage: haijiawe self cycle --task <id> [flags]

Runs one live card, turns a failure into a brief, repairs it in an isolated
worktree, and (with --apply) can repeat from the merged checkout. The default is
one round and no merge: a verified patch is left as a proposal.

flags:
  --task <id>          card to run (required, for example G6)
  --model <id>         model for eval and repair (default: configured model)
  --rounds <n>         stop after n repair rounds (default: 1, max: 5)
  --verify <command>   gate command inside the repair worktree
                       (default: check.ps1 on Windows, make check elsewhere)
  --no-verify          skip the repository gate; the card retest still runs
  --apply              merge each verified repair before the next round
  --out <dir>          evidence root (default: a new directory under the
                       system temporary directory)
  --dry-run            validate the checkout and print the plan; run no model
  --json               print one JSON object instead of the human report
  -h, --help           print this message

Each round writes eval.json, eval.log, and the generated brief under
<out>/round-NN. Repair worktrees are kept for inspection, including failures.

exit: 0 the card passed or a verified proposal is ready, 1 the cycle failed,
2 usage error
";

const EVOLVE_USAGE: &str = "usage: haijiawe self evolve [--baseline <file>] [flags]

Runs the full general-live card set against an existing baseline, chooses the
first failed card, repairs it in an isolated worktree, then reruns the full set
on the repaired worktree. Nothing is merged unless the full set passes, the
baseline gate passes, and --apply is given. A proposal is the default.

When --baseline is omitted, the per-repository path under
<data-dir>/evolve/baselines/ is used. If that file does not exist, one full live
run is recorded there first; a failed run is never accepted as a baseline.

flags:
  --baseline <file>    passing general-live report used as the regression gate
                       (default: <data-dir>/evolve/baselines/<repo>-<hash>.json)
  --model <id>         model for eval and repair (default: configured model)
  --rounds <n>         stop after n repair rounds (default: 1, max: 5)
  --verify <command>   gate command inside the repair worktree
                       (default: check.ps1 on Windows, make check elsewhere)
  --no-verify          skip the repository gate; the full card retest still runs
  --apply              merge a repair only after the full set is green
  --restore            when the checkout is below the ledger best, allow a
                       repair that climbs back to it; the result is `restored`
                       and must still end strictly above the pre score
  --no-tag             do not create the local `evolve/gen-NNNN` tag on apply
  --out <dir>          evidence root (default: a new directory under the
                       system temporary directory)
  --ledger <file>      append-only run ledger (default: <data-dir>/evolve/
                       ledger.jsonl); a later run may not merge below the
                       best score already recorded for this repo and baseline
  --no-ledger          do not read or write the run ledger
  --dry-run            validate the checkout and baseline; run no model
  --json               print one JSON object instead of the human report
  -h, --help           print this message

Each round writes eval.json, eval.log, and the generated brief under
<out>/round-NN. A repair worktree is kept for inspection, including failures.
The score is passed/total over the full set; a repair that does not strictly
increase the passed count, or that loses a card that passed before, is rejected.
The ledger is append-only: failed and proposal runs are recorded, but only an
applied run raises the score that later runs must strictly beat. A successful
apply also creates a lightweight local tag `evolve/gen-NNNN`, so
`git diff evolve/gen-0001..evolve/gen-0002` shows what one generation changed;
`haijiawe self history` lists them.

exit: 0 the full set passed or a verified proposal is ready, 1 the evolution
failed (including a tag that could not be created after a merge), 2 usage error
";

const HABIT_EVOLVE_USAGE: &str = "usage: haijiawe self habit --evolve [flags]

Runs the habit review over real sessions, chooses the first friction (or the one
named by --friction), writes its brief, and hands that brief to the isolated
repair engine with --from-habit. A repair is a proposal unless --apply is given;
--apply requires a green repository gate and, when --recheck is given, a recheck
that is not worse. Only then does it merge, append one ledger entry, and create
the local tag evolve/gen-NNNN.

habit flags:
  --sessions <dir>     session log directory (default: <data-dir>/sessions)
  --days <n>           review the last n days (default: 14)
  --limit <n>          maximum session files to consider (default: 200)
  --out <dir>          evidence root (default: <data-dir>/habit)
  --friction <id>      select H1…H5 explicitly instead of the first friction

H1 counts long turns in user sessions only. `s_self_*` repair turns are not
user friction, so the repair cannot raise the number it is trying to lower.

evolve flags:
  --model <id>         model for the repair (default: configured model)
  --verify <command>   gate command inside the repair worktree
                       (default: check.ps1 on Windows, make check elsewhere)
  --no-verify          skip the repository gate; --apply is then refused
  --apply              merge only after the gate is green and, with --recheck,
                       the same friction is not worse
  --recheck            run the habit review before merge and record the same
                       friction's raw count as postScore; worse or unreadable
                       means `rejected`, no tag, and the worktree is kept
  --ledger <file>      append-only run ledger (default: <data-dir>/evolve/
                       ledger.jsonl)
  --no-ledger          do not read or write the run ledger
  --no-tag             do not create the local `evolve/gen-NNNN` tag on apply
  --dry-run            select a friction and write its brief; run no model
  --json               print one JSON object instead of the human report
  -h, --help           print this message

The ledger entry uses `habit/v<version>:<Hx>` as its baseline, so a ruler change
is visible and never enters the eval-score comparison. preScore and postScore
are raw friction counts, not a score; without --recheck the postScore is
`not-rechecked` and an applied run is `applied-unverified`, not `evolved`. A
recheck excludes the repair session it just ran, so that session cannot raise
its own postScore. A better count is `evolved`; an equal count is `evolved-flat`
and is not evidence of improvement. A worse or unreadable count is `rejected`:
nothing is merged or tagged, and the ledger records `applied: false`.
";

const HISTORY_USAGE: &str = "usage: haijiawe self history [flags]

Prints the append-only evolution ledger for the current repository. Each applied
entry is one generation, and `git diff <old-tag>..<new-tag>` compares the code
that produced two scores.

flags:
  --ledger <file>      ledger to read (default: <data-dir>/evolve/ledger.jsonl)
  --all                include entries from every repository in the ledger
  --json               print one JSON object instead of the human table
  -h, --help           print this message

exit: 0 the ledger was read (an absent ledger is an empty history), 1 the
ledger is corrupt, 2 usage error
";

const REVIEW_USAGE: &str = "usage: haijiawe self review [flags]

Reads two git refs with `git log` and `git diff --numstat`, then prints the
commits, files, lines, and categories that changed. It also joins each ref to
its evolution-ledger entry, so the recorded score movement and the repair's own
change summary sit next to the diff.

With no flags it compares the previous and latest `evolve/gen-NNNN` tags. The
review is read-only: no checkout, gate, merge, or tag is touched. A score
movement is reported as `better`, `worse`, or `flat` according to the metric's
direction: habit friction counts are lower-is-better; eval pass counts are
higher-is-better. A recorded score is still not proof that the agent improved.

flags:
  --from <ref>         older ref (default: the tag before --to, or the
                       previous generation tag)
  --to <ref>           newer ref (default: the latest generation tag; when
                       --from is given alone, HEAD)
  --ledger <file>      ledger to read (default: <data-dir>/evolve/ledger.jsonl)
  --lang <zh|en>       human output language (default: HAIJIWE_LANG, else zh)
  --fail-on-worse      exit 1 after printing the report when any side is worse
  --json               print one JSON object instead of the human report
  -h, --help           print this message

The pair must be ancestral: `--from` has to be in `--to`'s history. A non-tag
`--to` uses the newest evolve/gen-* tag that is actually its ancestor, not the
newest tag in the repository.

exit: 0 the diff and ledger were read, 1 a ref or git command failed or
--fail-on-worse saw a worse generation, 2 usage error
";

const REVIEW_USAGE_ZH: &str = "用法: haijiawe self review [flags]

读取两个 git ref，用 `git log` 和 `git diff --numstat` 打印提交、文件、行数和分类，
并把两侧对到进化账本，让记录的分数移动和修复自己写的变更说明与 diff 放在一起。

不带参数时比较上一代与最新的 `evolve/gen-NNNN` 标签。只给 `--from` 时比较该 ref 与
`HEAD`；只给 `--to` 时取它前面那个标签，目标是 `HEAD` 时取最新标签。审核只读：不
checkout、不跑门禁、不合并、不打标签。分数按指标方向报“变好”/“变差”/“持平”：
习惯摩擦计数越低越好，评测通过数越高越好。记录下来的分数仍然不是提升的证明。

参数:
  --from <ref>         较旧的 ref（默认：--to 前面的标签，或上一代标签）
  --to <ref>           较新的 ref（默认：最新的代际标签；只给 --from 时是 HEAD）
  --ledger <file>      要读的账本（默认：<data-dir>/evolve/ledger.jsonl）
  --lang <zh|en>       人类可读输出的语言（默认：HAIJIWE_LANG，否则 zh）
  --fail-on-worse      打印报告后，只要有一代变差就以 1 退出
  --json               输出一个 JSON 对象，不打印人类报告
  -h, --help           打印这条帮助

两个 ref 必须有祖先关系：`--from` 必须在 `--to` 的历史里。`--to` 不是标签时，
基线取真正位于它历史中的最新 `evolve/gen-*` 标签，而不是仓库里最新的标签。

退出码: 0 diff 和账本都读到了，1 ref 或 git 命令失败，或 --fail-on-worse 看到变差，
2 用法错误
";

const GROW_USAGE: &str = "usage: haijiawe self grow --from <card> [flags]
Authors one harder general-live card from an existing card, then proves the
growth instead of asserting it:

1. a model writes one new card in an isolated worktree (it may not edit code or
   existing cards);
2. the card's own fixture must pass the offline checks;
3. the new card must fail against the current code;
4. the full old set must still pass (so the failure is the new card, not a
   regression);
5. `self repair` fixes the code and retests the new card;
6. the full old set plus the new card must pass before anything is merged.

Nothing is merged without --apply. A card that already passes is reported as
`already-capable` and is not merged; a card that cannot be repaired is kept as
a worktree proposal.

flags:
  --from <card>        source card id, for example G6 (required)
  --card <file>        replay a prepared card instead of asking the model to
                       author one; the rest of the proof is unchanged
  --model <id>         model for authoring, eval, and repair
  --verify <command>   gate command inside the repair worktree
                       (default: cargo test --offline -p haijiawe-cli)
  --no-verify          skip the repository gate; both live runs still happen
  --apply              merge the card and repair only after the full set passes
  --no-tag             do not create the local `evolve/gen-NNNN` tag on apply
  --out <dir>          evidence root (default: a new directory under the
                       system temporary directory)
  --ledger <file>      append-only run ledger (default: <data-dir>/evolve/
                       ledger.jsonl)
  --no-ledger          do not read or write the run ledger
  --dry-run            validate the checkout and print the plan; run no model
  --json               print one JSON object instead of the human report
  -h, --help           print this message

exit: 0 the full set passed or a verified proposal is ready, 1 the growth
failed, 2 usage error
";

const CODIFY_USAGE: &str = "usage: haijiawe self skill --from <card> --name <name> [flags]

Turns one general-live card into a reusable SKILL.md instead of a code patch.
The model writes only skills/<name>/SKILL.md in an isolated worktree; the
command then refuses to merge unless:

1. `haijiawe skill install` accepts the frontmatter and copies it to a temporary
   root;
2. the body has the four required sections (when to use, procedure,
   verification, pitfalls);
3. the repository verify command passes;
4. with --smoke-card, one real live card passes when the skill is installed in
   an isolated HAIJIWE_HOME (so the skill is loaded by the same scanner).

Nothing is merged without --apply.

flags:
  --from <card>        source card id, for example G6 (required)
  --name <name>        skill directory name (required, lowercase slug)
  --model <id>         model for the skill turn and the smoke card
  --smoke-card <id>    run this live card with the skill installed
  --verify <command>   repository gate (default: cargo test --offline -p
                       haijiawe-cli)
  --no-verify          skip the repository gate
  --apply              commit the skill after every requested check passes
  --no-tag             do not create `evolve/gen-NNNN` on apply
  --out <dir>          evidence root
  --ledger <file>      run ledger (default: <data-dir>/evolve/ledger.jsonl)
  --no-ledger          do not read or write the ledger
  --dry-run            validate the checkout and print the plan; run no model
  --json               print one JSON object instead of the human report
  -h, --help           print this message

exit: 0 the skill passed every requested check or a proposal is ready, 1 the
codify run failed, 2 usage error
";

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Options {
    brief: PathBuf,
    model: String,
    task: Option<String>,
    verify: Option<String>,
    no_verify: bool,
    apply: bool,
    from_habit: bool,
    dry_run: bool,
    json: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepairReport {
    ok: bool,
    dry_run: bool,
    brief: String,
    task: Option<String>,
    model: String,
    repo: String,
    worktree: String,
    branch: String,
    base: String,
    session: String,
    agent_exit: i32,
    agent_reason: String,
    steps: u64,
    /// Plain-language account of the change, written by the repair turn and
    /// preserved in the report so an `evolved` result never hides what moved.
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_summary: Option<String>,
    changed: bool,
    diffstat: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    patch: Option<String>,
    verify: Check,
    eval: Check,
    applied: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Check {
    command: String,
    ran: bool,
    passed: bool,
    exit_code: Option<i32>,
    tail: String,
    log: Option<String>,
}

impl Check {
    fn skipped(command: impl Into<String>, why: &str) -> Self {
        Self {
            command: command.into(),
            ran: false,
            passed: false,
            exit_code: None,
            tail: why.to_string(),
            log: None,
        }
    }
}

struct ChildReport {
    exit: i32,
    reason: String,
    steps: u64,
    /// The child's final plain-language report. The JSON channel already
    /// carries it as `text`; keeping it here lets the parent show what the
    /// generation changed instead of only a diffstat and `evolved`.
    summary: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CycleReport {
    ok: bool,
    dry_run: bool,
    task: String,
    model: String,
    max_rounds: usize,
    result: String,
    applied: bool,
    run_root: String,
    rounds: Vec<CycleRound>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CycleRound {
    round: usize,
    eval_exit: i32,
    eval_passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    brief: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    eval_log: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair_exit: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair: Option<Value>,
}

struct CycleOptions {
    task: String,
    model: String,
    rounds: usize,
    verify: Option<String>,
    no_verify: bool,
    apply: bool,
    dry_run: bool,
    json: bool,
    out: Option<PathBuf>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EvolveReport {
    ok: bool,
    dry_run: bool,
    baseline: String,
    baseline_recorded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_log: Option<String>,
    model: String,
    max_rounds: usize,
    result: String,
    applied: bool,
    run_root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    best_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    rounds: Vec<EvolveRound>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct EvolveRound {
    round: usize,
    eval_exit: i32,
    eval_passed: bool,
    score: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    brief: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    eval_log: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair_exit: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_eval_exit: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_eval_passed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_score: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_eval_log: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    result: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    applied: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvolveLedgerEntry {
    recorded_at: String,
    repo: String,
    baseline: String,
    model: String,
    commit: String,
    pre_score: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_score: Option<String>,
    result: String,
    applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_task: Option<String>,
    /// For a habit repair, the friction id (`H1`…`H5`). Absent for eval cards.
    #[serde(skip_serializing_if = "Option::is_none")]
    friction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    run_root: String,
}

#[derive(Debug, Serialize)]
struct ReviewCommit {
    hash: String,
    subject: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReviewFile {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    additions: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deletions: Option<u64>,
    category: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReviewCategory {
    name: String,
    files: usize,
    additions: u64,
    deletions: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReviewGeneration {
    label: String,
    ref_name: String,
    commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    recorded_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pre_score: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_score: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    applied: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_summary: Option<String>,
    /// `better`, `worse`, `flat`, `unknown`, or `unrecorded`.
    verdict: String,
    /// `lower-is-better` for raw friction counts, `higher-is-better` for eval
    /// pass counts, `unknown` when the ledger gave no comparable pair.
    direction: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReviewReport {
    ok: bool,
    worse: usize,
    fail_on_worse: bool,
    repo: String,
    from: String,
    to: String,
    from_commit: String,
    to_commit: String,
    commits: Vec<ReviewCommit>,
    stat: String,
    files: Vec<ReviewFile>,
    categories: Vec<ReviewCategory>,
    generations: Vec<ReviewGeneration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger_error: Option<String>,
}

struct ReviewOptions {
    from: Option<String>,
    to: Option<String>,
    ledger: Option<PathBuf>,
    lang: ReviewLang,
    fail_on_worse: bool,
    json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReviewLang {
    Zh,
    En,
}

struct EvolveOptions {
    baseline: Option<PathBuf>,
    model: String,
    rounds: usize,
    verify: Option<String>,
    no_verify: bool,
    apply: bool,
    restore: bool,
    tag: bool,
    dry_run: bool,
    json: bool,
    out: Option<PathBuf>,
    ledger: Option<PathBuf>,
    no_ledger: bool,
}

struct EvalRun {
    exit: i32,
    log: String,
}

struct GrowOptions {
    from: String,
    card: Option<PathBuf>,
    model: String,
    verify: Option<String>,
    no_verify: bool,
    apply: bool,
    tag: bool,
    dry_run: bool,
    json: bool,
    out: Option<PathBuf>,
    ledger: Option<PathBuf>,
    no_ledger: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GrowReport {
    ok: bool,
    dry_run: bool,
    from_card: String,
    new_card: String,
    model: String,
    repo: String,
    worktree: String,
    branch: String,
    base: String,
    session: String,
    agent_exit: i32,
    agent_reason: String,
    steps: u64,
    card_path: Option<String>,
    card_commit: Option<String>,
    offline: Check,
    live: Check,
    #[serde(skip_serializing_if = "Option::is_none")]
    pre_full: Option<Check>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pre_score: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair_exit: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_full: Option<Check>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_score: Option<String>,
    result: String,
    applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger: Option<String>,
    run_root: String,
}

struct CodifyOptions {
    from: String,
    name: String,
    model: String,
    smoke_card: Option<String>,
    verify: Option<String>,
    no_verify: bool,
    apply: bool,
    tag: bool,
    dry_run: bool,
    json: bool,
    out: Option<PathBuf>,
    ledger: Option<PathBuf>,
    no_ledger: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CodifyReport {
    ok: bool,
    dry_run: bool,
    from_card: String,
    name: String,
    model: String,
    repo: String,
    worktree: String,
    branch: String,
    base: String,
    session: String,
    agent_exit: i32,
    agent_reason: String,
    steps: u64,
    skill_path: Option<String>,
    skill_commit: Option<String>,
    install: Check,
    verify: Check,
    #[serde(skip_serializing_if = "Option::is_none")]
    smoke: Option<Check>,
    result: String,
    applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger: Option<String>,
    run_root: String,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        write_usage(stderr);
        return EXIT_USAGE;
    };
    match command {
        "-h" | "--help" | "help" => {
            let _ = stdout.write_all(USAGE.as_bytes());
            EXIT_OK
        }
        "repair" => repair::repair(&args[1..], stdout, stderr),
        "cycle" => cycle::cycle(&args[1..], stdout, stderr),
        "evolve" => evolve::evolve(&args[1..], stdout, stderr),
        "grow" => grow::grow(&args[1..], stdout, stderr),
        "skill" => codify::codify(&args[1..], stdout, stderr),
        "habit" => {
            if args[1..].iter().any(|arg| arg == "--evolve") {
                habit::habit_evolve(&args[1..], stdout, stderr)
            } else {
                crate::habit::run(&args[1..], stdout, stderr)
            }
        }
        "history" => review::history(&args[1..], stdout, stderr),
        "review" => review::review(&args[1..], stdout, stderr),
        other => {
            let _ = writeln!(stderr, "haijiawe self: unknown command {other:?}");
            write_usage(stderr);
            EXIT_USAGE
        }
    }
}

fn write_usage(stderr: &mut dyn Write) {
    let _ = writeln!(stderr, "{}", USAGE.trim_end());
}
