//! `h-agent github`: the one GitHub token the console can remember.
//!
//! This is the command-line half of [`crate::github_credential`]. `save` exists
//! only with `--token-stdin`: a token in argv is visible to every same-user
//! process, which is the problem the credential store is meant to avoid.

use std::io::Write;

use crate::github_credential;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: h-agent github <command> [flags]

The GitHub token used by `h-agent pr --publish` when no --token-stdin is given.
It is stored in the operating system's credential store (Windows Credential
Manager in this build), never in a file, and status never prints it.

commands:
  status              report whether a token is saved
  save --token-stdin  read one token line from stdin and save it
  remove              delete the saved token
  ci status …         read PR/review state, check-runs and workflow runs
  ci rerun <run-id> --repo <owner/name> --yes [--failed-only]
                      ask GitHub to rerun one workflow run (explicit write)

flags:
  --token-stdin       read the token from stdin (save only; never argv)
  --json              print one JSON object
  -h, --help          this message

exit codes: 0 ok, 1 the credential store failed, 2 usage
";

#[derive(Debug, Default)]
struct Options {
    command: String,
    token_stdin: bool,
    json: bool,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    if args.first().map(String::as_str) == Some("ci") {
        return crate::github_ci_cmd::run(&args[1..], stdout, stderr);
    }
    let opt = match parse(args, stderr) {
        Ok(opt) => opt,
        Err(code) => return code,
    };
    match opt.command.as_str() {
        "status" => status(&opt, stdout, stderr),
        "save" => save(&opt, stdout, stderr),
        "remove" => remove(&opt, stdout, stderr),
        other => {
            let _ = writeln!(
                stderr,
                "h-agent github: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut opt = Options::default();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--json" => opt.json = true,
            "--token-stdin" => opt.token_stdin = true,
            "-h" | "-help" | "--help" => {
                // `wants_help` handles this before parsing; keeping the arm
                // means a future caller that skips it still gets a help exit.
                return Err(EXIT_OK);
            }
            other if other.starts_with('-') => {
                let _ = writeln!(stderr, "h-agent github: unknown flag {other}\n\n{USAGE}");
                return Err(EXIT_USAGE);
            }
            other if opt.command.is_empty() => opt.command = other.to_string(),
            other => {
                let _ = writeln!(
                    stderr,
                    "h-agent github: unexpected argument {other:?}\n\n{USAGE}"
                );
                return Err(EXIT_USAGE);
            }
        }
    }
    if opt.command.is_empty() {
        let _ = stderr.write_all(USAGE.as_bytes());
        return Err(EXIT_USAGE);
    }
    if opt.token_stdin && opt.command != "save" {
        let _ = writeln!(
            stderr,
            "h-agent github: --token-stdin is only valid with `save`\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    Ok(opt)
}

fn status(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    match github_credential::status() {
        Ok(status) if opt.json => crate::write_json(stdout, stderr, "github", &status),
        Ok(status) => {
            let _ = writeln!(stdout, "{}", status.note);
            EXIT_OK
        }
        Err(error) => fail(stderr, &error),
    }
}

fn save(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if !opt.token_stdin {
        let _ = writeln!(
            stderr,
            "h-agent github: save requires --token-stdin (a token in argv is visible to other processes)\n\n{USAGE}"
        );
        return EXIT_USAGE;
    }
    let mut line = String::new();
    if let Err(error) = std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line) {
        return fail(
            stderr,
            &format!("read the GitHub token from stdin: {error}"),
        );
    }
    if line.trim().is_empty() {
        return fail(stderr, "no GitHub token was read from stdin");
    }
    match github_credential::save(&line) {
        Ok(status) if opt.json => crate::write_json(stdout, stderr, "github", &status),
        Ok(status) => {
            let _ = writeln!(stdout, "{}", status.note);
            EXIT_OK
        }
        Err(error) => fail(stderr, &error),
    }
}

fn remove(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let removed = match github_credential::remove() {
        Ok(removed) => removed,
        Err(error) => return fail(stderr, &error),
    };
    let status = match github_credential::status() {
        Ok(status) => status,
        Err(error) => return fail(stderr, &error),
    };
    if opt.json {
        return crate::write_json(stdout, stderr, "github", &status);
    }
    if removed {
        let _ = writeln!(stdout, "the saved GitHub token was removed");
    } else {
        let _ = writeln!(stdout, "no GitHub token was saved");
    }
    EXIT_OK
}

fn fail(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "h-agent github: {message}");
    EXIT_FAILURE
}
