//! `h-agent github ci <status|rerun>`: read PR/CI state and request a rerun.
//!
//! Read-only status can use the token saved by `h-agent github save` or one
//! line on stdin. A rerun is a write and refuses to run without `--yes`; the
//! console asks for the same explicit confirmation before calling the server
//! route.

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

flags:
  --repo <owner/name>  repository slug
  --ref <ref>          branch, tag or SHA (status; optional when --pr is set)
  --pr <number>        pull request number (status)
  --failed-only        rerun only failed jobs (rerun)
  --yes                confirm the workflow rerun (rerun)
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
            "--repo" | "--ref" | "--pr" | "--run" | "--api" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent github ci: {arg} needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                index += 1;
                match arg.as_str() {
                    "--repo" => opt.repo = value.clone(),
                    "--ref" => opt.reference = value.clone(),
                    "--api" => opt.api = value.clone(),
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
                if opt.action == "rerun" && opt.run_id.is_none() {
                    match other.parse::<u64>() {
                        Ok(number) if number > 0 => {
                            opt.run_id = Some(number);
                            continue;
                        }
                        _ => {}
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
    if opt.action == "status" {
        if opt.run_id.is_some() || opt.failed_only || opt.yes {
            let _ = writeln!(
                stderr,
                "h-agent github ci: rerun flags are not valid with `status`\n\n{USAGE}"
            );
            return Err(EXIT_USAGE);
        }
        if opt.pr.is_none() && opt.reference.trim().is_empty() {
            let _ = writeln!(
                stderr,
                "h-agent github ci: status needs --ref or --pr\n\n{USAGE}"
            );
            return Err(EXIT_USAGE);
        }
    } else if opt.action == "rerun" {
        if opt.run_id.is_none() {
            let _ = writeln!(
                stderr,
                "h-agent github ci: rerun needs a workflow run id\n\n{USAGE}"
            );
            return Err(EXIT_USAGE);
        }
        if !opt.yes {
            let _ = writeln!(
                stderr,
                "h-agent github ci: rerun is a GitHub write and requires --yes\n\n{USAGE}"
            );
            return Err(EXIT_USAGE);
        }
        if opt.pr.is_some() || !opt.reference.trim().is_empty() {
            let _ = writeln!(
                stderr,
                "h-agent github ci: status flags are not valid with `rerun`\n\n{USAGE}"
            );
            return Err(EXIT_USAGE);
        }
    }
    Ok(opt)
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
}
