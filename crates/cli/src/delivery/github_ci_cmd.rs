//! `h-agent github ci <status|rerun|review|comment|merge>`: read PR/CI state,
//! request a rerun, submit a review or comment and merge a pull request.
//!
//! Read-only status can use the token saved by `h-agent github save` or one
//! line on stdin. Every write refuses to run without `--yes`; the console asks
//! for the same explicit confirmation before calling the server route.

use std::io::Write;

use crate::github_ci::{self, DEFAULT_API};
use crate::github_credential;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: h-agent github ci <command> [flags]

commands:
  status --repo <owner/name> [--ref <branch|tag|sha>] [--pr <number>]
         Report the combined state, check-runs, workflow runs and (with --pr)
         the pull request's review queue.
  rerun <run-id> --repo <owner/name> --yes [--failed-only]
         Ask GitHub to rerun one workflow run. --yes is required.
  review <pr> --repo <owner/name> --event approve|request-changes|comment
         [--body <text> | --body-file <path>] --yes
         Submit one pull-request review. --yes is required.
  comment <pr> --repo <owner/name> (--body <text> | --body-file <path>) --yes
         Post one conversation comment on a pull request. --yes is required.
  merge <pr> --repo <owner/name> [--method merge|squash|rebase] --yes
         Merge one pull request. --yes is required.

flags:
  --repo <owner/name>  repository slug
  --ref <ref>          branch, tag or SHA (status; optional when --pr is set)
  --pr <number>        pull request number (status, review, comment, merge)
  --failed-only        rerun only failed jobs (rerun)
  --event <event>      review verdict: approve, request-changes or comment
  --body <text>        review or comment body; `-` reads it from stdin
  --body-file <path>   read the review or comment body from a UTF-8 file
  --method <method>    merge method: merge, squash or rebase (default merge)
  --yes                confirm the GitHub write (rerun, review, comment, merge)
  --api <url>          API base; defaults to https://api.github.com
  --token-stdin        read one token line from stdin instead of the saved one
  --json               print one JSON object
  -h, --help           this message

exit codes: 0 ok, 1 GitHub or credential failure, 2 usage
";

