//! `self history` 与习惯审查相关的读数逻辑。
//!
//! 读取账本/会话历史，输出人类可读或 JSON 结果，并提供 `habit_count` 供
//! `habit.rs` 复用；不直接修改仓库或配置。
use super::repair::*;
use super::*;

pub(super) fn history(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(HISTORY_USAGE.as_bytes());
        return EXIT_OK;
    }
    let mut ledger: Option<PathBuf> = None;
    let mut all = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--ledger" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --ledger needs a file\n\n{HISTORY_USAGE}"
                    );
                    return EXIT_USAGE;
                };
                if value.trim().is_empty() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --ledger needs a file\n\n{HISTORY_USAGE}"
                    );
                    return EXIT_USAGE;
                }
                ledger = Some(PathBuf::from(value));
                index += 1;
            }
            "--all" => all = true,
            "--json" => json = true,
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: unknown flag {other:?}\n\n{HISTORY_USAGE}"
                );
                return EXIT_USAGE;
            }
            other => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: unexpected argument {:?}\n\n{HISTORY_USAGE}",
                    one_line(other)
                );
                return EXIT_USAGE;
            }
        }
    }
    let path = match ledger {
        Some(path) => path,
        None => match crate::default_data_dir() {
            Ok(dir) => dir.join("evolve").join("ledger.jsonl"),
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: cannot resolve the default ledger: {}; pass --ledger",
                    err.message()
                );
                return EXIT_FAILURE;
            }
        },
    };
    let path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    };
    let repo = if all {
        None
    } else {
        match primary_repo_root() {
            Ok(path) => Some(path.display().to_string()),
            Err(message) => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: repository: {message}; pass --all to read the whole ledger"
                );
                return EXIT_FAILURE;
            }
        }
    };
    let entries = match read_ledger(&path) {
        Ok(entries) => entries,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self: ledger: {message}");
            return EXIT_FAILURE;
        }
    };
    let selected: Vec<&EvolveLedgerEntry> = entries
        .iter()
        .filter(|entry| {
            repo.as_deref()
                .map(|repo| entry.repo == repo)
                .unwrap_or(true)
        })
        .collect();
    if json {
        let doc = serde_json::json!({
            "repo": repo,
            "ledger": path.display().to_string(),
            "entries": selected,
        });
        return match serde_json::to_string_pretty(&doc) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
                EXIT_OK
            }
            Err(err) => {
                let _ = writeln!(stderr, "h-agent self: json: {err}");
                EXIT_FAILURE
            }
        };
    }
    let _ = writeln!(
        stdout,
        "self history: {} entr{}",
        selected.len(),
        if selected.len() == 1 { "y" } else { "ies" }
    );
    if let Some(repo) = &repo {
        let _ = writeln!(stdout, "  repo:   {repo}");
    }
    let _ = writeln!(stdout, "  ledger: {}", path.display());
    for (index, entry) in selected.iter().enumerate() {
        let score = match &entry.post_score {
            Some(post) => format!("{} -> {post}", entry.pre_score),
            None => entry.pre_score.clone(),
        };
        let generation = entry
            .generation
            .map(|generation| generation.to_string())
            .unwrap_or_else(|| "-".to_string());
        let tag = entry.tag.as_deref().unwrap_or("-");
        let _ = writeln!(
            stdout,
            "  {:>2}  {}  {:<16}  {:<12}  gen {:<4}  {}{}",
            index + 1,
            entry.recorded_at,
            entry.result,
            score,
            generation,
            tag,
            if entry.applied { "  applied" } else { "" }
        );
    }
    EXIT_OK
}

