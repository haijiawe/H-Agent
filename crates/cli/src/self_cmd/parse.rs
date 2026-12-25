//! Flag parsing for the `self` subcommands, one parser per command.

use super::*;

pub(super) fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut brief: Option<PathBuf> = None;
    let mut model = String::new();
    let mut task: Option<String> = None;
    let mut verify: Option<String> = None;
    let mut no_verify = false;
    let mut apply = false;
    let mut from_habit = false;
    let mut dry_run = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--model" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent self: --model needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                model = value.clone();
                index += 1;
            }
            "--task" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent self: --task needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() {
                    let _ = writeln!(stderr, "h-agent self: --task needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                }
                if task.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: only one --task may be given\n\n{USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                task = Some(value.clone());
                index += 1;
            }
            "--verify" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent self: --verify needs a command\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() {
                    let _ = writeln!(stderr, "h-agent self: --verify needs a command\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                }
                verify = Some(value.clone());
                index += 1;
            }
            "--no-verify" => no_verify = true,
            "--from-habit" => from_habit = true,
            "--apply" => apply = true,
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            "-h" | "--help" => {
                let _ = writeln!(stderr, "{}", USAGE.trim_end());
                return Err(EXIT_OK);
            }
            other if other.starts_with('-') => {
                let _ = writeln!(stderr, "h-agent self: unknown flag {other:?}\n\n{USAGE}");
                return Err(EXIT_USAGE);
            }
            other => {
                if brief.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: unexpected argument {:?}\n\n{USAGE}",
                        one_line(other)
                    );
                    return Err(EXIT_USAGE);
                }
                brief = Some(PathBuf::from(other));
            }
        }
    }
    if no_verify && verify.is_some() {
        let _ = writeln!(
            stderr,
            "h-agent self: --no-verify and --verify cannot be combined\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    let Some(brief) = brief else {
        let _ = writeln!(
            stderr,
            "h-agent self: repair needs a brief directory\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    };
    Ok(Options {
        brief,
        model,
        task,
        verify,
        no_verify,
        apply,
        from_habit,
        dry_run,
        json,
    })
}

pub(super) fn parse_cycle(args: &[String], stderr: &mut dyn Write) -> Result<CycleOptions, i32> {
    let mut task: Option<String> = None;
    let mut model = String::new();
    let mut rounds = 1usize;
    let mut verify: Option<String> = None;
    let mut no_verify = false;
    let mut apply = false;
    let mut dry_run = false;
    let mut json = false;
    let mut out: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--task" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --task needs a value\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() || task.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: exactly one non-empty --task is required\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                task = Some(value.clone());
                index += 1;
            }
            "--model" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --model needs a value\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                model = value.clone();
                index += 1;
            }
            "--rounds" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --rounds needs a value\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                let Ok(parsed) = value.parse::<usize>() else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --rounds must be an integer from 1 to 5\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if !(1..=5).contains(&parsed) {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --rounds must be from 1 to 5\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                rounds = parsed;
                index += 1;
            }
            "--verify" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --verify needs a command\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --verify needs a command\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                verify = Some(value.clone());
                index += 1;
            }
            "--out" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --out needs a directory\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --out needs a directory\n\n{CYCLE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                out = Some(PathBuf::from(value));
                index += 1;
            }
            "--no-verify" => no_verify = true,
            "--apply" => apply = true,
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            "-h" | "--help" => {
                let _ = writeln!(stderr, "{}", CYCLE_USAGE.trim_end());
                return Err(EXIT_OK);
            }
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: unknown flag {other:?}\n\n{CYCLE_USAGE}"
                );
                return Err(EXIT_USAGE);
            }
            other => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: unexpected argument {:?}\n\n{CYCLE_USAGE}",
                    one_line(other)
                );
                return Err(EXIT_USAGE);
            }
        }
    }
    if no_verify && verify.is_some() {
        let _ = writeln!(
            stderr,
            "h-agent self: --no-verify and --verify cannot be combined\n\n{CYCLE_USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    let Some(task) = task else {
        let _ = writeln!(
            stderr,
            "h-agent self: cycle needs --task <id>, for example --task G6\n\n{CYCLE_USAGE}"
        );
        return Err(EXIT_USAGE);
    };
    Ok(CycleOptions {
        task,
        model,
        rounds,
        verify,
        no_verify,
        apply,
        dry_run,
        json,
        out,
    })
}