#[derive(Debug, Default)]
struct Options {
    action: String,
    repo: String,
    reference: String,
    pr: Option<u64>,
    run_id: Option<u64>,
    failed_only: bool,
    yes: bool,
    event: String,
    body: String,
    body_file: String,
    method: String,
    api: String,
    token_stdin: bool,
    json: bool,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let opt = match parse(args, stderr) {
        Ok(opt) => opt,
        Err(code) => return code,
    };
    match opt.action.as_str() {
        "status" => status(&opt, stdout, stderr),
        "rerun" => rerun(&opt, stdout, stderr),
        "review" => review(&opt, stdout, stderr),
        "comment" => comment(&opt, stdout, stderr),
        "merge" => merge(&opt, stdout, stderr),
        other => {
            let _ = writeln!(
                stderr,
                "h-agent github ci: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut opt = Options {
        api: DEFAULT_API.to_string(),
        method: "merge".to_string(),
        ..Options::default()
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--json" => opt.json = true,
            "--token-stdin" => opt.token_stdin = true,
            "--failed-only" => opt.failed_only = true,
            "--yes" => opt.yes = true,
            "-h" | "-help" | "--help" => return Err(EXIT_OK),
            "--repo" | "--ref" | "--pr" | "--run" | "--api" | "--event" | "--body"
            | "--body-file" | "--method" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent github ci: {arg} needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                index += 1;
                match arg.as_str() {
                    "--repo" => opt.repo = value.clone(),
                    "--ref" => opt.reference = value.clone(),
                    "--api" => opt.api = value.clone(),
                    "--event" => opt.event = value.clone(),
                    "--body" => opt.body = value.clone(),
                    "--body-file" => opt.body_file = value.clone(),
                    "--method" => opt.method = value.clone(),
                    "--pr" => match value.trim().parse::<u64>() {
                        Ok(number) if number > 0 => opt.pr = Some(number),
                        _ => {
                            let _ = writeln!(
                                stderr,
                                "h-agent github ci: --pr needs a positive number\n\n{USAGE}"
                            );
                            return Err(EXIT_USAGE);
                        }
                    },
                    "--run" => match value.trim().parse::<u64>() {
                        Ok(number) if number > 0 => opt.run_id = Some(number),
                        _ => {
                            let _ = writeln!(
                                stderr,
                                "h-agent github ci: --run needs a positive number\n\n{USAGE}"
                            );
                            return Err(EXIT_USAGE);
                        }
                    },
                    _ => {}
                }
            }
            other if other.starts_with('-') => {
                let _ = writeln!(stderr, "h-agent github ci: unknown flag {other}\n\n{USAGE}");
                return Err(EXIT_USAGE);
            }
            other if opt.action.is_empty() => opt.action = other.to_string(),
            other => {
                let positional = match opt.action.as_str() {
                    "rerun" => Some(("run", &mut opt.run_id)),
                    "review" | "comment" | "merge" => Some(("pr", &mut opt.pr)),
                    _ => None,
                };
                if let Some((_, slot)) = positional {
                    if slot.is_none() {
                        if let Ok(number) = other.parse::<u64>() {
                            if number > 0 {
                                *slot = Some(number);
                                continue;
                            }
                        }
                    }
                }
                let _ = writeln!(
                    stderr,
                    "h-agent github ci: unexpected argument {other:?}\n\n{USAGE}"
                );
                return Err(EXIT_USAGE);
            }
        }
    }
    if opt.action.is_empty() {
        let _ = stderr.write_all(USAGE.as_bytes());
        return Err(EXIT_USAGE);
    }
    if opt.repo.trim().is_empty() {
        let _ = writeln!(stderr, "h-agent github ci: --repo is required\n\n{USAGE}");
        return Err(EXIT_USAGE);
    }
    match opt.action.as_str() {
        "status" => {
            if opt.run_id.is_some()
                || opt.failed_only
                || opt.yes
                || !opt.event.is_empty()
                || !opt.body.is_empty()
                || !opt.body_file.is_empty()
                || opt.method != "merge"
            {
                return usage_fail(stderr, "write flags are not valid with `status`");
            }
            if opt.pr.is_none() && opt.reference.trim().is_empty() {
                return usage_fail(stderr, "status needs --ref or --pr");
            }
        }
        "rerun" => {
            if opt.run_id.is_none() {
                return usage_fail(stderr, "rerun needs a workflow run id");
            }
            if !opt.yes {
                return usage_fail(stderr, "rerun is a GitHub write and requires --yes");
            }
            if opt.pr.is_some()
                || !opt.reference.trim().is_empty()
                || !opt.event.is_empty()
                || !opt.body.is_empty()
                || !opt.body_file.is_empty()
                || opt.method != "merge"
            {
                return usage_fail(stderr, "status/review flags are not valid with `rerun`");
            }
        }
        "review" => {
            if opt.pr.is_none() {
                return usage_fail(stderr, "review needs a pull request number");
            }
            if opt.event.trim().is_empty() {
                return usage_fail(
                    stderr,
                    "review needs --event approve|request-changes|comment",
                );
            }
            let event = match github_ci::review_event_name(&opt.event) {
                Ok(event) => event,
                Err(error) => return usage_fail(stderr, &error),
            };
            if !opt.body.is_empty() && !opt.body_file.trim().is_empty() {
                return usage_fail(stderr, "use either --body or --body-file, not both");
            }
            if event != "APPROVE" && opt.body.trim().is_empty() && opt.body_file.trim().is_empty() {
                return usage_fail(
                    stderr,
                    "review needs --body or --body-file for request-changes and comment",
                );
            }
            if !opt.yes {
                return usage_fail(stderr, "review is a GitHub write and requires --yes");
            }
            if opt.run_id.is_some()
                || opt.failed_only
                || !opt.reference.trim().is_empty()
                || opt.method != "merge"
            {
                return usage_fail(stderr, "status/rerun flags are not valid with `review`");
            }
        }
        "comment" => {
            if opt.pr.is_none() {
                return usage_fail(stderr, "comment needs a pull request number");
            }
            if !opt.body.is_empty() && !opt.body_file.trim().is_empty() {
                return usage_fail(stderr, "use either --body or --body-file, not both");
            }
            if opt.body.trim().is_empty() && opt.body_file.trim().is_empty() {
                return usage_fail(stderr, "comment needs --body or --body-file");
            }
            if !opt.yes {
                return usage_fail(stderr, "comment is a GitHub write and requires --yes");
            }
            if opt.run_id.is_some()
                || opt.failed_only
                || !opt.reference.trim().is_empty()
                || !opt.event.is_empty()
                || opt.method != "merge"
            {
                return usage_fail(stderr, "status/rerun flags are not valid with `comment`");
            }
        }
        "merge" => {
            if opt.pr.is_none() {
                return usage_fail(stderr, "merge needs a pull request number");
            }
            if let Err(error) = github_ci::merge_method_name(&opt.method) {
                return usage_fail(stderr, &error);
            }
            if !opt.yes {
                return usage_fail(stderr, "merge is a GitHub write and requires --yes");
            }
            if opt.run_id.is_some()
                || opt.failed_only
                || !opt.reference.trim().is_empty()
                || !opt.event.is_empty()
                || !opt.body.is_empty()
                || !opt.body_file.is_empty()
            {
                return usage_fail(stderr, "status/rerun flags are not valid with `merge`");
            }
        }
        _ => {}
    }
    Ok(opt)
}