pub(super) fn review(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let usage = match review_help_lang(args) {
            ReviewLang::Zh => REVIEW_USAGE_ZH,
            ReviewLang::En => REVIEW_USAGE,
        };
        let _ = stdout.write_all(usage.as_bytes());
        return EXIT_OK;
    }
    let options = match parse_review(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let lang = options.lang;
    let repo = match primary_repo_root() {
        Ok(path) => path.display().to_string(),
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self review: repository: {message}");
            return EXIT_FAILURE;
        }
    };
    let repo_path = Path::new(&repo);
    let (from, to) = match review_refs(repo_path, options.from.as_deref(), options.to.as_deref()) {
        Ok(pair) => pair,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self review: {message}");
            return EXIT_FAILURE;
        }
    };
    let from_commit = match review_commit(repo_path, &from) {
        Ok(commit) => commit,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self review: from {from}: {message}");
            return EXIT_FAILURE;
        }
    };
    let to_commit = match review_commit(repo_path, &to) {
        Ok(commit) => commit,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self review: to {to}: {message}");
            return EXIT_FAILURE;
        }
    };
    match git_is_ancestor(repo_path, &from_commit, &to_commit) {
        Ok(true) => {}
        Ok(false) => {
            let _ = writeln!(
                stderr,
                "h-agent self review: {from} ({from_commit}) is not an ancestor of {to} ({to_commit}); the review cannot read a reversed or unrelated pair"
            );
            return EXIT_FAILURE;
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self review: {message}");
            return EXIT_FAILURE;
        }
    }
    let range = format!("{from}..{to}");
    let commits = match review_commits(repo_path, &range) {
        Ok(commits) => commits,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self review: commits: {message}");
            return EXIT_FAILURE;
        }
    };
    let files = match review_files(repo_path, &range) {
        Ok(files) => files,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self review: files: {message}");
            return EXIT_FAILURE;
        }
    };
    let stat = match git_text(repo_path, &["diff", "--stat", &range]) {
        Ok(stat) => stat,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent self review: diffstat: {message}");
            return EXIT_FAILURE;
        }
    };
    let categories = review_categories(&files);

    let ledger_path = match options.ledger {
        Some(path) => path,
        None => match crate::default_data_dir() {
            Ok(dir) => dir.join("evolve").join("ledger.jsonl"),
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "h-agent self review: cannot resolve the default ledger: {}; pass --ledger",
                    err.message()
                );
                return EXIT_FAILURE;
            }
        },
    };
    let (entries, ledger_error) = match read_ledger(&ledger_path) {
        Ok(entries) => (entries, None),
        Err(message) => (Vec::new(), Some(message)),
    };
    let from_entry = review_entry(&entries, &repo, &from, &from_commit);
    let to_entry = review_entry(&entries, &repo, &to, &to_commit);
    let generations = vec![
        review_generation("from", &from, &from_commit, from_entry),
        review_generation("to", &to, &to_commit, to_entry),
    ];
    let worse = review_worse_count(&generations);
    let gate_failed = options.fail_on_worse && worse > 0;
    let report = ReviewReport {
        ok: !gate_failed,
        worse,
        fail_on_worse: options.fail_on_worse,
        repo: repo.clone(),
        from,
        to,
        from_commit,
        to_commit,
        commits,
        stat,
        files,
        categories,
        generations,
        ledger: Some(ledger_path.display().to_string()),
        ledger_error,
    };
    if options.json {
        return match serde_json::to_string_pretty(&report) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
                if gate_failed {
                    EXIT_FAILURE
                } else {
                    EXIT_OK
                }
            }
            Err(err) => {
                let _ = writeln!(stderr, "h-agent self review: json: {err}");
                EXIT_FAILURE
            }
        };
    }
    render_review(&report, stdout, lang);
    if gate_failed {
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}

pub(super) fn parse_review(args: &[String], stderr: &mut dyn Write) -> Result<ReviewOptions, i32> {
    let mut options = ReviewOptions {
        from: None,
        to: None,
        ledger: None,
        lang: review_default_lang(),
        fail_on_worse: false,
        json: false,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--from" | "--to" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self review: {arg} needs a git ref\n\n{REVIEW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if !valid_review_ref(value) {
                    let _ = writeln!(
                        stderr,
                        "h-agent self review: {arg} is not a single git ref: {:?}\n\n{REVIEW_USAGE}",
                        one_line(value)
                    );
                    return Err(EXIT_USAGE);
                }
                if arg == "--from" {
                    options.from = Some(value.clone());
                } else {
                    options.to = Some(value.clone());
                }
                index += 1;
            }
            "--ledger" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self review: --ledger needs a file\n\n{REVIEW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self review: --ledger needs a file\n\n{REVIEW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                options.ledger = Some(PathBuf::from(value));
                index += 1;
            }
            "--lang" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self review: --lang needs zh or en\n\n{REVIEW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                let Some(lang) = review_lang(value) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self review: --lang expects zh or en, got {:?}\n\n{REVIEW_USAGE}",
                        one_line(value)
                    );
                    return Err(EXIT_USAGE);
                };
                options.lang = lang;
                index += 1;
            }
            "--fail-on-worse" => options.fail_on_worse = true,
            "--json" => options.json = true,
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "h-agent self review: unknown flag {other:?}\n\n{REVIEW_USAGE}"
                );
                return Err(EXIT_USAGE);
            }
            other => {
                let _ = writeln!(
                    stderr,
                    "h-agent self review: unexpected argument {:?}\n\n{REVIEW_USAGE}",
                    one_line(other)
                );
                return Err(EXIT_USAGE);
            }
        }
    }
    Ok(options)
}

