//! Shared positional-argument extraction for the multi-command CLIs.
//!
//! Each command module owns its `VALUE_FLAGS` table; this function is the one
//! place that knows how to skip those flag values and honor `--`.

/// Positional arguments of the subcommand, skipping flag values so that
/// `h-agent plugin start --dir X foo` yields `foo` and not `X`.
pub(crate) fn positional<'a>(
    args: &'a [String],
    command: &str,
    value_flags: &[&str],
) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut seen_command = false;
    let mut stop_flags = false;
    while i < args.len() {
        let arg = args[i].as_str();
        if stop_flags {
            out.push(arg);
            i += 1;
            continue;
        }
        if arg == command && !seen_command {
            seen_command = true;
            i += 1;
            continue;
        }
        if arg == "--" {
            stop_flags = true;
            i += 1;
            continue;
        }
        if let Some(name) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) {
            if !name.contains('=') && value_flags.contains(&name) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        out.push(arg);
        i += 1;
    }
    out
}