fn usage_fail(stderr: &mut dyn Write, message: &str) -> Result<Options, i32> {
    let _ = writeln!(stderr, "h-agent github ci: {message}\n\n{USAGE}");
    Err(EXIT_USAGE)
}

fn resolve_token(token_stdin: bool) -> Result<String, String> {
    if token_stdin {
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line)
            .map_err(|err| format!("read the GitHub token from stdin: {err}"))?;
        if line.trim().is_empty() {
            return Err("--token-stdin received an empty token".to_string());
        }
        return github_credential::validate(&line).map(str::to_string);
    }
    match github_credential::load()? {
        Some(token) => github_credential::validate(&token).map(str::to_string),
        None => Err(
            "no GitHub token is saved; run `h-agent github save --token-stdin` or pass --token-stdin"
                .to_string(),
        ),
    }
}

fn status(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let token = match resolve_token(opt.token_stdin) {
        Ok(token) => token,
        Err(error) => return fail(stderr, &error),
    };
    let status = match github_ci::status(&opt.api, &opt.repo, &opt.reference, opt.pr, &token) {
        Ok(status) => status,
        Err(error) => return fail(stderr, &error),
    };
    if opt.json {
        return crate::write_json(stdout, stderr, "github", &status);
    }
    let _ = writeln!(stdout, "{} {} @ {}", status.repo, status.state, status.sha);
    if let Some(pull) = &status.pr {
        let _ = writeln!(
            stdout,
            "PR #{} {} [{}]{}",
            pull.number,
            pull.title,
            pull.state,
            if pull.draft { " draft" } else { "" }
        );
        if !pull.requested.is_empty() {
            let _ = writeln!(stdout, "requested reviewers: {}", pull.requested.join(", "));
        }
        for review in &pull.reviews {
            let _ = writeln!(stdout, "review {} {}", review.author, review.state);
        }
    }
    for check in &status.checks {
        let _ = writeln!(
            stdout,
            "check {} {} {}",
            check.name,
            check.status,
            check.conclusion.as_deref().unwrap_or("-")
        );
    }
    for run in &status.runs {
        let _ = writeln!(
            stdout,
            "run #{} {} {} {}",
            run.id,
            run.name,
            run.status,
            run.conclusion.as_deref().unwrap_or("-")
        );
    }
    EXIT_OK
}