pub(super) fn review_lang(value: &str) -> Option<ReviewLang> {
    let value = value.trim().to_ascii_lowercase();
    if value == "zh" || value.starts_with("zh-") {
        Some(ReviewLang::Zh)
    } else if value == "en" || value.starts_with("en-") {
        Some(ReviewLang::En)
    } else {
        None
    }
}

pub(super) fn review_default_lang() -> ReviewLang {
    std::env::var("H_AGENT_LANG")
        .ok()
        .as_deref()
        .and_then(review_lang)
        .unwrap_or(ReviewLang::Zh)
}

pub(super) fn review_help_lang(args: &[String]) -> ReviewLang {
    let mut lang = review_default_lang();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--lang" {
            if let Some(value) = args.get(index + 1).and_then(|value| review_lang(value)) {
                lang = value;
            }
            index += 1;
        }
        index += 1;
    }
    lang
}

pub(super) fn valid_review_ref(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && !value.starts_with('-')
        && !value.contains("..")
        && !value.chars().any(char::is_whitespace)
}

pub(super) fn review_tags(repo: &Path) -> Result<Vec<String>, String> {
    let raw = git_text(
        repo,
        &["tag", "--list", "evolve/gen-*", "--sort=version:refname"],
    )?;
    Ok(raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

pub(super) fn review_refs(
    repo: &Path,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(String, String), String> {
    let tags = review_tags(repo)?;
    match (from, to) {
        (Some(from), Some(to)) => Ok((from.to_string(), to.to_string())),
        (Some(from), None) => Ok((from.to_string(), "HEAD".to_string())),
        (None, Some(to)) => {
            let from = if let Some(index) = tags.iter().position(|tag| tag == to) {
                index
                    .checked_sub(1)
                    .and_then(|previous| tags.get(previous).cloned())
            } else {
                latest_ancestor_tag(repo, &tags, to)?
            };
            let Some(from) = from else {
                return Err(format!(
                    "cannot find an earlier evolve/gen-* tag before {to}; pass --from"
                ));
            };
            if from == to {
                return Err(format!("{to} has no earlier generation tag; pass --from"));
            }
            Ok((from, to.to_string()))
        }
        (None, None) => {
            let mut ancestors = Vec::new();
            for tag in tags.iter().rev() {
                if git_is_ancestor(repo, tag, "HEAD")? {
                    ancestors.push(tag.clone());
                    if ancestors.len() == 2 {
                        break;
                    }
                }
            }
            if ancestors.len() < 2 {
                return Err(format!(
                    "need at least two evolve/gen-* tags on HEAD's history, found {}; pass --from and --to",
                    ancestors.len()
                ));
            }
            ancestors.reverse();
            Ok((ancestors[0].clone(), ancestors[1].clone()))
        }
    }
}

pub(super) fn latest_ancestor_tag(
    repo: &Path,
    tags: &[String],
    reference: &str,
) -> Result<Option<String>, String> {
    // A non-tag --to may be a branch or a bare commit. Pick the newest
    // generation tag that is actually in its history instead of assuming the
    // newest tag in the repository is its parent.
    for tag in tags.iter().rev() {
        if git_is_ancestor(repo, tag, reference)? {
            return Ok(Some(tag.clone()));
        }
    }
    Ok(None)
}

pub(super) fn review_commit(repo: &Path, reference: &str) -> Result<String, String> {
    git_text(
        repo,
        &["rev-parse", "--verify", &format!("{reference}^{{commit}}")],
    )
}

pub(super) fn review_commits(repo: &Path, range: &str) -> Result<Vec<ReviewCommit>, String> {
    let raw = git_text(repo, &["log", "--format=%h%x09%s", range])?;
    Ok(raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| match line.split_once('\t') {
            Some((hash, subject)) => ReviewCommit {
                hash: hash.trim().to_string(),
                subject: subject.trim().to_string(),
            },
            None => ReviewCommit {
                hash: line.trim().to_string(),
                subject: String::new(),
            },
        })
        .collect())
}

pub(super) fn review_files(repo: &Path, range: &str) -> Result<Vec<ReviewFile>, String> {
    let raw = git_text(repo, &["diff", "--numstat", range])?;
    let mut files = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let additions = parts.next().unwrap_or("").trim().parse::<u64>().ok();
        let deletions = parts.next().unwrap_or("").trim().parse::<u64>().ok();
        let path = parts.next().unwrap_or("").trim();
        if path.is_empty() {
            continue;
        }
        files.push(ReviewFile {
            path: path.to_string(),
            additions,
            deletions,
            category: review_category(path).to_string(),
        });
    }
    Ok(files)
}

pub(super) fn review_category(path: &str) -> &'static str {
    if path.starts_with("tests/")
        || path.contains("/tests/")
        || path.ends_with("_test.rs")
        || path.ends_with(".test.ts")
        || path.ends_with(".test.tsx")
        || path.ends_with(".spec.ts")
        || path.ends_with(".spec.tsx")
    {
        "tests"
    } else if path.starts_with("docs/") {
        "docs"
    } else if path.starts_with("web/") {
        "web"
    } else if path.starts_with("skills/") {
        "skills"
    } else if path.starts_with("crates/")
        || path.starts_with("apps/")
        || path.starts_with("tools/")
        || path.starts_with("scripts/")
    {
        "code"
    } else {
        "other"
    }
}