/// Flags shared by the evolve, grow and codify parsers. Keeping them in one
/// struct lets one parser arm set them and one validator check the conflicts.
#[derive(Default)]
struct SharedFlags {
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

/// Consume a flag common to evolve, grow and codify. Returns `Ok(false)` when
/// the flag belongs to the command-specific half of its parser.
fn parse_shared_flag(
    args: &[String],
    index: &mut usize,
    arg: &str,
    stderr: &mut dyn Write,
    usage: &str,
    flags: &mut SharedFlags,
) -> Result<bool, i32> {
    match arg {
        "--verify" => {
            let Some(value) = args.get(*index) else {
                let _ = writeln!(stderr, "h-agent self: --verify needs a command\n\n{usage}");
                return Err(EXIT_USAGE);
            };
            if value.trim().is_empty() {
                let _ = writeln!(stderr, "h-agent self: --verify needs a command\n\n{usage}");
                return Err(EXIT_USAGE);
            }
            flags.verify = Some(value.clone());
            *index += 1;
        }
        "--out" => {
            let Some(value) = args.get(*index) else {
                let _ = writeln!(stderr, "h-agent self: --out needs a directory\n\n{usage}");
                return Err(EXIT_USAGE);
            };
            if value.trim().is_empty() {
                let _ = writeln!(stderr, "h-agent self: --out needs a directory\n\n{usage}");
                return Err(EXIT_USAGE);
            }
            flags.out = Some(PathBuf::from(value));
            *index += 1;
        }
        "--ledger" => {
            let Some(value) = args.get(*index) else {
                let _ = writeln!(stderr, "h-agent self: --ledger needs a file\n\n{usage}");
                return Err(EXIT_USAGE);
            };
            if value.trim().is_empty() {
                let _ = writeln!(stderr, "h-agent self: --ledger needs a file\n\n{usage}");
                return Err(EXIT_USAGE);
            }
            flags.ledger = Some(PathBuf::from(value));
            *index += 1;
        }
        "--no-ledger" => flags.no_ledger = true,
        "--no-verify" => flags.no_verify = true,
        "--apply" => flags.apply = true,
        "--no-tag" => flags.tag = false,
        "--dry-run" => flags.dry_run = true,
        "--json" => flags.json = true,
        "-h" | "--help" => {
            let _ = writeln!(stderr, "{}", usage.trim_end());
            return Err(EXIT_OK);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn validate_shared_flags(
    stderr: &mut dyn Write,
    usage: &str,
    flags: &SharedFlags,
) -> Result<(), i32> {
    if flags.no_verify && flags.verify.is_some() {
        let _ = writeln!(
            stderr,
            "h-agent self: --no-verify and --verify cannot be combined\n\n{usage}"
        );
        return Err(EXIT_USAGE);
    }
    if flags.no_ledger && flags.ledger.is_some() {
        let _ = writeln!(
            stderr,
            "h-agent self: --no-ledger and --ledger cannot be combined\n\n{usage}"
        );
        return Err(EXIT_USAGE);
    }
    Ok(())
}

fn unexpected_argument(stderr: &mut dyn Write, usage: &str, other: &str) -> i32 {
    let _ = writeln!(
        stderr,
        "h-agent self: unexpected argument {:?}\n\n{usage}",
        one_line(other)
    );
    EXIT_USAGE
}

pub(super) fn parse_evolve(args: &[String], stderr: &mut dyn Write) -> Result<EvolveOptions, i32> {
    let mut baseline: Option<PathBuf> = None;
    let mut model = String::new();
    let mut rounds = 1usize;
    let mut restore = false;
    let mut flags = SharedFlags {
        tag: true,
        ..SharedFlags::default()
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        if parse_shared_flag(args, &mut index, arg, stderr, EVOLVE_USAGE, &mut flags)? {
            continue;
        }
        match arg.as_str() {
            "--baseline" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --baseline needs a file\n\n{EVOLVE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() || baseline.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: exactly one non-empty --baseline is required\n\n{EVOLVE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                baseline = Some(PathBuf::from(value));
                index += 1;
            }
            "--model" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --model needs a value\n\n{EVOLVE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                model = value.clone();
                index += 1;
            }
            "--rounds" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --rounds needs a value\n\n{EVOLVE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                let Ok(parsed) = value.parse::<usize>() else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --rounds must be an integer from 1 to 5\n\n{EVOLVE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if !(1..=5).contains(&parsed) {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --rounds must be from 1 to 5\n\n{EVOLVE_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                rounds = parsed;
                index += 1;
            }
            "--restore" => restore = true,
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: unknown flag {other:?}\n\n{EVOLVE_USAGE}"
                );
                return Err(EXIT_USAGE);
            }
            other => {
                return Err(unexpected_argument(stderr, EVOLVE_USAGE, other));
            }
        }
    }
    validate_shared_flags(stderr, EVOLVE_USAGE, &flags)?;
    // The default baseline is derived from the repository in `evolve`, so an
    // omitted --baseline means "use the per-repository default", not a usage
    // error.
    Ok(EvolveOptions {
        baseline,
        model,
        rounds,
        verify: flags.verify,
        no_verify: flags.no_verify,
        apply: flags.apply,
        restore,
        tag: flags.tag,
        dry_run: flags.dry_run,
        json: flags.json,
        out: flags.out,
        ledger: flags.ledger,
        no_ledger: flags.no_ledger,
    })
}

pub(super) fn parse_grow(args: &[String], stderr: &mut dyn Write) -> Result<GrowOptions, i32> {
    let mut from: Option<String> = None;
    let mut card: Option<PathBuf> = None;
    let mut model = String::new();
    let mut flags = SharedFlags {
        tag: true,
        ..SharedFlags::default()
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        if parse_shared_flag(args, &mut index, arg, stderr, GROW_USAGE, &mut flags)? {
            continue;
        }
        match arg.as_str() {
            "--from" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --from needs a card id\n\n{GROW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() || from.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: exactly one non-empty --from is required\n\n{GROW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                from = Some(value.clone());
                index += 1;
            }
            "--card" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --card needs a JSON card file\n\n{GROW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() || card.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: exactly one non-empty --card is allowed\n\n{GROW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                card = Some(PathBuf::from(value));
                index += 1;
            }
            "--model" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --model needs a value\n\n{GROW_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                model = value.clone();
                index += 1;
            }
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: unknown flag {other:?}\n\n{GROW_USAGE}"
                );
                return Err(EXIT_USAGE);
            }
            other => {
                return Err(unexpected_argument(stderr, GROW_USAGE, other));
            }
        }
    }
    validate_shared_flags(stderr, GROW_USAGE, &flags)?;
    let Some(from) = from else {
        let _ = writeln!(
            stderr,
            "h-agent self: grow needs --from <card>\n\n{GROW_USAGE}"
        );
        return Err(EXIT_USAGE);
    };
    Ok(GrowOptions {
        from,
        card,
        model,
        verify: flags.verify,
        no_verify: flags.no_verify,
        apply: flags.apply,
        tag: flags.tag,
        dry_run: flags.dry_run,
        json: flags.json,
        out: flags.out,
        ledger: flags.ledger,
        no_ledger: flags.no_ledger,
    })
}

pub(super) fn parse_codify(args: &[String], stderr: &mut dyn Write) -> Result<CodifyOptions, i32> {
    let mut from: Option<String> = None;
    let mut name: Option<String> = None;
    let mut model = String::new();
    let mut smoke_card: Option<String> = None;
    let mut flags = SharedFlags {
        tag: true,
        ..SharedFlags::default()
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        if parse_shared_flag(args, &mut index, arg, stderr, CODIFY_USAGE, &mut flags)? {
            continue;
        }
        match arg.as_str() {
            "--from" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --from needs a card id\n\n{CODIFY_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() || from.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: exactly one non-empty --from is required\n\n{CODIFY_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                from = Some(value.clone());
                index += 1;
            }
            "--name" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --name needs a value\n\n{CODIFY_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                if value.trim().is_empty() || name.is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: exactly one non-empty --name is required\n\n{CODIFY_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                name = Some(value.clone());
                index += 1;
            }
            "--model" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --model needs a value\n\n{CODIFY_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                model = value.clone();
                index += 1;
            }
            "--smoke-card" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent self: --smoke-card needs a card id\n\n{CODIFY_USAGE}"
                    );
                    return Err(EXIT_USAGE);
                };
                smoke_card = Some(value.clone());
                index += 1;
            }
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "h-agent self: unknown flag {other:?}\n\n{CODIFY_USAGE}"
                );
                return Err(EXIT_USAGE);
            }
            other => {
                return Err(unexpected_argument(stderr, CODIFY_USAGE, other));
            }
        }
    }
    validate_shared_flags(stderr, CODIFY_USAGE, &flags)?;
    let (Some(from), Some(name)) = (from, name) else {
        let _ = writeln!(
            stderr,
            "h-agent self: skill needs --from <card> and --name <name>\n\n{CODIFY_USAGE}"
        );
        return Err(EXIT_USAGE);
    };
    if !name
        .chars()
        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
    {
        let _ = writeln!(
            stderr,
            "h-agent self: --name must be a lowercase ASCII slug\n\n{CODIFY_USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    Ok(CodifyOptions {
        from,
        name,
        model,
        smoke_card,
        verify: flags.verify,
        no_verify: flags.no_verify,
        apply: flags.apply,
        tag: flags.tag,
        dry_run: flags.dry_run,
        json: flags.json,
        out: flags.out,
        ledger: flags.ledger,
        no_ledger: flags.no_ledger,
    })
}