fn rerun(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(run_id) = opt.run_id else {
        return fail(stderr, "rerun needs a workflow run id");
    };
    let token = match resolve_token(opt.token_stdin) {
        Ok(token) => token,
        Err(error) => return fail(stderr, &error),
    };
    if let Err(error) = github_ci::rerun(&opt.api, &opt.repo, run_id, opt.failed_only, &token) {
        return fail(stderr, &error);
    }
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "github",
            &serde_json::json!({
                "repo": opt.repo.trim(),
                "runId": run_id,
                "failedOnly": opt.failed_only,
                "accepted": true,
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "queued rerun for workflow run {run_id}{}",
        if opt.failed_only {
            " (failed jobs only)"
        } else {
            ""
        }
    );
    EXIT_OK
}

fn action_body(opt: &Options) -> Result<String, String> {
    if !opt.body_file.trim().is_empty() {
        let path = opt.body_file.trim();
        return std::fs::read_to_string(path)
            .map_err(|err| format!("read --body-file {path}: {err}"));
    }
    if opt.body == "-" {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin().lock(), &mut text)
            .map_err(|err| format!("read body from stdin: {err}"))?;
        return Ok(text);
    }
    Ok(opt.body.clone())
}

fn emit_receipt(
    opt: &Options,
    receipt: &github_ci::CiActionReceipt,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if opt.json {
        return crate::write_json(stdout, stderr, "github", receipt);
    }
    let mut detail = String::new();
    if !receipt.url.is_empty() {
        detail.push(' ');
        detail.push_str(&receipt.url);
    }
    if !receipt.sha.is_empty() {
        detail.push_str(&format!(" @ {}", receipt.sha));
    }
    if !receipt.message.is_empty() {
        detail.push_str(&format!(" ({})", receipt.message));
    }
    let _ = writeln!(
        stdout,
        "{} {}#{}: {}{}",
        receipt.action, receipt.repo, receipt.pr, receipt.state, detail
    );
    EXIT_OK
}

fn review(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(pr) = opt.pr else {
        return fail(stderr, "review needs a pull request number");
    };
    let token = match resolve_token(opt.token_stdin) {
        Ok(token) => token,
        Err(error) => return fail(stderr, &error),
    };
    let body = match action_body(opt) {
        Ok(body) => body,
        Err(error) => return fail(stderr, &error),
    };
    match github_ci::review(&opt.api, &opt.repo, pr, &opt.event, &body, &token) {
        Ok(receipt) => emit_receipt(opt, &receipt, stdout, stderr),
        Err(error) => fail(stderr, &error),
    }
}

fn comment(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(pr) = opt.pr else {
        return fail(stderr, "comment needs a pull request number");
    };
    let token = match resolve_token(opt.token_stdin) {
        Ok(token) => token,
        Err(error) => return fail(stderr, &error),
    };
    let body = match action_body(opt) {
        Ok(body) => body,
        Err(error) => return fail(stderr, &error),
    };
    match github_ci::comment(&opt.api, &opt.repo, pr, &body, &token) {
        Ok(receipt) => emit_receipt(opt, &receipt, stdout, stderr),
        Err(error) => fail(stderr, &error),
    }
}

fn merge(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(pr) = opt.pr else {
        return fail(stderr, "merge needs a pull request number");
    };
    let token = match resolve_token(opt.token_stdin) {
        Ok(token) => token,
        Err(error) => return fail(stderr, &error),
    };
    match github_ci::merge(&opt.api, &opt.repo, pr, &opt.method, &token) {
        Ok(receipt) => emit_receipt(opt, &receipt, stdout, stderr),
        Err(error) => fail(stderr, &error),
    }
}