pub(super) fn review_categories(files: &[ReviewFile]) -> Vec<ReviewCategory> {
    let mut categories = Vec::new();
    for name in ["code", "tests", "docs", "web", "skills", "other"] {
        let selected: Vec<&ReviewFile> =
            files.iter().filter(|file| file.category == name).collect();
        if selected.is_empty() {
            continue;
        }
        categories.push(ReviewCategory {
            name: name.to_string(),
            files: selected.len(),
            additions: selected.iter().filter_map(|file| file.additions).sum(),
            deletions: selected.iter().filter_map(|file| file.deletions).sum(),
        });
    }
    categories
}

pub(super) fn review_entry<'a>(
    entries: &'a [EvolveLedgerEntry],
    repo: &str,
    reference: &str,
    commit: &str,
) -> Option<&'a EvolveLedgerEntry> {
    entries.iter().rev().find(|entry| {
        entry.repo == repo && (entry.tag.as_deref() == Some(reference) || entry.commit == commit)
    })
}

pub(super) fn review_generation(
    label: &str,
    reference: &str,
    commit: &str,
    entry: Option<&EvolveLedgerEntry>,
) -> ReviewGeneration {
    let Some(entry) = entry else {
        return ReviewGeneration {
            label: label.to_string(),
            ref_name: reference.to_string(),
            commit: commit.to_string(),
            recorded_at: None,
            baseline: None,
            pre_score: None,
            post_score: None,
            result: None,
            applied: None,
            tag: None,
            agent_summary: None,
            verdict: "unrecorded".to_string(),
            direction: "unknown".to_string(),
        };
    };
    let (verdict, direction) = review_verdict(entry);
    let agent_summary = review_summary(Path::new(&entry.run_root));
    ReviewGeneration {
        label: label.to_string(),
        ref_name: reference.to_string(),
        commit: commit.to_string(),
        recorded_at: Some(entry.recorded_at.clone()),
        baseline: Some(entry.baseline.clone()),
        pre_score: Some(entry.pre_score.clone()),
        post_score: entry.post_score.clone(),
        result: Some(entry.result.clone()),
        applied: Some(entry.applied),
        tag: entry.tag.clone(),
        agent_summary,
        verdict,
        direction,
    }
}