fn fail(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "h-agent github ci: {message}");
    EXIT_FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(args: &[&str]) -> Options {
        let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut err = Vec::new();
        parse(&owned, &mut err).expect("parse")
    }

    fn parse_err(args: &[&str]) -> i32 {
        let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut err = Vec::new();
        match parse(&owned, &mut err) {
            Ok(_) => panic!("expected usage error"),
            Err(code) => code,
        }
    }

    #[test]
    fn status_accepts_ref_or_pr() {
        let opt = parse_ok(&["status", "--repo", "o/r", "--ref", "main"]);
        assert_eq!(opt.action, "status");
        assert_eq!(opt.reference, "main");
        assert_eq!(opt.api, "https://api.github.com");
        let opt = parse_ok(&["status", "--repo", "o/r", "--pr", "12", "--json"]);
        assert_eq!(opt.pr, Some(12));
        assert!(opt.json);
        assert_eq!(parse_err(&["status", "--repo", "o/r"]), EXIT_USAGE);
        assert_eq!(
            parse_err(&["status", "--repo", "o/r", "--ref", "main", "--pr", "0"]),
            EXIT_USAGE
        );
    }

    #[test]
    fn rerun_requires_yes_and_a_positive_id() {
        let opt = parse_ok(&["rerun", "42", "--repo", "o/r", "--yes", "--failed-only"]);
        assert_eq!(opt.run_id, Some(42));
        assert!(opt.yes);
        assert!(opt.failed_only);
        assert_eq!(parse_err(&["rerun", "42", "--repo", "o/r"]), EXIT_USAGE);
        assert_eq!(parse_err(&["rerun", "--repo", "o/r", "--yes"]), EXIT_USAGE);
        let opt = parse_ok(&["rerun", "--run", "7", "--repo", "o/r", "--yes"]);
        assert_eq!(opt.run_id, Some(7));
    }

    #[test]
    fn review_comment_and_merge_require_confirmation_and_a_pr() {
        let opt = parse_ok(&[
            "review", "12", "--repo", "o/r", "--event", "approve", "--yes", "--json",
        ]);
        assert_eq!(opt.pr, Some(12));
        assert_eq!(opt.event, "approve");
        assert!(opt.yes);
        assert_eq!(
            parse_err(&["review", "12", "--repo", "o/r", "--event", "approve"]),
            EXIT_USAGE
        );
        assert_eq!(
            parse_err(&["review", "--repo", "o/r", "--event", "approve", "--yes"]),
            EXIT_USAGE
        );
        assert_eq!(
            parse_err(&["review", "12", "--repo", "o/r", "--yes"]),
            EXIT_USAGE
        );
        assert_eq!(
            parse_err(&[
                "review",
                "12",
                "--repo",
                "o/r",
                "--event",
                "request-changes",
                "--yes",
            ]),
            EXIT_USAGE
        );
        let opt = parse_ok(&[
            "review",
            "12",
            "--repo",
            "o/r",
            "--event",
            "request-changes",
            "--body-file",
            "review.md",
            "--yes",
        ]);
        assert_eq!(opt.body_file, "review.md");

        assert_eq!(
            parse_err(&["comment", "12", "--repo", "o/r", "--body", "hi"]),
            EXIT_USAGE
        );
        assert_eq!(
            parse_err(&["comment", "12", "--repo", "o/r", "--yes"]),
            EXIT_USAGE
        );
        let opt = parse_ok(&["comment", "12", "--repo", "o/r", "--body", "hi", "--yes"]);
        assert_eq!(opt.body, "hi");

        assert_eq!(parse_err(&["merge", "12", "--repo", "o/r"]), EXIT_USAGE);
        assert_eq!(
            parse_err(&[
                "merge",
                "12",
                "--repo",
                "o/r",
                "--method",
                "fast-forward",
                "--yes"
            ]),
            EXIT_USAGE
        );
        let opt = parse_ok(&[
            "merge", "12", "--repo", "o/r", "--method", "squash", "--yes",
        ]);
        assert_eq!(opt.method, "squash");
        assert_eq!(opt.pr, Some(12));
    }
}