pub(super) fn review_summary(run_root: &Path) -> Option<String> {
    // A repair run records its directory; habit runs used to record the
    // report.json path. Accept both so an old ledger entry still finds the
    // summary next to its report instead of nesting it under report.json.
    let root = if run_root.is_dir() {
        run_root
    } else if run_root.extension().is_some() {
        run_root.parent().unwrap_or(run_root)
    } else {
        run_root
    };
    fs::read_to_string(root.join("summary.md"))
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

pub(super) fn review_worse_count(generations: &[ReviewGeneration]) -> usize {
    generations
        .iter()
        .filter(|generation| generation.verdict == "worse")
        .count()
}

pub(super) fn review_verdict(entry: &EvolveLedgerEntry) -> (String, String) {
    let Some(post) = entry.post_score.as_deref() else {
        return ("unknown".to_string(), "unknown".to_string());
    };
    if entry.baseline.starts_with("habit:") || entry.baseline.starts_with("habit/") {
        let (Some(pre), Some(post)) = (habit_count(&entry.pre_score), habit_count(post)) else {
            return ("unknown".to_string(), "lower-is-better".to_string());
        };
        let verdict = if post < pre {
            "better"
        } else if post > pre {
            "worse"
        } else {
            "flat"
        };
        return (verdict.to_string(), "lower-is-better".to_string());
    }
    let (Some(pre), Some(post)) = (eval_fraction(&entry.pre_score), eval_fraction(post)) else {
        return ("unknown".to_string(), "unknown".to_string());
    };
    let left = u128::from(pre.0) * u128::from(post.1);
    let right = u128::from(post.0) * u128::from(pre.1);
    let verdict = if right > left {
        "better"
    } else if right < left {
        "worse"
    } else {
        "flat"
    };
    (verdict.to_string(), "higher-is-better".to_string())
}

pub(super) fn habit_count(score: &str) -> Option<u64> {
    score.rsplit('=').next()?.trim().parse().ok()
}

pub(super) fn eval_fraction(score: &str) -> Option<(u64, u64)> {
    let (passed, total) = score.split_once('/')?;
    Some((passed.trim().parse().ok()?, total.trim().parse().ok()?))
}

pub(super) fn render_review(report: &ReviewReport, stdout: &mut dyn Write, lang: ReviewLang) {
    let zh = lang == ReviewLang::Zh;
    let t = |zh_text: &'static str, en_text: &'static str| {
        if zh {
            zh_text
        } else {
            en_text
        }
    };
    if zh {
        let _ = writeln!(
            stdout,
            "self review（只读审核）: {}..{}",
            report.from, report.to
        );
    } else {
        let _ = writeln!(stdout, "self review: {}..{}", report.from, report.to);
    }
    let _ = writeln!(stdout, "  {}: {}", t("仓库", "repo"), report.repo);
    let _ = writeln!(
        stdout,
        "  {}: {} ({}..{})",
        t("提交", "commits"),
        report.commits.len(),
        &report.from_commit[..report.from_commit.len().min(12)],
        &report.to_commit[..report.to_commit.len().min(12)]
    );
    for commit in &report.commits {
        let _ = writeln!(stdout, "    {}  {}", commit.hash, commit.subject);
    }
    let additions: u64 = report.files.iter().filter_map(|file| file.additions).sum();
    let deletions: u64 = report.files.iter().filter_map(|file| file.deletions).sum();
    let _ = writeln!(
        stdout,
        "  {}: {} {}, +{} -{}",
        t("差异", "diff"),
        report.files.len(),
        t("个文件", "files"),
        additions,
        deletions
    );
    for category in &report.categories {
        let category_name: String = match category.name.as_str() {
            "code" => t("代码", "code").to_string(),
            "tests" => t("测试", "tests").to_string(),
            "docs" => t("文档", "docs").to_string(),
            "web" => t("前端", "web").to_string(),
            "skills" => t("技能", "skills").to_string(),
            other => other.to_string(),
        };
        let _ = writeln!(
            stdout,
            "    {:<6} {:>4} {}  +{} -{}",
            category_name,
            category.files,
            t("个文件", "files"),
            category.additions,
            category.deletions
        );
    }
    for generation in &report.generations {
        let label: String = match generation.label.as_str() {
            "from" => t("起点", "from").to_string(),
            "to" => t("终点", "to").to_string(),
            other => other.to_string(),
        };
        let _ = writeln!(
            stdout,
            "  {}: {} @ {}",
            label,
            generation.ref_name,
            &generation.commit[..generation.commit.len().min(12)]
        );
        if generation.verdict == "unrecorded" {
            let _ = writeln!(
                stdout,
                "    {}: {}",
                t("账本", "ledger"),
                if zh {
                    format!("没有标记为 {} 的条目", generation.ref_name)
                } else {
                    format!("no entry tagged {}", generation.ref_name)
                }
            );
            continue;
        }
        let score = match &generation.post_score {
            Some(post) => format!(
                "{} -> {}",
                generation.pre_score.as_deref().unwrap_or("-"),
                post
            ),
            None => format!(
                "{} -> {}",
                generation.pre_score.as_deref().unwrap_or("-"),
                t("(未复测)", "(not rechecked)")
            ),
        };
        let verdict: String = match generation.verdict.as_str() {
            "better" => t("变好", "better").to_string(),
            "worse" => t("变差", "worse").to_string(),
            "flat" => t("持平", "flat").to_string(),
            "unrecorded" => t("未记账", "unrecorded").to_string(),
            other => other.to_string(),
        };
        let direction = match generation.direction.as_str() {
            "lower-is-better" => t(
                "原始摩擦计数，越低越好",
                "raw friction count; lower is better",
            ),
            "higher-is-better" => t("通过数/总数，越高越好", "passed/total; higher is better"),
            _ => t("方向未知", "direction unknown"),
        };
        let _ = writeln!(
            stdout,
            "    {}:  {}  {} ({})",
            t("分数", "score"),
            score,
            verdict,
            direction
        );
        if let Some(result) = &generation.result {
            let result_text: String = if result == "evolved" && generation.verdict == "worse" {
                // Old ledger entries used `evolved` for any applied repair. Do
                // not keep calling it evolution when the recorded score moved
                // the wrong way; the verdict is the stronger fact.
                t("已应用（复测变差）", "applied (recheck worse)").to_string()
            } else {
                match result.as_str() {
                    "evolved" => t("已进化", "evolved").to_string(),
                    "evolved-flat" => t("已应用（持平）", "evolved-flat").to_string(),
                    "applied-unverified" => t("已应用（未复测）", "applied-unverified").to_string(),
                    "rejected" => t("已拒绝", "rejected").to_string(),
                    "recheck-unknown" => t("复测无法判定", "recheck-unknown").to_string(),
                    "repair-failed" => t("修复失败", "repair-failed").to_string(),
                    "dry-run" => t("试运行", "dry-run").to_string(),
                    "already-capable" => t("已具备", "already-capable").to_string(),
                    other => other.to_string(),
                }
            };
            let _ = writeln!(
                stdout,
                "    {}: {}{}",
                t("结果", "result"),
                result_text,
                if generation.applied.unwrap_or(false) {
                    t("  已应用", "  applied")
                } else {
                    ""
                }
            );
        }
        if let Some(summary) = &generation.agent_summary {
            let _ = writeln!(stdout, "    {}:", t("变更", "change"));
            for line in summary.lines() {
                let _ = writeln!(stdout, "      {line}");
            }
        } else {
            let _ = writeln!(
                stdout,
                "    {}: {}",
                t("变更", "change"),
                t(
                    "这一代没有记录 summary.md",
                    "no summary.md recorded for this generation"
                )
            );
        }
    }
    let better = report
        .generations
        .iter()
        .filter(|generation| generation.verdict == "better")
        .count();
    let worse = report
        .generations
        .iter()
        .filter(|generation| generation.verdict == "worse")
        .count();
    let flat = report
        .generations
        .iter()
        .filter(|generation| generation.verdict == "flat")
        .count();
    let unknown = report
        .generations
        .iter()
        .filter(|generation| generation.verdict == "unknown" || generation.verdict == "unrecorded")
        .count();
    if zh {
        let _ = writeln!(
            stdout,
            "  判定: {} 变好，{} 变差，{} 持平，{} 未知",
            better, worse, flat, unknown
        );
    } else {
        let _ = writeln!(
            stdout,
            "  verdict: {} better, {} worse, {} flat, {} unknown",
            better, worse, flat, unknown
        );
    }
    if report.fail_on_worse {
        if report.worse > 0 {
            if zh {
                let _ = writeln!(stdout, "  门禁: 失败（{} 代变差）", report.worse);
            } else {
                let _ = writeln!(stdout, "  gate: failed ({} worse)", report.worse);
            }
        } else if zh {
            let _ = writeln!(stdout, "  门禁: 通过（没有变差）");
        } else {
            let _ = writeln!(stdout, "  gate: passed (no worse generation)");
        }
    }
    if !report.stat.is_empty() {
        let _ = writeln!(stdout, "  {}:", t("文件", "files"));
        for line in report.stat.lines() {
            let _ = writeln!(stdout, "    {}", line.trim_start());
        }
    }
    if let Some(ledger) = &report.ledger {
        let _ = writeln!(stdout, "  {}:  {ledger}", t("账本", "ledger"));
    }
    if let Some(error) = &report.ledger_error {
        let _ = writeln!(
            stdout,
            "  {}: {}: {error}",
            t("警告", "warning"),
            t("账本", "ledger")
        );
    }
}
